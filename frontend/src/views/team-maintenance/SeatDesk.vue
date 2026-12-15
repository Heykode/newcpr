<script setup lang="ts">
import type { ReloginEntry } from '@/api/modules/relogin'
import type { ActiveReview, RecoveryControl, RecoverySettings, RecoveryTask, ReviewAction, ReviewState, SeatReview } from '@/api/modules/team-desk'
import type { TeamMember, TeamSnapshot } from '@/api/modules/team-maintenance'
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseNumberInput from '@/components/base/BaseNumberInput.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { toast } from '@/components/base/BaseToast'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import DeskPages from './DeskPages.vue'
import { seatLabel, toggleSelection } from './presentation'
import { useDeskPage } from './useDeskPage'

const props = defineProps<{ mother?: ReloginEntry, workspace: string, snapshot: TeamSnapshot | null, blocked: boolean, tasks?: RecoveryTask[] }>()
const emit = defineEmits<{ refresh: [] }>()
const settings = ref<RecoverySettings>({ joinMethod: 'mother_invite', removeMethod: 'mother_kick', dwellMinutes: 5, operationIntervalSeconds: 10, nextIntervalSeconds: 10, concurrency: 2 })
const autoConfirm = ref(false)
const automaticScope = shallowRef<{ id: string, revision: number, workspaceId: string, checkedAt: string, memberIds: string[], settings: RecoverySettings }>()
const taskSelection = ref(new Set<string>())
const taskConfirm = shallowRef<{ id: string, revision: number, taskIds: string[], operation: RecoveryControl }>()
const taskAction = ref<RecoveryControl>('pause')
const recoveryTasks = computed(() => (props.tasks ?? []).filter(t => t.workspaceId === props.workspace))
const recoveryLabels = { queued: '排队中', running: '执行中', waiting: '等待中', paused: '已暂停', failed: '失败待核实', succeeded: '已恢复', cancelled: '已取消', manual_done: '手动离队结束' }
const stepLabels = { prepare: '准备子号登录', prepare_exit: '准备子号退出', prepare_manual_exit: '准备手动退出', inspect: '核实临停', join: '拉回成员', confirm: '确认加入', verify_join: '核实入队', dwell: '停留', switch: '切换普通席位', remove: '移出成员', verify_release: '核实释放', cooldown: '操作间隔', manual_remove: '手动离队', manual_cooldown: '离队间隔', done: '已完成' }
const finished = (task: RecoveryTask) => ['succeeded', 'cancelled', 'manual_done'].includes(task.status)
const controlOptions = [
  { value: 'pause', label: '暂停' },
  { value: 'resume', label: '核实并继续' },
  { value: 'retry', label: '重试' },
  { value: 'cancel', label: '取消未开始任务' },
  { value: 'mother_kick', label: '母号移出' },
  { value: 'child_leave', label: '子号退出' },
  { value: 'delete', label: '删除任务' },
]
function canControl(task: RecoveryTask, operation: RecoveryControl) {
  if (operation === 'delete')
    return true
  if (finished(task))
    return false
  if (operation === 'resume')
    return ['paused', 'failed'].includes(task.status)
  if (operation === 'retry')
    return task.status === 'failed'
  if (operation === 'cancel')
    return ['prepare', 'inspect'].includes(task.step) && task.status !== 'running'
  if (operation === 'pause')
    return !['paused', 'failed'].includes(task.status)
  return true
}
const active = ref(true)
const busy = ref(false)
const search = ref('')
const selected = ref(new Set<string>())
const failures = ref<string[]>([])
const confirmOpen = ref(false)
const pending = shallowRef<SeatReview>()
const cancelling = shallowRef<ActiveReview>()
const cancelOpen = ref(false)
const inProgress = shallowRef<ActiveReview[]>([])
const others = computed(() => inProgress.value.filter(r => r.entryId !== props.mother?.id || r.workspaceId !== props.workspace))
const occupied = computed(() => ({
  emails: new Set([...inProgress.value.map(r => r.email.toLowerCase()), ...(props.tasks ?? []).filter(t => !finished(t)).map(t => t.email.toLowerCase())]),
  ids: new Set([...inProgress.value.filter(r => r.workspaceId === props.workspace).map(r => r.memberId), ...recoveryTasks.value.filter(t => !finished(t)).map(t => t.memberId)]),
}))
const labels: Record<ReviewState, string> = { waiting: '等待新快照', review: '待人工确认', paused: '已暂停', confirmed: '人工确认恢复', cancelled: '已取消' }
const { rows, page, more, error, loading, load } = useDeskPage<SeatReview>(() => `${active.value}/${props.snapshot?.checkedAt}`, async (offset, signal) => {
  const [all, records] = await Promise.all([
    teamDesk('active_reviews', {}, signal),
    props.mother && props.workspace ? teamDesk('recoveries', { id: props.mother.id, workspaceId: props.workspace, offset, active: active.value }, signal) : [],
  ])
  if (!signal.aborted) {
    inProgress.value = all
    selected.value.clear()
  }
  return records
})
let alive = true
onBeforeUnmount(() => {
  alive = false
})
function completeDirectory(rows: TeamMember[]) {
  return rows.every(m => m.id && m.email.trim() && m.role)
    && new Set(rows.map(m => m.id)).size === rows.length
    && new Set(rows.map(m => m.email.toLowerCase())).size === rows.length
}
const snapshotIssue = computed(() => {
  const snap = props.snapshot
  if (!snap?.heldMembers || snap.membersUnavailable || snap.invitationsUnavailable)
    return '请重新扫描临停席位，获取完整的临停、成员和邀请信息。'
  if (!completeDirectory(snap.heldMembers) || !completeDirectory(snap.members) || snap.invitations.some(i => !i.email))
    return '成员或邀请信息不完整，或存在重复身份。'
  const seats = snap.seats.filter(s => s.seatType === 'prolite')
  if (snap.seatsError || seats.length !== 1 || seats[0]?.held == null)
    return snap.seatsError || 'Premium 临停数量未知。'
  return ''
})
const valid = computed(() => !!props.mother && !props.blocked && !loading.value && !error.value && !snapshotIssue.value)
const recheckable = computed(() => rows.value.filter(r => ['waiting', 'review'].includes(r.state) && Date.parse(props.snapshot?.checkedAt ?? '') > Date.parse(r.checkedAt)))
const matches = computed(() => {
  const snap = props.snapshot
  if (!snap?.heldMembers)
    return []
  const byId = new Map(snap.members.map(m => [m.id, m]))
  const byEmail = new Map(snap.members.map(m => [m.email.toLowerCase(), m]))
  const pendingEmails = new Set(snap.invitations.map(i => i.email.toLowerCase()))
  const regular = (m: TeamMember) => ['member', 'standard-user', 'user'].includes(m.role)
  const reason = (m: TeamMember) => {
    const email = m.email.toLowerCase()
    const member = byId.get(m.id)
    if (occupied.value.ids.has(m.id) || occupied.value.emails.has(email))
      return '已有恢复或核实任务'
    if (email === props.mother?.email.toLowerCase() || !regular(m) || (member && !regular(member)))
      return '母号或非普通成员'
    if (member !== byEmail.get(email))
      return '成员身份不一致'
    if (member?.active || m.active)
      return '仍为活跃成员'
    if (pendingEmails.has(email))
      return '有待处理邀请或申请'
    if (!m.deactivatedAt || m.reclaimableSeatType !== 'prolite' || !snap.seats.some(s => s.seatType === 'prolite' && s.held))
      return '无可核实的 Premium 临停席位'
    return ''
  }
  return snap.heldMembers.filter(m => m.email.toLowerCase().includes(search.value.trim().toLowerCase()))
    .map(member => ({ member, reason: reason(member) }))
})
const candidates = computed(() => matches.value.filter(row => !row.reason).map(row => row.member))
watch([search, () => props.snapshot?.checkedAt], () => {
  selected.value.clear()
  confirmOpen.value = false
  failures.value = []
})
watch([() => props.mother?.id, () => props.workspace], () => {
  autoConfirm.value = false
  automaticScope.value = undefined
  taskConfirm.value = undefined
  taskSelection.value.clear()
})
watch(() => props.snapshot?.checkedAt, () => {
  autoConfirm.value = false
  automaticScope.value = undefined
})
function confirmAutomatic() {
  if (!valid.value || !props.mother || !props.snapshot || busy.value)
    return
  const memberIds = candidates.value.filter(m => selected.value.has(m.id)).map(m => m.id)
  if (!memberIds.length)
    return
  automaticScope.value = { id: props.mother.id, revision: props.mother.revision, workspaceId: props.workspace, checkedAt: props.snapshot.checkedAt, memberIds, settings: { ...settings.value } }
  autoConfirm.value = true
}
async function start() {
  if (!valid.value || busy.value || !props.snapshot || !props.mother)
    return
  const checkedAt = props.snapshot.checkedAt
  const targets = candidates.value.filter(m => selected.value.has(m.id))
  busy.value = true
  failures.value = []
  let added = 0
  try {
    for (const member of targets) {
      if (!alive || !valid.value || checkedAt !== props.snapshot?.checkedAt)
        break
      try {
        await teamDesk('review_seat', { id: props.mother.id, workspaceId: props.workspace, memberId: member.id, checkedAt })
        selected.value.delete(member.id)
        added++
      }
      catch (e) {
        failures.value.push(`${member.email} · ${errorMessage(e)}`)
      }
    }
    if (alive) {
      if (added)
        toast.success(`已创建 ${added} 项席位核实任务`)
      await load(0)
    }
  }
  finally {
    busy.value = false
  }
}
async function startAutomatic() {
  const scope = automaticScope.value
  if (!valid.value || busy.value || !scope || scope.id !== props.mother?.id || scope.workspaceId !== props.workspace || scope.checkedAt !== props.snapshot?.checkedAt)
    return
  busy.value = true
  try {
    await teamDesk('start_recovery', { id: scope.id, revision: scope.revision, workspaceId: scope.workspaceId, memberIds: scope.memberIds, settings: scope.settings, confirm: 'recover_seats' })
    selected.value.clear()
    autoConfirm.value = false
    toast.success('已创建自动恢复任务')
    emit('refresh')
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    busy.value = false
  }
}
function confirmControl(tasks: RecoveryTask[], operation: RecoveryControl) {
  if (busy.value || !props.mother)
    return
  const taskIds = tasks.filter(t => canControl(t, operation)).map(t => t.id)
  if (!taskIds.length)
    return
  taskConfirm.value = { id: props.mother.id, revision: props.mother.revision, taskIds, operation }
}
async function controlAutomatic() {
  const scope = taskConfirm.value
  if (busy.value || !scope || scope.id !== props.mother?.id)
    return
  busy.value = true
  try {
    await teamDesk('control_recoveries', scope)
    taskConfirm.value = undefined
    taskSelection.value.clear()
    emit('refresh')
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    busy.value = false
  }
}
async function recheckPage() {
  if (busy.value || !valid.value)
    return
  const checked = props.snapshot?.checkedAt
  busy.value = true
  failures.value = []
  try {
    for (const row of recheckable.value) {
      if (!alive || !valid.value || checked !== props.snapshot?.checkedAt)
        break
      try {
        await teamDesk('control_review', { id: row.id, revision: row.revision, operation: 'recheck' })
      }
      catch (e) {
        failures.value.push(`${row.email} · ${errorMessage(e)}`)
      }
    }
    if (alive)
      await load()
  }
  finally {
    busy.value = false
  }
}
async function control(row: SeatReview | ActiveReview, operation: ReviewAction) {
  if (busy.value)
    return
  busy.value = true
  try {
    const result = await teamDesk('control_review', { id: row.id, revision: row.revision, operation })
    toast.success(labels[result])
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    confirmOpen.value = false
    cancelOpen.value = false
    if (alive)
      await load()
    busy.value = false
  }
}
</script>

