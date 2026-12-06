import type { ShiftConflict } from './intervals'
import type { Account, Roster, SchedulePageLoader, Shift } from './model'
import type { AccountSchedulePolicy, AccountScheduleTargetChange, ScheduleSummary } from '@/api'
import { isEqual } from 'es-toolkit'
import { computed, shallowRef } from 'vue'
import { queryAccountSchedules, updateAccountSchedules } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { t } from '@/i18n'
import { findShiftConflicts } from './intervals'
import { decodeGroups, decodeTarget } from './model'
import { projectScheduleSummary } from './useScheduleCoverage'

export interface ShiftEdit {
  base: Roster['shifts']
  shifts: Roster['shifts']
  items: Shift[]
  enroll: string[]
  conflicts: ShiftConflict[]
}

export function useScheduleDraft() {
  const { run, loading: saving } = useAsyncAction()
  const targets = new Map<string, Account>()
  const groups = shallowRef<ReadonlyMap<string, Account>>(new Map())
  const pageStats = shallowRef<{ summary: ScheduleSummary, minute: number, ids: ReadonlySet<string> }>()
  const clock = shallowRef<{ minute: number, minuteStartedAt: number, validUntil: number }>()
  const cleared = shallowRef(false)
  const pageVersion = shallowRef(0)
  const saved = shallowRef<Roster>()
  const shifts = shallowRef<Roster['shifts']>(new Map())
  const policy = shallowRef<AccountSchedulePolicy>()
  let revision: number | undefined

  const summary = computed(() => pageStats.value && projectScheduleSummary(pageStats.value.summary, pageStats.value.minute, shifts.value))

  function prepareShifts(items: Shift[], enroll: string[]): ShiftEdit | undefined {
    const base = shifts.value
    const next = new Map(base)
    const conflicts: ShiftConflict[] = []
    for (const target of enroll) {
      if (!next.has(target))
        next.set(target, [])
    }
    for (const item of items) {
      const rules = next.get(item.account)
      if (!rules || (item.id && !rules.some(rule => rule.id === item.id)))
        return
      const overlaps = findShiftConflicts(item, rules)
      conflicts.push(...overlaps)
      const replaced = new Set(overlaps.map(overlap => overlap.original.id))
      replaced.add(item.id)
      const remaining = rules.filter(rule => !replaced.has(rule.id))
      for (const { original, remaining: spans } of overlaps) {
        spans.forEach((span, index) => remaining.push({
          ...original,
          ...span,
          id: index
            ? generateUuid()
            : original.id,
        }))
      }
      remaining.push({ ...item, id: item.id || generateUuid() })
      next.set(item.account, remaining.sort((a, b) => a.start - b.start))
    }
    return {
      base,
      shifts: next,
      items,
      enroll,
      conflicts,
    }
  }

  function applyShifts(edit: ShiftEdit) {
    if (edit.base !== shifts.value)
      return false
    if (edit.enroll.length || edit.items.some(item => !pageStats.value?.ids.has(item.account)))
      pageVersion.value++
    shifts.value = edit.shifts
    return true
  }

  function clearSchedule() {
    pageVersion.value++
    cleared.value = true
    shifts.value = new Map()
  }

  function removeTarget(id: string) {
    const next = new Map(shifts.value)
    next.delete(id)
    pageVersion.value++
    shifts.value = next
  }

  function removeShift(shift: Shift) {
    const rules = shifts.value.get(shift.account)
    if (rules) {
      shifts.value = new Map(shifts.value).set(shift.account, rules.filter(rule => rule.id !== shift.id))
    }
  }

  const changes = computed<AccountScheduleTargetChange[]>(() => {
    const before = cleared.value
      ? new Map<string, Shift[]>()
      : saved.value?.shifts
    if (!before || before === shifts.value)
      return []
    const result: AccountScheduleTargetChange[] = []
    for (const key of new Set([
      ...before.keys(),
      ...shifts.value.keys(),
    ])) {
      const rules = shifts.value.get(key)
      if (isEqual(before.get(key), rules))
        continue
      result.push({
        kind: key.startsWith('group:')
          ? 'group'
          : 'account',
        id: key.slice(key.indexOf(':') + 1),
        action: rules
          ? {
              set: rules.map(({ id, start, end }) => ({ id, start, end })),
            }
          : 'remove',
      })
    }
    return result
  })
  const loadPage: SchedulePageLoader = async (query, signal) => {
    const snapshot = await queryAccountSchedules({
      ...query,
      revision,
      clear: cleared.value,
      targets: changes.value,
    }, signal)
    signal?.throwIfAborted()
    if (!saved.value) {
      revision = snapshot.revision
      groups.value = decodeGroups(snapshot.groups ?? [])
      policy.value = snapshot.policy
      saved.value = {
        policy: snapshot.policy,
        shifts: new Map(),
      }
    }
    // 同版本的基线只在第一次读到对象时合并，回访页面不能覆盖本地草稿
    const items = snapshot.items.map(row => decodeTarget(row, groups.value))
    const base = new Map(saved.value.shifts)
    const next = new Map(shifts.value)
    let expanded = false
    snapshot.items.forEach((row, i) => {
      const account = items[i]!
      if (targets.has(account.id))
        return
      targets.set(account.id, account)
      if (row.shifts) {
        const rules = row.shifts.map(rule => ({ ...rule, account: account.id }))
        base.set(account.id, rules)
        if (!cleared.value)
          next.set(account.id, rules)
        expanded = true
      }
    })
    if (expanded) {
      saved.value = { ...saved.value, shifts: base }
      shifts.value = next
    }
    if (snapshot.summary && snapshot.clock) {
      const sampledAt = Date.now()
      clock.value = {
        minute: snapshot.clock.minute,
        minuteStartedAt: sampledAt - snapshot.clock.unixMillis % 60_000,
        validUntil: sampledAt + snapshot.clock.validForMillis,
      }
      pageStats.value = {
        summary: snapshot.summary,
        minute: snapshot.clock.minute,
        ids: new Set(items.map(row => row.id)),
      }
    }
    return { items, total: snapshot.total }
  }

  const changedPolicy = computed(() => isEqual(saved.value?.policy, policy.value)
    ? undefined
    : policy.value)
  const dirty = computed(() => cleared.value || !!changedPolicy.value || changes.value.length > 0)

  function save() {
    return run(async () => {
      if (!policy.value || revision === undefined || !dirty.value)
        return
      revision = await updateAccountSchedules(revision, changes.value, changedPolicy.value, cleared.value)
      cleared.value = false
      saved.value = { shifts: shifts.value, policy: policy.value }
      pageVersion.value++
      toast.success(t('accounts.schedule.saved'))
      return true
    })
  }

  return {
    groups,
    summary,
    clock,
    summaryMinute: computed(() => pageStats.value?.minute),
    pageVersion,
    loadPage,
    targets,
    policy,
    rulesByAccount: computed(() => shifts.value),
    dirty,
    saving,
    prepareShifts,
    applyShifts,
    removeTarget,
    removeShift,
    clearSchedule,
    save,
  }
}
function generateUuid() {
  // 普通 HTTP 管理端没有 randomUUID；getRandomValues 仍可生成密码学安全的 UUIDv4。
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 0x0F) | 0x40
  bytes[8] = (bytes[8] & 0x3F) | 0x80
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}