<template>
  <section class="min-w-0 space-y-4 text-cp-sm">
    <details v-if="others.length" :open="!mother || !workspace">
      <summary class="cursor-pointer">
        其他工作区未结束（{{ others.length }}）
      </summary>
      <div class="max-h-64 overflow-y-auto">
        <div v-for="r in others" :key="r.id" class="flex flex-wrap items-center gap-2 border-b border-cp-border-secondary py-2">
          <div class="mr-auto min-w-0 break-all">
            {{ r.email }} · {{ labels[r.state] }}
            <div class="text-cp-xs text-cp-text-secondary">
              {{ r.motherEmail }} · {{ r.workspaceId }}
            </div>
          </div>
          <BaseButton size="sm" variant="link" :disabled="busy || loading || !!error" @click="cancelling = r; cancelOpen = true">
            取消核实
          </BaseButton>
        </div>
      </div>
    </details>
    <template v-if="mother && workspace">
      <div class="flex flex-wrap gap-3">
        <strong>临停席位</strong>
        <span v-for="s in snapshot?.seats" :key="s.seatType">{{ seatLabel(s.seatType) }} · 临停 {{ s.held ?? '未知' }} · 可用 {{ s.available ?? '未知' }}</span>
      </div>
      <p v-if="snapshotIssue" class="text-cp-warning">
        {{ snapshotIssue }}
      </p>
      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <div class="space-y-1">
          拉回方式<BaseSelect v-model="settings.joinMethod" aria-label="拉回方式" :disabled="busy" :options="[{ value: 'mother_invite', label: '母号邀请' }, { value: 'child_request', label: '子号申请' }]" />
        </div>
        <div class="space-y-1">
          离队方式<BaseSelect v-model="settings.removeMethod" aria-label="离队方式" :disabled="busy" :options="[{ value: 'mother_kick', label: '母号移出' }, { value: 'child_leave', label: '子号自行退出' }]" />
        </div>
        <div class="space-y-1">
          停留（分钟）<BaseNumberInput v-model="settings.dwellMinutes" label="停留分钟" :min="0" :max="10080" :disabled="busy" />
        </div>
        <div class="space-y-1">
          操作间隔（秒）<BaseNumberInput v-model="settings.operationIntervalSeconds" label="操作间隔秒" :min="0" :max="3600" :disabled="busy" />
        </div>
        <div class="space-y-1">
          下一个间隔（秒）<BaseNumberInput v-model="settings.nextIntervalSeconds" label="下一个间隔秒" :min="0" :max="3600" :disabled="busy" />
        </div>
        <div class="space-y-1">
          登录准备并发<BaseNumberInput v-model="settings.concurrency" label="登录准备并发" :min="1" :disabled="busy" />
        </div>
      </div>
      <div class="flex min-w-0 flex-wrap items-center gap-2">
        <BaseInput v-model="search" class="min-w-40 flex-1" aria-label="搜索临停成员" placeholder="搜索临停成员邮箱" clearable />
        <BaseCheckbox label="全部候选" show-label :disabled="busy || !valid || !candidates.length" :model-value="!!candidates.length && candidates.every(m => selected.has(m.id))" @update:model-value="v => selected = toggleSelection(selected, candidates.map(m => m.id), v)" />
        <BaseButton :loading="busy" :disabled="!valid || !selected.size || loading" @click="start">
          仅人工核实（{{ selected.size }}）
        </BaseButton>
        <BaseButton :disabled="busy || !valid || !selected.size" @click="confirmAutomatic">
          自动恢复（{{ selected.size }}）
        </BaseButton>
      </div>
      <div v-if="matches.length" class="max-h-64 space-y-2 overflow-auto">
        <div v-for="({ member: m, reason }, i) in matches" :key="`${m.id}/${i}`" class="flex flex-wrap items-center gap-2">
          <BaseCheckbox :model-value="selected.has(m.id)" :label="`${m.email} · ${seatLabel(m.reclaimableSeatType)}${m.deactivatedAt ? ` · 停用 ${formatDateTime(m.deactivatedAt)}` : ''}`" show-label class="min-w-0 break-all" :disabled="busy || !valid || !!reason" @update:model-value="v => selected = toggleSelection(selected, [m.id], v)" />
          <span v-if="reason" class="text-cp-text-secondary">{{ reason }}</span>
        </div>
      </div>
      <p v-else-if="valid && !loading" class="text-cp-text-secondary">
        未发现可单独核实的临停成员
      </p>
    </template>
    <div v-if="recoveryTasks.length" class="space-y-3 border-t border-cp-border-secondary pt-4">
      <strong>自动恢复任务</strong>
      <div class="flex flex-wrap items-center gap-2">
        <BaseCheckbox label="全选任务" show-label :model-value="recoveryTasks.every(t => taskSelection.has(t.id))" :disabled="busy" @update:model-value="v => taskSelection = toggleSelection(taskSelection, recoveryTasks.map(t => t.id), v)" />
        <BaseSelect v-model="taskAction" aria-label="恢复任务操作" :options="controlOptions" :disabled="busy" class="w-40" />
        <BaseButton :disabled="busy || !recoveryTasks.some(t => taskSelection.has(t.id) && canControl(t, taskAction))" @click="confirmControl(recoveryTasks.filter(t => taskSelection.has(t.id)), taskAction)">
          执行（{{ taskSelection.size }}）
        </BaseButton>
      </div>
      <article v-for="task in recoveryTasks" :key="task.id" class="min-w-0 space-y-2 border-b border-cp-border-secondary pb-3">
        <div class="flex flex-wrap items-center gap-2">
          <BaseCheckbox :label="task.email" show-label :model-value="taskSelection.has(task.id)" :disabled="busy" class="mr-auto min-w-0 break-all" @update:model-value="v => taskSelection = toggleSelection(taskSelection, [task.id], v)" />
          <strong>{{ recoveryLabels[task.status] }} · {{ stepLabels[task.step] }}</strong>
          <BaseButton v-if="canControl(task, 'pause')" size="sm" :disabled="busy" @click="confirmControl([task], 'pause')">
            暂停
          </BaseButton>
          <BaseButton v-if="canControl(task, 'resume')" size="sm" :disabled="busy" @click="confirmControl([task], 'resume')">
            核实并继续
          </BaseButton>
          <BaseButton v-if="canControl(task, 'retry')" size="sm" :disabled="busy" @click="confirmControl([task], 'retry')">
            重试
          </BaseButton>
          <BaseButton v-if="!finished(task)" size="sm" :disabled="busy" @click="confirmControl([task], 'mother_kick')">
            母号移出
          </BaseButton>
          <BaseButton v-if="!finished(task)" size="sm" :disabled="busy" @click="confirmControl([task], 'child_leave')">
            子号退出
          </BaseButton>
          <BaseButton size="sm" variant="link" :disabled="busy" @click="confirmControl([task], 'delete')">
            删除
          </BaseButton>
        </div>
        <p class="break-all">
          {{ task.message }}
        </p>
        <p v-if="task.step === 'dwell' && task.dueAt">
          停留至 {{ formatDateTime(task.dueAt) }}
        </p>
        <details v-if="task.events.length">
          <summary class="cursor-pointer">
            步骤记录
          </summary><div v-for="(event, i) in task.events" :key="i" class="break-all py-1">
            {{ formatDateTime(event.at) }} · {{ event.message }}
          </div>
        </details>
      </article>
    </div>
    <BaseConfirmModal v-model="autoConfirm" title="自动恢复临停席位" :loading="busy" @confirm="startAutomatic">
      将拉回所选成员，停留后切换普通席位并移出或退出。仅在实时普通席位空闲时切换，不购买席位。
    </BaseConfirmModal>
    <BaseConfirmModal :model-value="!!taskConfirm" :title="`${controlOptions.find(o => o.value === taskConfirm?.operation)?.label ?? '恢复操作'}（${taskConfirm?.taskIds.length ?? 0}）`" :loading="busy" @update:model-value="v => { if (!v) taskConfirm = undefined }" @confirm="controlAutomatic">
      <template v-if="taskConfirm?.operation === 'delete'">
        删除只停止后续流程，不会撤回已经发出的请求，也不会自动移出成员。
      </template>
      <template v-else-if="['mother_kick', 'child_leave'].includes(taskConfirm?.operation ?? '')">
        将跳过后续停留和切席位，核实原成员后执行离队；不会标记自动恢复成功。
      </template>
      <template v-else-if="taskConfirm?.operation === 'retry'">
        将先核实实时状态；尚未完成的写操作可能再次发送。
      </template>
      <template v-else>
        确认对所选任务执行此操作。
      </template>
    </BaseConfirmModal>
    <p v-for="msg in failures" :key="msg" role="alert" class="break-all text-cp-error">
      {{ msg }}
    </p>
    <div class="flex flex-wrap items-center justify-between gap-2 border-t border-cp-border-secondary pt-4">
      <strong>席位恢复核实记录</strong>
      <BaseCheckbox v-if="mother && workspace" v-model="active" :disabled="busy" label="仅未结束" show-label />
      <BaseButton v-if="recheckable.length > 1" size="sm" :disabled="busy || !valid" @click="recheckPage">
        核对本页（{{ recheckable.length }}）
      </BaseButton>
      <BaseButton variant="secondary" size="sm" :disabled="busy" :loading="loading" @click="load()">
        刷新记录
      </BaseButton>
    </div>
    <p v-if="error" role="alert" class="text-cp-error">
      {{ error }}
    </p>
    <p v-else-if="!loading && !rows.length && mother && workspace" class="text-cp-text-secondary">
      暂无任务
    </p>
    <article v-for="row in rows" :key="row.id" class="space-y-2 border-b border-cp-border-secondary pb-3">
      <div class="flex flex-wrap items-center gap-2">
        <span class="mr-auto break-all">{{ row.email }} · {{ seatLabel(row.seatType) }}</span>
        <strong>{{ labels[row.state] }}</strong>
        <template v-if="!['confirmed', 'cancelled'].includes(row.state)">
          <BaseButton v-if="row.state === 'paused'" :disabled="busy" size="sm" @click="control(row, 'resume')">
            继续
          </BaseButton>
          <template v-else>
            <BaseButton size="sm" :disabled="busy || !valid || !snapshot || Date.parse(snapshot.checkedAt) <= Date.parse(row.checkedAt)" @click="control(row, 'recheck')">
              核对新快照
            </BaseButton>
            <BaseButton v-if="row.state === 'review'" size="sm" :disabled="busy || !valid || Date.parse(snapshot?.checkedAt ?? '') !== Date.parse(row.checkedAt)" @click="pending = row; confirmOpen = true">
              确认恢复
            </BaseButton>
            <BaseButton variant="secondary" size="sm" :disabled="busy" @click="control(row, 'pause')">
              暂停
            </BaseButton>
          </template>
          <BaseButton variant="link" size="sm" :disabled="busy" @click="control(row, 'cancel')">
            取消核实
          </BaseButton>
        </template>
      </div>
      <details class="text-cp-xs text-cp-text-secondary">
        <summary class="cursor-pointer">
          核实快照 {{ formatDateTime(row.checkedAt) }} · 记录 {{ row.events.length }}
        </summary>
        <div v-for="(event, i) in row.events" :key="i" class="mt-1">
          {{ formatDateTime(event.at) }} · {{ labels[event.state] }}
        </div>
      </details>
    </article>
    <DeskPages :page="page" :more="more" :loading="loading" @change="load" />
    <BaseConfirmModal v-model="cancelOpen" title="取消其他工作区的席位核实" :loading="busy" @confirm="cancelling && control(cancelling, 'cancel')">
      <p class="break-all">
        {{ cancelling?.motherEmail }} · {{ cancelling?.workspaceId }}
      </p>
      <p class="break-all">
        {{ cancelling?.email }}
      </p>
    </BaseConfirmModal>
    <BaseConfirmModal v-model="confirmOpen" title="人工确认席位恢复" :loading="busy" :confirm-disabled="!valid" @confirm="pending && control(pending, 'confirm')">
      <p class="break-all">
        {{ pending?.email }}
      </p>
      成员已离开且同类临停数下降。请确认实际释放的席位属于该成员。
    </BaseConfirmModal>
  </section>
</template>
