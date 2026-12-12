<script setup lang="ts">
import type { QualityMonitoring } from '@/api/modules/quality-ops'
import type { ReloginEntry } from '@/api/modules/relogin'
import type { TeamAction, TeamCommand, TeamMember, TeamTarget, TeamView } from '@/api/modules/team-maintenance'
import { useIntervalFn } from '@vueuse/core'
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { getQualityMonitoring } from '@/api/modules/quality-ops'
import { getRelogin, importRelogin, maintainReloginBatch } from '@/api/modules/relogin'
import { controlTeamTask, getTeamDetail, registerTeamMother, startTeamTask } from '@/api/modules/team-maintenance'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BasePageHeader from '@/components/base/BasePageHeader.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import BaseTextarea from '@/components/base/BaseTextarea.vue'
import { toast } from '@/components/base/BaseToast'
import { qualityStatusColor, qualityVerdictLabel } from '@/components/quality-ops/presentation'
import { useAccountGroupCatalog } from '@/composables/useAccountGroupCatalog'
import { useCopyText } from '@/composables/useCopyText'
import { useDownload } from '@/composables/useDownload'
import { useProxyCatalog } from '@/composables/useProxyCatalog'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import AccountSetupFields from '../accounts/components/AccountCreateModal/AccountSetupFields.vue'
import { accountCreateEgress, accountImportQualityTemplate, accountImportSettings, accountProxyError, emptyAccountCreateForm } from '../accounts/components/AccountCreateModal/model'
import ReloginCredentialsModal from '../relogin/components/ReloginCredentialsModal.vue'
import ReloginMaintenanceModal from '../relogin/components/ReloginMaintenanceModal.vue'
import ReloginSessionStatus from '../relogin/components/ReloginSessionStatus.vue'
import { maintenanceBusy } from '../relogin/maintenance'
import { reloginDisplayName, shortWorkspace } from '../relogin/presentation'
import { actionLabels, statusLabels, toggleSelection, workspaceName, workspaceOptions } from './presentation'

const route = useRoute()
const entries = shallowRef<ReloginEntry[]>([])
const motherId = ref(typeof route.query.mother === 'string' ? route.query.mother : '')
const workspaceId = ref('')
const mothers = computed(() => entries.value.filter(e => e.team?.mother))
const mother = computed(() => mothers.value.find(e => e.id === motherId.value))
function accountOption(entry: ReloginEntry) {
  const label = reloginDisplayName(entry)
  return { value: entry.id, label, description: label === entry.email ? undefined : entry.email }
}
const motherOptions = computed(() => mothers.value.map(accountOption))
const workspaces = computed(() => workspaceOptions(mother.value))
const detail = shallowRef<TeamView | null>(null)
const detailRevision = ref<number>()
const loading = ref(false)
const busy = ref(false)
const failure = ref('')
const detailFailure = ref('')
const paused = ref(false)
const tab = ref('children')
const tabs = [{ value: 'mothers', label: '母号管理' }, { value: 'members', label: '工作区与成员' }, { value: 'children', label: '子号管理' }, { value: 'history', label: '任务记录' }]
const snapshot = computed(() => detail.value?.snapshot?.workspaceId === workspaceId.value ? detail.value.snapshot : null)
const taskBusy = computed(() => busy.value || (!!mother.value && maintenanceBusy(mother.value)))
const current = computed(() => detail.value?.batch)
const detailCurrent = computed(() => !!mother.value && mother.value.revision === detailRevision.value && !failure.value && !detailFailure.value)
function needsFollowup(batch: TeamView['batch'] | undefined) {
  return ['uncertain', 'waiting'].includes(batch?.status ?? '') || (batch?.action === 'workspace_merge' && batch.status === 'failed')
}
const taskNeedsFollowup = computed(() => needsFollowup(current.value))
const blocked = computed(() => taskBusy.value || paused.value || !mother.value || !workspaceId.value || !workspaces.value.some(w => w.value === workspaceId.value)
  || !detailCurrent.value || !detail.value?.mother || taskNeedsFollowup.value)
let autoMother = !motherId.value
let autoWorkspace = true
let selectingMother = false
let listController: AbortController | undefined
let detailController: AbortController | undefined
const selectedMembers = ref(new Set<string>())
const selected = ref(new Set<string>())
const memberPage = ref(1)
let qualityController: AbortController | undefined
let alive = true
async function loadDetail() {
  detailController?.abort()
  const controller = new AbortController()
  detailController = controller
  const id = motherId.value
  const revision = mother.value?.revision
  if (!id || revision === undefined) {
    detail.value = null
    detailRevision.value = undefined
    detailFailure.value = ''
    return
  }
  try {
    const value = await getTeamDetail(id, { signal: controller.signal, silent: true })
    if (alive && !controller.signal.aborted && id === motherId.value && revision === mother.value?.revision) {
      detail.value = value
      detailRevision.value = revision
      detailFailure.value = ''
    }
  }
  catch (error) {
    if (alive && !controller.signal.aborted && id === motherId.value)
      detailFailure.value = errorMessage(error)
  }
}
async function reload() {
  listController?.abort()
  loading.value = true
  const controller = new AbortController()
  listController = controller
  try {
    const value = await getRelogin({ signal: controller.signal, silent: true })
    if (!alive || controller.signal.aborted)
      return
    entries.value = value.items
    paused.value = value.settings.paused
    failure.value = ''
    selectingMother = true
    if (autoMother && !motherId.value && mothers.value[0])
      motherId.value = mothers.value[0].id
    if (motherId.value && !mother.value) {
      autoMother = false
      motherId.value = ''
      detail.value = null
    }
    selectingMother = false
    await loadDetail()
  }
  catch (error) {
    if (alive && !controller.signal.aborted)
      failure.value = errorMessage(error)
  }
  finally {
    if (alive && !controller.signal.aborted)
      loading.value = false
  }
}
watch(motherId, () => {
  autoWorkspace = true
  workspaceId.value = ''
  detail.value = null
  detailRevision.value = undefined
  detailFailure.value = ''
  selected.value = new Set()
  selectedMembers.value = new Set()
  if (!selectingMother)
    void loadDetail()
}, { flush: 'sync' })
watch(workspaces, (options) => {
  if (workspaceId.value && !options.some(w => w.value === workspaceId.value)) {
    autoWorkspace = false
    workspaceId.value = ''
  }
  if (autoWorkspace && !workspaceId.value && options[0]) {
    workspaceId.value = options[0].value
    autoWorkspace = false
  }
})
watch(workspaceId, () => {
  selected.value = new Set()
  selectedMembers.value = new Set()
  memberPage.value = 1
})
onMounted(reload)
const { pause } = useIntervalFn(() => {
  if (!busy.value && !loading.value)
    void reload()
}, 5000)
onBeforeUnmount(() => {
  alive = false
  pause()
  listController?.abort()
  detailController?.abort()
  qualityController?.abort()
})

const search = ref('')
const page = ref(1)
const pageSize = 25
const children = computed(() => entries.value.filter(e => !e.team?.mother && `${e.displayName ?? ''} ${e.email}`.toLowerCase().includes(search.value.trim().toLowerCase())))
const visible = computed(() => children.value.slice((page.value - 1) * pageSize, page.value * pageSize))
const visibleMembers = computed(() => (snapshot.value?.members ?? []).slice((memberPage.value - 1) * pageSize, memberPage.value * pageSize))
function canSelectMember(member: TeamMember) {
  return member.email.toLowerCase() !== mother.value?.email.toLowerCase() && ['standard-user', 'member', 'user'].includes(member.role)
}
const selectableMembers = computed(() => visibleMembers.value.filter(canSelectMember))
watch(search, () => {
  page.value = 1
})
watch(children, (rows) => {
  selected.value = new Set([...selected.value].filter(id => rows.some(row => row.id === id) || entries.value.some(row => row.id === id && !row.team?.mother)))
  page.value = Math.min(page.value, Math.max(1, Math.ceil(rows.length / pageSize)))
})
const quality = shallowRef<Record<string, QualityMonitoring>>({})
const qualityError = ref(false)
const qualityLoading = ref(false)
const visibleAccountIds = computed(() => tab.value === 'children' ? [...new Set(visible.value.flatMap(row => row.poolAccountIds))].sort() : [])
async function loadQuality() {
  qualityController?.abort()
  const controller = new AbortController()
  qualityController = controller
  const ids = visibleAccountIds.value
  qualityError.value = false
  qualityLoading.value = !!ids.length
  if (!ids.length) {
    quality.value = {}
    return
  }
  try {
    const result = await getQualityMonitoring(ids, { signal: controller.signal, silent: true })
    if (alive && !controller.signal.aborted) {
      quality.value = result
      qualityError.value = false
    }
  }
  catch {
    if (alive && !controller.signal.aborted)
      qualityError.value = true
  }
  finally {
    if (alive && !controller.signal.aborted)
      qualityLoading.value = false
  }
}
watch([() => visibleAccountIds.value.join(','), entries], ([ids], [previousIds]) => {
  if (ids !== previousIds)
    quality.value = {}
  void loadQuality()
})
function qualityRows(row: ReloginEntry) {
  return row.poolAccountIds.filter(id => quality.value[id]).map(id => ({ id, workspace: shortWorkspace(row.poolAccounts?.find(account => account.id === id)?.workspaceId ?? null), result: quality.value[id]! }))
}
watch(snapshot, (value) => {
  selectedMembers.value = new Set([...selectedMembers.value].filter(id => value?.members.some(member => member.id === id && canSelectMember(member))))
  memberPage.value = Math.min(memberPage.value, Math.max(1, Math.ceil((value?.members.length ?? 0) / pageSize)))
})
const selectionCount = computed(() => selected.value.size)
const copyText = useCopyText()
const { downloadJson } = useDownload()

const importing = ref(false)
const importText = ref('')
const replace = ref(false)
const asMother = ref(false)
const importError = ref('')
const importProxy = ref('')
const { proxies, loading: proxyLoading, loadProxies } = useProxyCatalog()
const importCanSave = computed(() => !!importText.value.trim()
  && (!asMother.value || (!proxyLoading.value && (!importProxy.value || proxies.value.some(p => p.id === importProxy.value && p.enabled)))))
watch(importing, () => {
  importText.value = ''
  importError.value = ''
  replace.value = false
  asMother.value = false
  importProxy.value = ''
  if (importing.value)
    void loadProxies()
})
async function saveImport() {
  if (busy.value || !importCanSave.value)
    return
  busy.value = true
  importError.value = ''
  try {
    const result = await importRelogin(importText.value, replace.value)
    importText.value = ''
    const failed: string[] = []
    if (asMother.value) {
      for (const [id, revision] of Object.entries(result.revisions ?? {})) {
        try {
          await registerTeamMother(id, revision, true, importProxy.value || undefined)
        }
        catch (error) {
          failed.push(errorMessage(error))
        }
      }
    }
    if (failed.length) {
      replace.value = false
      asMother.value = false
      importError.value = `资料已保存；${failed.length} 个母号登记未完成，请用“登记已有母号”继续。${failed[0]}`
    }
    else {
      importing.value = false
      toast.success('资料已保存，与失效重登共用')
    }
    await reload()
  }
  catch (error) {
    importError.value = errorMessage(error)
    await reload()
  }
  finally {
    busy.value = false
  }
}
const registering = ref(false)
const registerId = ref('')
const profile = shallowRef<ReloginEntry | null>(null)
const unregister = ref(false)
const proxy = ref('')
const proxyOptions = computed(() => [
  { value: '', label: '跟随原维护出口' },
  ...proxies.value.map(p => ({ value: p.id, label: p.enabled ? p.name : `${p.name}（已停用）`, disabled: !p.enabled })),
  ...(proxy.value && !proxies.value.some(p => p.id === proxy.value) ? [{ value: proxy.value, label: '原代理不可用', disabled: true }] : []),
])
function proxyLabel(row: ReloginEntry) {
  if (!row.team?.proxyId)
    return row.credentialEgress?.label || '跟随原维护出口'
  return proxyOptions.value.find(p => p.value === row.team?.proxyId)?.label || (proxyLoading.value ? '读取中' : '原代理不可用')
}
function editProfile(row?: ReloginEntry, remove = false) {
  registerId.value = row?.id || ''
  profile.value = row ?? null
  unregister.value = remove
  proxy.value = row?.team?.proxyId || ''
  registering.value = true
  void loadProxies()
}
function openMembers(row: ReloginEntry) {
  motherId.value = row.id
  tab.value = 'members'
}
function seats(row: ReloginEntry) {
  const summary = row.team?.summary
  if (!summary)
    return '尚未刷新成员'
  const available = summary.seats.map(s => `${s.seatType === 'default' ? 'Standard' : s.seatType === 'prolite' ? 'Premium' : s.seatType} 可用 ${s.available ?? '未知'}`)
  return [summary.memberCount == null ? '成员暂不可用' : `${summary.memberCount} 名成员`, ...available].join(' · ')
}
const registerOptions = computed(() => entries.value.filter(e => !e.team?.mother).map(accountOption))
async function register() {
  const row = profile.value ?? entries.value.find(e => e.id === registerId.value && !e.team?.mother)
  if (!row || busy.value)
    return
  busy.value = true
  try {
    await registerTeamMother(row.id, row.revision, !unregister.value, unregister.value ? undefined : proxy.value)
    if (!profile.value)
      motherId.value = row.id
    registering.value = false
    await reload()
  }
  catch (error) {
    toast.error(errorMessage(error))
  }
  finally {
    busy.value = false
  }
}
async function refreshWorkspaces(all = false) {
  const rows = all ? mothers.value : mother.value ? [mother.value] : []
  if (busy.value || !rows.length)
    return
  busy.value = true
  try {
    const results = await maintainReloginBatch({ action: 'workspaces', revisions: Object.fromEntries(rows.map(e => [e.id, e.revision])) })
    const failed = results.filter(r => !r.success)
    if (failed.length)
      toast.warning(`${failed.length} 个未入队：${failed[0]?.message}`)
    else toast.success('已排队刷新工作区')
    await reload()
  }
  catch (error) {
    toast.error(errorMessage(error))
  }
  finally {
    busy.value = false
  }
}
async function refreshMembers() {
  if (!mother.value || blocked.value)
    return
  busy.value = true
  try {
    await startTeamTask({ id: mother.value.id, revision: mother.value.revision, action: 'refresh', workspaceId: workspaceId.value, seatType: 'default', targets: [] })
    toast.success('已排队刷新成员与席位')
    await reload()
  }
  catch (error) {
    toast.error(errorMessage(error))
  }
  finally {
    busy.value = false
  }
}

const maintenanceId = ref('')
const maintenanceOpen = ref(false)
const credentialsOpen = ref(false)
const maintenanceRow = computed(() => entries.value.find(e => e.id === maintenanceId.value) ?? null)
function openMaintenance(row: ReloginEntry) {
  maintenanceId.value = row.id
  maintenanceOpen.value = true
}

const pending = shallowRef<TeamCommand | null>(null)
const pendingName = ref('')
const pendingEmails = ref<string[]>([])
const confirmation = ref(false)
const enroll = ref(true)
const seatType = ref('default')
const mergeMode = ref('manual')
const removeAfter = ref(false)
const consent = ref(false)
const automatic = computed(() => pending.value?.action === 'workspace_merge' && mergeMode.value === 'auto')
const sources = ref<string[]>([])
const sourceRows = computed(() => {
  const rows = new Map(entries.value.map(e => [e.id, e]))
  return (pending.value?.targets ?? []).map(({ entryId }, i) => {
    const row = rows.get(entryId ?? '')
    const options = (row?.maintenance?.workspaces ?? []).filter(w => w.available && w.id !== pending.value?.workspaceId && ['free', 'go', 'plus', 'pro'].includes(w.planType ?? '')).map(w => ({ value: w.id, label: workspaceName(w.name, w.id, w.planType), description: shortWorkspace(w.id) === w.id ? undefined : w.id }))
    return { email: pendingEmails.value[i], options }
  })
})
const intervalSeconds = ref('10')
const retryCount = ref('2')
const retrySeconds = ref('3')
const timing = computed(() => {
  const values = [intervalSeconds.value, retryCount.value, retrySeconds.value]
  if (!values.every((v, i) => /^\d+$/.test(v) && Number(v) <= (i === 1 ? 10 : 120)))
    return null
  return { intervalSeconds: Number(intervalSeconds.value), retryCount: Number(retryCount.value), retrySeconds: Number(retrySeconds.value) }
})
watch([mergeMode, removeAfter, sources, seatType], () => {
  consent.value = false
}, { deep: true })
watch(mergeMode, () => {
  removeAfter.value = false
})
const form = ref({ ...emptyAccountCreateForm(), provider: 'openai' as const })
const { groups, loading: groupsLoading } = useAccountGroupCatalog()
const fields = ref<InstanceType<typeof AccountSetupFields>>()
const commandError = ref('')
const joining = computed(() => ['invite', 'request_join'].includes(pending.value?.action ?? ''))
const merging = computed(() => ['merge_personal', 'workspace_merge'].includes(pending.value?.action ?? ''))
const stale = computed(() => {
  const cmd = pending.value
  if (!cmd)
    return true
  if (cmd.id !== mother.value?.id || cmd.revision !== mother.value.revision || cmd.workspaceId !== workspaceId.value)
    return true
  const rows = new Map(entries.value.map(e => [e.id, e]))
  return cmd.targets.some(t => (t.entryId && rows.get(t.entryId)?.revision !== t.revision)
    || (t.memberId && !snapshot.value?.members.some(m => m.id === t.memberId && m.email === t.email && canSelectMember(m))))
})
const conflictingSource = computed(() => (automatic.value || pending.value?.action === 'merge_personal') && sourceRows.value.some(r => r.options.length > 1))
const sourceValid = computed(() => !merging.value || (!conflictingSource.value && sourceRows.value.every((r, i) => r.options.some(w => w.value === sources.value[i])) && (!automatic.value || consent.value)))
function ask(action: TeamAction, members = false) {
  if (!mother.value || blocked.value)
    return
  let targets: TeamTarget[]
  if (members) {
    targets = (snapshot.value?.members ?? []).filter(m => selectedMembers.value.has(m.id)).map((m) => {
      const entry = entries.value.find(e => e.email.toLowerCase() === m.email.toLowerCase())
      return { email: m.email, memberId: m.id, ...(entry ? { entryId: entry.id, revision: entry.revision } : {}) }
    })
  }
  else {
    targets = entries.value.filter(e => selected.value.has(e.id)).map(e => ({ entryId: e.id, revision: e.revision }))
  }
  if (!targets.length || targets.length > 500) {
    toast.warning('请选择 1–500 个账号')
    return
  }
  if (action === 'merge_personal' && targets.length !== 1) {
    toast.warning('个人空间合并每次选择一个账号，分别确认来源')
    return
  }
  pendingEmails.value = targets.map(target => target.email ?? entries.value.find(row => row.id === target.entryId)?.email ?? '')
  pending.value = { id: mother.value.id, revision: mother.value.revision, action, workspaceId: workspaceId.value, seatType: 'default', targets, confirm: action === 'workspace_merge' ? 'start_workspace_merge' : 'maintain_team' }
  pendingName.value = workspaceName(snapshot.value?.name ?? mother.value.maintenance?.workspaces.find(w => w.id === workspaceId.value)?.name, workspaceId.value)
  enroll.value = true
  seatType.value = 'default'
  mergeMode.value = targets.length > 1 ? 'auto' : 'manual'
  sources.value = targets.map(() => '')
  removeAfter.value = false
  consent.value = false
  commandError.value = ''
  form.value = { ...emptyAccountCreateForm(), provider: 'openai' }
  confirmation.value = true
}
async function execute() {
  if (!pending.value || blocked.value || stale.value || !timing.value)
    return
  busy.value = true
  commandError.value = ''
  try {
    const command: TeamCommand = { ...pending.value, targets: pending.value.targets.map(t => ({ ...t })), seatType: seatType.value, timing: timing.value }
    if (merging.value) {
      if (!sourceValid.value)
        throw new Error('请先刷新该子号工作区，并选择个人空间来源')
      command.targets.forEach((target, i) => {
        target.sourceWorkspaceId = sources.value[i]!
      })
      if (automatic.value) {
        command.action = removeAfter.value ? 'auto_merge_remove' : 'auto_merge'
        command.confirm = removeAfter.value ? 'confirm_auto_merge_and_remove' : 'confirm_auto_merge'
      }
    }
    if (joining.value && enroll.value) {
      const error = accountProxyError(form.value)
      if (error || await fields.value?.validate() === false)
        throw new Error(error || '请检查入池设置')
      command.newAccount = { settings: accountImportSettings(form.value), outboundProxyId: accountCreateEgress(form.value, true).outboundProxyId || undefined, qualityTemplate: accountImportQualityTemplate(form.value) }
    }
    if (stale.value || paused.value || !sourceValid.value)
      throw new Error('账号或工作区已变化，请重新确认')
    await startTeamTask(command)
    confirmation.value = false
    selected.value = new Set()
    selectedMembers.value = new Set()
    tab.value = 'history'
    toast.success('任务已排队，可在任务记录查看逐账号结果')
    await reload()
  }
  catch (error) {
    commandError.value = errorMessage(error)
    await reload()
  }
  finally {
    busy.value = false
  }
}
function taskWorkspaceName(id: string, entry: ReloginEntry | null | undefined = mother.value) {
  const workspace = entry?.maintenance?.workspaces.find(w => w.id === id)
  return workspace?.name?.trim() ? workspaceName(workspace.name, id, workspace.planType) : id
}
const removal = shallowRef<{ id: string, revision: number, batch: string, workspace: string, workspaceName: string, email: string } | null>(null)
const removalOpen = ref(false)
const awaitingRemoval = computed(() => {
  const batch = current.value
  if (batch?.action !== 'workspace_merge')
    return false
  const step = batch.items[0]?.step
  return (batch.status === 'waiting' && step === 'await_removal')
    || (['failed', 'uncertain'].includes(batch.status) && step === 'inspect_removal')
})
const removalCurrent = computed(() => detailCurrent.value && awaitingRemoval.value && !!removal.value
  && removal.value.id === mother.value?.id && removal.value.revision === mother.value.revision
  && removal.value.batch === current.value?.id)
function askRemoval() {
  if (!mother.value || !current.value || !awaitingRemoval.value || !detailCurrent.value)
    return
  const workspace = current.value.workspaceId
  removal.value = { id: mother.value.id, revision: mother.value.revision, batch: current.value.id, workspace, workspaceName: taskWorkspaceName(workspace), email: current.value.items[0]!.email }
  removalOpen.value = true
}
async function control(resume: boolean, remove = false) {
  if (!mother.value || busy.value || !current.value || !detailCurrent.value)
    return
  if (remove && !removalCurrent.value) {
    toast.warning('任务已变化，请重新确认')
    removalOpen.value = false
    return
  }
  busy.value = true
  try {
    await controlTeamTask(mother.value.id, mother.value.revision, resume, remove ? removal.value?.batch : undefined)
    removalOpen.value = false
    await reload()
  }
  catch (error) {
    toast.error(errorMessage(error))
  }
  finally {
    busy.value = false
  }
}
const batches = computed(() => [detail.value?.batch, ...(detail.value?.history ?? [])].filter((b): b is NonNullable<typeof b> => !!b))
const autoTask = computed(() => ['auto_merge', 'auto_merge_remove'].includes(current.value?.action ?? ''))
const unfinished = computed(() => awaitingRemoval.value || (autoTask.value && current.value?.status === 'uncertain') || (current.value?.action === 'workspace_merge' && ['waiting', 'failed'].includes(current.value.status)) || current.value?.items.some(item => ['queued', 'running'].includes(item.status) || (item.step === 'apply_quality' && ['failed', 'uncertain'].includes(item.status))))
const resumable = computed(() => current.value && (autoTask.value || current.value.action === 'workspace_merge' ? ['failed', 'uncertain', 'waiting'].includes(current.value.status) : current.value.items.some(item => ['failed', 'uncertain', 'cancelled'].includes(item.status))))
</script>

<template>
  <div class="team-maintenance space-y-5">
    <BasePageHeader title="账号维护" class="pb-0">
      <template #actions>
        <BaseButton :disabled="busy" @click="importing = true">
          导入账号资料
        </BaseButton>
        <BaseButton variant="secondary" :disabled="busy" @click="editProfile()">
          登记已有母号
        </BaseButton>
        <BaseButton variant="secondary" :disabled="busy" :loading="loading" @click="reload">
          刷新页面
        </BaseButton>
      </template>
    </BasePageHeader>
    <p v-if="failure || detailFailure" role="alert" class="text-cp-error">
      {{ failure || detailFailure }}（保留上次读取结果）
    </p>
    <p v-if="paused" class="text-cp-warning">
      维护队列已暂停，请在失效重登恢复队列。
    </p>
    <div class="flex flex-wrap items-center justify-between gap-3">
      <BaseSegmented v-model="tab" :options="tabs" label="账号维护页面" size="sm" class="team-tabs" />
      <nav class="flex flex-wrap gap-4 text-cp-sm text-cp-text-secondary" aria-label="关联页面">
        <RouterLink to="/relogin" class="hover:text-cp-primary">
          失效重登
        </RouterLink>
        <RouterLink to="/quality-ops" class="hover:text-cp-primary">
          质量运维
        </RouterLink>
        <RouterLink to="/proxies" class="hover:text-cp-primary">
          代理管理
        </RouterLink>
      </nav>
    </div>
    <section v-if="tab !== 'mothers'" class="grid min-w-0 gap-3 rounded-cp-lg border border-cp-border-secondary bg-cp-bg-container p-4">
      <div class="grid min-w-0 gap-3 md:grid-cols-2">
        <div class="min-w-0" :class="{ 'md:col-span-2': tab === 'history' }">
          <div id="team-mother-label" class="mb-1 block text-cp-sm">
            母号
          </div><BaseSelect id="team-mother" v-model="motherId" :options="motherOptions" aria-labelledby="team-mother-label" placeholder="选择母号" :disabled="busy" />
        </div>
        <div v-if="tab !== 'history'" class="min-w-0">
          <div id="team-workspace-label" class="mb-1 block text-cp-sm">
            目标工作区
          </div><BaseSelect id="team-workspace" v-model="workspaceId" :options="workspaces" aria-labelledby="team-workspace-label" :placeholder="workspaces.length ? '请重新选择工作区' : '先刷新母号工作区'" :disabled="busy" />
        </div>
      </div>
      <div v-if="mother && tab !== 'history'" class="flex flex-wrap items-center gap-2 text-cp-sm">
        <ReloginSessionStatus class="team-session" :row="mother" />
        <span class="mr-auto break-all text-cp-text-secondary">维护出口：{{ proxyLabel(mother) }}</span>
        <BaseButton size="sm" variant="secondary" :disabled="busy" @click="openMaintenance(mother)">
          登录与维护
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="taskBusy || paused" @click="refreshWorkspaces()">
          刷新工作区
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="blocked" @click="refreshMembers">
          刷新成员与席位
        </BaseButton>
      </div>
      <p v-if="detail?.snapshotError && tab === 'members'" class="text-cp-sm text-cp-warning">
        {{ detail.snapshotError }}
      </p>
      <BaseButton v-if="current && taskNeedsFollowup && tab !== 'history'" variant="link" size="sm" @click="tab = 'history'">
        {{ actionLabels[current.action] }} · {{ statusLabels[current.status] }}，查看任务
      </BaseButton>
      <div v-if="workspaceId && tab !== 'history'" class="flex flex-wrap items-center gap-2 text-cp-xs text-cp-text-secondary">
        <span class="break-all">工作区 ID：{{ workspaceId }}</span><BaseButton variant="link" size="sm" @click="copyText(workspaceId)">
          复制
        </BaseButton>
        <span v-if="mother?.workspaceId && mother.workspaceId !== workspaceId">当前授权：{{ shortWorkspace(mother.workspaceId) }}</span>
        <span v-if="snapshot">成员更新：{{ formatDateTime(snapshot.checkedAt) }}</span>
      </div>
      <p v-if="!mothers.length" class="text-cp-sm text-cp-text-secondary">
        先导入或登记母号，再刷新它的工作区。
      </p>
    </section>
    <section v-if="tab === 'mothers'" class="space-y-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <strong>母号 {{ mothers.length }}</strong>
        <BaseButton variant="secondary" :disabled="busy || !mothers.length || paused" @click="refreshWorkspaces(true)">
          批量刷新母号工作区
        </BaseButton>
      </div>
      <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary bg-cp-bg-container">
        <article v-for="row in mothers" :key="row.id" :data-team-mother="row.id" class="grid min-w-0 items-center gap-3 p-4 text-cp-sm xl:grid-cols-[minmax(0,1fr)_minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.2fr)]">
          <div class="min-w-0 break-all">
            <strong>{{ reloginDisplayName(row) }}</strong>
            <div v-if="reloginDisplayName(row) !== row.email" class="text-cp-xs text-cp-text-secondary">
              {{ row.email }}
            </div>
            <ReloginSessionStatus :row="row" />
          </div>
          <div class="min-w-0 break-all">
            <div v-for="workspace in workspaceOptions(row)" :key="workspace.value">
              {{ workspace.label }}
              <div v-if="workspace.value === row.team?.summary?.workspaceId" class="text-cp-xs" :class="row.team.snapshotError ? 'text-cp-warning' : 'text-cp-text-secondary'">
                {{ seats(row) }} · {{ row.team.snapshotError ? '待刷新' : formatDateTime(row.team.summary.checkedAt) }}
              </div>
            </div>
            <span v-if="!workspaceOptions(row).length" class="text-cp-text-secondary">暂无可用团队工作区</span>
          </div>
          <div class="min-w-0 break-all">
            <div>维护出口：{{ proxyLabel(row) }}</div>
            <BaseButton v-if="row.team?.batch" size="sm" variant="link" @click="motherId = row.id; tab = 'history'">
              {{ actionLabels[row.team.batch.action] }} · {{ statusLabels[row.team.batch.status] }}
            </BaseButton>
          </div>
          <div class="grid grid-cols-2 gap-2 sm:flex sm:flex-wrap xl:grid">
            <BaseButton size="sm" :disabled="busy" @click="openMembers(row)">
              查看工作区
            </BaseButton>
            <BaseButton size="sm" variant="secondary" :disabled="busy" @click="openMaintenance(row)">
              登录与维护
            </BaseButton>
            <BaseButton size="sm" variant="secondary" :disabled="busy || maintenanceBusy(row)" @click="editProfile(row)">
              设置代理
            </BaseButton>
            <BaseButton size="sm" variant="link" :disabled="busy || maintenanceBusy(row) || needsFollowup(row.team?.batch)" @click="editProfile(row, true)">
              取消登记
            </BaseButton>
          </div>
        </article>
        <p v-if="!mothers.length" class="p-4 text-cp-text-secondary">
          先导入或登记母号，再刷新它的工作区。
        </p>
      </div>
    </section>
    <section v-else-if="tab === 'members'" class="space-y-4">
      <div v-if="snapshot" class="space-y-4">
        <h3 class="break-words font-semibold">
          {{ workspaceName(snapshot.name, snapshot.workspaceId, snapshot.planType) }}
        </h3>
        <div class="grid gap-3 sm:grid-cols-2">
          <div v-for="seat in snapshot.seats" :key="seat.seatType" class="rounded-cp-lg border border-cp-border-secondary p-3 text-cp-sm">
            <strong>{{ seat.seatType === 'prolite' ? 'Premium' : seat.seatType === 'default' ? 'Standard' : seat.seatType }}</strong>
            <div>已购买 {{ seat.paid ?? '未知' }} · 已分配 {{ seat.used ?? '未知' }} · 可用 {{ seat.available ?? '未知' }} · 临停 {{ seat.held ?? '未知' }}</div>
          </div>
        </div>
        <p v-if="snapshot.seatsError" class="text-cp-warning">
          {{ snapshot.seatsError }}
        </p>
        <div class="flex flex-wrap items-center gap-2">
          <BaseCheckbox label="本页成员" show-label :model-value="selectableMembers.length > 0 && selectableMembers.every(member => selectedMembers.has(member.id))" :disabled="!selectableMembers.length" @update:model-value="value => selectedMembers = toggleSelection(selectedMembers, selectableMembers.map(member => member.id), value)" />
          <strong>{{ snapshot.membersUnavailable ? '成员列表暂不可用' : `成员 ${snapshot.members.length}` }}</strong><BaseButton size="sm" variant="destructive" :disabled="snapshot.membersUnavailable || !selectedMembers.size || blocked || !!detail?.snapshotError" @click="ask('kick', true)">
            移出选中成员（{{ selectedMembers.size }}）
          </BaseButton>
        </div>
        <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary">
          <div v-for="member in visibleMembers" :key="member.id" class="flex min-w-0 items-start gap-3 p-3">
            <BaseCheckbox :model-value="selectedMembers.has(member.id)" :disabled="!canSelectMember(member)" :aria-label="`选择成员 ${member.email}`" @update:model-value="value => selectedMembers = toggleSelection(selectedMembers, [member.id], value)" />
            <div class="min-w-0 flex-1 [overflow-wrap:anywhere]">
              <div>{{ member.name || member.email }}</div><div class="break-all text-cp-xs text-cp-text-secondary">
                <span v-if="member.name && member.name !== member.email">{{ member.email }} · </span>{{ member.role || '角色未知' }} · {{ member.seatType || '席位未知' }}<span v-if="member.reclaimableSeatType"> · 临停席位 {{ member.reclaimableSeatType }}</span>
              </div>
            </div>
          </div>
        </div>
        <BaseTablePagination v-if="!snapshot.membersUnavailable" :pagination="{ currentPage: memberPage, pageSize, pageSizes: [25], total: snapshot.members.length }" :loading="false" @page-change="memberPage = $event" />
        <p v-if="snapshot.invitationsUnavailable" class="text-cp-warning">
          邀请与入队申请暂不可用
        </p>
        <details v-else class="rounded-cp-lg border border-cp-border-secondary p-3">
          <summary>邀请与入队申请（{{ snapshot.invitations.length }}）</summary><div v-for="invite in snapshot.invitations" :key="invite.id" class="break-all py-2 text-cp-sm">
            {{ invite.email }} · {{ invite.status || '待处理' }} · {{ invite.seatType || '席位未指定' }}
          </div>
        </details>
      </div>
      <p v-else class="text-cp-text-secondary">
        点击“刷新成员与席位”加载。
      </p>
    </section>
    <section v-else-if="tab === 'children'" class="space-y-3">
      <BaseInput v-model="search" aria-label="搜索子号" placeholder="搜索昵称或邮箱" />
      <div class="flex flex-wrap items-center gap-2">
        <BaseCheckbox label="本页" show-label :disabled="!visible.length" :model-value="visible.length > 0 && visible.every(e => selected.has(e.id))" @update:model-value="value => selected = toggleSelection(selected, visible.map(e => e.id), value)" />
        <span class="text-cp-sm">已选 {{ selectionCount }}</span>
        <BaseButton variant="link" size="sm" :disabled="!selectionCount" @click="selected = new Set()">
          清空选择
        </BaseButton>
        <BaseButton :disabled="!selectionCount || blocked" @click="ask('invite')">
          邀请并入队
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!selectionCount || blocked" @click="ask('request_join')">
          申请并批准
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!selectionCount || blocked" @click="ask('leave')">
          批量退出
        </BaseButton>
        <BaseButton variant="secondary" :disabled="selectionCount !== 1 || blocked" @click="ask('merge_personal')">
          个人空间合并
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!selectionCount || blocked" @click="ask('workspace_merge')">
          空间合并任务
        </BaseButton>
      </div>
      <p v-if="qualityError" role="status" class="text-cp-sm text-cp-warning">
        质量状态刷新失败。
      </p>
      <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary">
        <div v-for="row in visible" :key="row.id" :data-team-entry="row.id" class="flex min-w-0 items-start gap-3 p-3">
          <BaseCheckbox :model-value="selected.has(row.id)" :aria-label="`选择 ${row.email}`" @update:model-value="value => selected = toggleSelection(selected, [row.id], value)" />
          <div class="min-w-0 flex-1">
            <div class="break-words font-medium">
              {{ reloginDisplayName(row) }}
            </div><div v-if="reloginDisplayName(row) !== row.email" class="break-all text-cp-xs text-cp-text-secondary">
              {{ row.email }}
            </div><div class="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-cp-xs">
              <ReloginSessionStatus class="team-session" :row="row" /><span v-if="row.workspaceId">当前授权 {{ shortWorkspace(row.workspaceId) }}</span><span v-if="row.poolAccountIds.length">已入池 {{ row.poolAccountIds.length }} 个工作区</span>
            </div><div v-if="row.poolAccounts?.length" class="break-all text-cp-xs text-cp-text-secondary">
              {{ row.poolAccounts.map(a => shortWorkspace(a.workspaceId)).join('、') }}
            </div>
            <div v-for="item in qualityRows(row)" :key="item.id" class="text-cp-xs" :class="qualityStatusColor(item.result.lastStatus)">
              <span v-if="row.poolAccountIds.length > 1">{{ item.workspace }} · </span>{{ qualityVerdictLabel(item.result.lastStatus, item.result.detectionMode) }}<span v-if="item.result.running"> · 检测中</span><span v-else-if="item.result.pending"> · 等待检测</span>
            </div>
            <div v-if="row.poolAccountIds.length && !qualityRows(row).length && !qualityError" class="text-cp-xs text-cp-text-secondary">
              {{ qualityLoading ? '读取质量状态中' : '未配置质量检测' }}
            </div>
          </div>
          <BaseButton size="sm" variant="secondary" @click="openMaintenance(row)">
            维护
          </BaseButton>
        </div>
        <p v-if="!visible.length" class="p-4 text-cp-text-secondary">
          {{ loading ? '正在读取' : '没有匹配的子号' }}
        </p>
      </div>
      <BaseTablePagination :pagination="{ currentPage: page, pageSize, pageSizes: [25], total: children.length }" :loading="false" @page-change="page = $event" />
    </section>
    <section v-else class="space-y-4">
      <div class="flex flex-wrap gap-2">
        <BaseButton variant="secondary" :disabled="!batches.length" @click="downloadJson(batches, 'team-maintenance-history.json')">
          导出结果
        </BaseButton>
        <BaseButton v-if="awaitingRemoval" variant="destructive" :disabled="taskBusy || paused || !detailCurrent" @click="askRemoval">
          确认移出成员
        </BaseButton>
        <BaseButton v-else variant="secondary" :disabled="!resumable || taskBusy || paused || !detailCurrent" @click="control(true)">
          {{ current?.action === 'workspace_merge' && current.status === 'waiting' ? '核实入队与迁移' : '核实并继续未完成项' }}
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!unfinished || busy || !detailCurrent" @click="control(false)">
          {{ awaitingRemoval ? '保留成员并结束' : '停止后续步骤' }}
        </BaseButton>
      </div>
      <article v-for="batch in batches" :key="batch.id" class="rounded-cp-lg border border-cp-border-secondary p-4">
        <div class="flex flex-wrap justify-between gap-2">
          <strong>{{ actionLabels[batch.action] }} · {{ statusLabels[batch.status] }}</strong><span class="text-cp-xs text-cp-text-secondary">{{ formatDateTime(batch.createdAt) }}</span>
        </div>
        <div class="mt-1 text-cp-sm text-cp-text-secondary [overflow-wrap:anywhere]">
          <span v-if="batch.items.length === 1 && batch.items[0]?.sourceWorkspaceId">{{ taskWorkspaceName(batch.items[0].sourceWorkspaceId, entries.find(row => row.id === batch.items[0]?.entryId) ?? null) }} → </span>{{ taskWorkspaceName(batch.workspaceId) }}<span v-if="batch.enroll"> · 成员确认后入池</span>
        </div>
        <div v-if="batch.items.length > 1" class="mt-2 text-cp-sm">
          已完成 {{ batch.items.filter(i => i.status === 'succeeded').length }}/{{ batch.items.length }}
          · 失败 {{ batch.items.filter(i => i.status === 'failed').length }}
          · 待核实 {{ batch.items.filter(i => i.status === 'uncertain').length }}
        </div>
        <div class="mt-3 max-h-[32rem] divide-y divide-cp-border-secondary overflow-y-auto">
          <div v-for="(item, index) in batch.items" :key="index" class="min-w-0 py-3 text-cp-sm">
            <div class="flex flex-wrap justify-between gap-2">
              <span class="break-all">{{ item.email }}</span><span :class="item.status === 'succeeded' ? 'text-cp-success' : ['failed', 'uncertain'].includes(item.status) ? 'text-cp-warning' : 'text-cp-primary'">{{ statusLabels[item.status] }}</span>
            </div>
            <div v-if="batch.items.length > 1 && item.sourceWorkspaceId" class="break-all text-cp-text-secondary">
              {{ taskWorkspaceName(item.sourceWorkspaceId, entries.find(row => row.id === item.entryId) ?? null) }}
            </div>
            <div v-if="item.status !== 'succeeded' || item.message !== '已完成'" class="text-cp-text-secondary [overflow-wrap:anywhere]">
              {{ item.message }}
            </div>
          </div>
        </div>
      </article>
      <p v-if="!batches.length" class="text-cp-text-secondary">
        当前母号还没有任务记录。
      </p>
    </section>

    <BaseModal v-model="importing" title="导入账号资料" size="lg" :dismissible="!busy">
      <BaseTextarea v-model="importText" :rows="8" :disabled="busy" wrap="off" spellcheck="false" aria-label="账号资料" placeholder="邮箱----密码----2FA 密钥，每行一个；也支持已有 JSON 格式" />
      <div class="mt-3 flex flex-wrap gap-4">
        <BaseCheckbox v-model="asMother" :disabled="busy" label="登记为母号" show-label /><BaseCheckbox v-model="replace" :disabled="busy" label="确认替换已有资料" show-label />
      </div>
      <BaseSelect v-if="asMother" v-model="importProxy" class="mt-3" :options="proxyOptions" aria-label="母号维护代理" :disabled="busy || proxyLoading" />
      <p v-if="importError" role="alert" class="text-cp-error">
        {{ importError }}
      </p>
      <template #footer>
        <BaseButton :loading="busy" :disabled="!importCanSave" @click="saveImport">
          保存资料
        </BaseButton>
      </template>
    </BaseModal>
    <BaseModal v-model="registering" :title="unregister ? '取消母号登记' : profile ? '设置母号代理' : '登记已有母号'" :dismissible="!busy">
      <div class="space-y-3">
        <p v-if="profile" class="break-all">
          {{ profile.email }}
        </p>
        <BaseSelect v-else v-model="registerId" :options="registerOptions" aria-label="选择已有账号资料" :disabled="busy" />
        <p v-if="unregister">
          仅取消母号登记并解除专用代理，保留账号资料和历史记录。
        </p>
        <template v-else>
          <div class="text-cp-sm">
            母号维护代理
          </div>
          <BaseSelect v-model="proxy" :options="proxyOptions" aria-label="母号维护代理" :disabled="busy || proxyLoading" />
          <p class="text-cp-sm text-cp-text-secondary">
            用于母号登录与团队维护，子号使用自己的出口。
          </p>
        </template>
      </div>
      <template #footer>
        <BaseButton :loading="busy" :disabled="!registerId || (!unregister && (proxyLoading || (!!proxy && !proxies.some(p => p.id === proxy && p.enabled))))" @click="register">
          {{ unregister ? '确认取消登记' : profile ? '保存代理' : '登记母号' }}
        </BaseButton>
      </template>
    </BaseModal>
    <BaseModal v-model="removalOpen" title="合并后移出成员" :dismissible="!busy">
      <div v-if="removal" class="space-y-3 [overflow-wrap:anywhere]">
        <p>{{ removal.email }}</p>
        <div>
          <p>{{ removal.workspaceName }}</p>
          <p v-if="removal.workspaceName !== removal.workspace && shortWorkspace(removal.workspace) !== removal.workspace" class="text-cp-sm text-cp-text-secondary">
            {{ removal.workspace }}
          </p>
        </div>
        <p class="text-cp-warning">
          确认已核对迁移内容。移出后，成员可能无法再访问已迁移的数据。
        </p>
        <p v-if="!removalCurrent" role="alert" class="text-cp-error">
          任务已变化或详情未更新，请关闭后重新核对。
        </p>
      </div>
      <template #footer>
        <BaseButton variant="secondary" :disabled="busy" @click="removalOpen = false">
          取消
        </BaseButton>
        <BaseButton variant="destructive" :loading="busy" :disabled="paused || !removalCurrent" @click="control(true, true)">
          确认移出
        </BaseButton>
      </template>
    </BaseModal>
    <BaseModal v-model="confirmation" :title="pending ? actionLabels[pending.action] : '团队操作'" size="lg" :dismissible="!busy" @after-leave="!confirmation && (pending = null)">
      <div v-if="pending" class="space-y-4">
        <p class="break-words">
          {{ pendingName }} · 共 {{ pending.targets.length }} 个账号
        </p>
        <div v-if="!merging" class="max-h-32 overflow-y-auto rounded-cp border border-cp-border-secondary p-2 text-cp-sm">
          <div v-for="email in pendingEmails" :key="email" class="break-all">
            {{ email }}
          </div>
        </div>
        <p v-if="['kick', 'leave'].includes(pending.action)" class="text-cp-warning">
          移出后，该工作区的请求可能失败。
        </p>
        <template v-if="joining || pending.action === 'workspace_merge'">
          <div id="team-seat-label" class="block text-cp-sm">
            席位类型
          </div><BaseSelect id="team-seat" v-model="seatType" :options="[{ value: 'default', label: 'Standard' }, { value: 'prolite', label: 'Premium' }]" aria-labelledby="team-seat-label" :disabled="busy" />
        </template>
        <template v-if="joining">
          <div class="flex items-center gap-2">
            <BaseSwitch v-model="enroll" :disabled="busy" aria-label="加入后自动入池" /><span>成员确认后自动授权入池</span>
          </div><p v-if="enroll" class="text-cp-xs text-cp-text-secondary">
            已入池账号保留设置；应用所选质量模板，自动重登跟随此团队。
          </p><AccountSetupFields v-if="enroll" ref="fields" v-model="form" hide-provider :groups="groups" :groups-loading="groupsLoading" :disabled="busy" :proxy-error="accountProxyError(form)" />
        </template>
        <template v-if="merging">
          <template v-if="pending.action === 'workspace_merge'">
            <BaseSegmented v-if="pending.targets.length === 1" v-model="mergeMode" :disabled="busy" label="合并方式" :options="[{ value: 'manual', label: '手动确认' }, { value: 'auto', label: '自动合并' }]" />
            <strong v-else>批量自动合并</strong>
            <p v-if="!automatic" class="text-cp-sm">
              本人接受邀请并迁移，核实后再决定是否移出。
            </p>
          </template>
          <div class="max-h-64 space-y-3 overflow-y-auto">
            <div v-for="(row, i) in sourceRows" :key="i" class="space-y-1">
              <div class="break-all text-cp-sm">
                {{ row.email }}
              </div>
              <BaseSelect v-model="sources[i]" :options="row.options" :aria-label="sourceRows.length > 1 ? `个人空间来源 ${row.email}` : '个人空间来源'" :placeholder="row.options.length ? '选择个人空间来源' : '请先在子号维护中刷新工作区'" :disabled="busy || !row.options.length" />
            </div>
          </div>
          <p v-if="conflictingSource" role="alert" class="text-cp-warning">
            发现多个个人空间，请单选该子号并使用手动确认。
          </p>
          <template v-if="automatic">
            <BaseCheckbox v-model="removeAfter" label="合并成功后自动移出成员" show-label :disabled="busy" />
            <p v-if="removeAfter" class="text-cp-warning">
              移出后，成员可能无法再访问迁移的数据。
            </p>
            <BaseCheckbox v-model="consent" :label="removeAfter ? '确认自动入队、不可撤回的迁移和移出' : '确认自动入队并迁移，合并无法撤回'" show-label :disabled="busy" />
          </template>
          <p v-else class="text-cp-warning">
            个人空间合并无法撤回；移出团队后可能无法访问已迁移的数据。
          </p>
        </template>
        <details class="text-cp-sm">
          <summary class="cursor-pointer">
            操作间隔与重试
          </summary>
          <div class="mt-2 grid gap-3 sm:grid-cols-3">
            <div><span id="team-interval-label">操作间隔（秒）</span><BaseInput v-model="intervalSeconds" aria-labelledby="team-interval-label" type="number" min="0" max="120" :disabled="busy" /></div>
            <div><span id="team-retries-label">重试次数</span><BaseInput v-model="retryCount" aria-labelledby="team-retries-label" type="number" min="0" max="10" :disabled="busy" /></div>
            <div><span id="team-retry-delay-label">重试间隔（秒）</span><BaseInput v-model="retrySeconds" aria-labelledby="team-retry-delay-label" type="number" min="0" max="120" :disabled="busy" /></div>
          </div>
        </details>
        <p v-if="!timing" role="alert" class="text-cp-error">
          间隔请填 0–120 秒，重试请填 0–10 次。
        </p>
        <p v-if="commandError || stale" role="alert" class="text-cp-error">
          {{ stale ? '所选账号或工作区已变化，请关闭后重新选择' : commandError }}
        </p>
      </div>
      <template #footer>
        <BaseButton variant="secondary" :disabled="busy" @click="confirmation = false">
          取消
        </BaseButton><BaseButton :variant="automatic && removeAfter ? 'destructive' : 'primary'" :loading="busy" :disabled="blocked || stale || !sourceValid || !timing" @click="execute">
          {{ automatic ? (removeAfter ? '合并并移出' : '开始自动合并') : '确认执行' }}
        </BaseButton>
      </template>
    </BaseModal>
    <ReloginMaintenanceModal v-model="maintenanceOpen" :entry="maintenanceRow" :mother-proxy-label="maintenanceRow ? proxyLabel(maintenanceRow) : undefined" @changed="reload" @credentials="credentialsOpen = true" />
    <ReloginCredentialsModal v-model="credentialsOpen" :entry="maintenanceRow" @changed="reload" />
  </div>
</template>

<style scoped>
.team-session {
  display: flex;
  flex-wrap: wrap;
  column-gap: 0.875rem;
}
.team-session :deep(span.w-8) {
  width: auto;
}
@media (max-width: 480px) {
  .team-tabs {
    width: 100%;
    height: auto;
    grid-template-columns: repeat(2, minmax(0, 1fr)) !important;
  }

  .team-tabs > :deep(span) {
    display: none;
  }
  .team-tabs :deep(button) {
    min-height: 36px;
  }
  .team-tabs :deep(button[aria-checked='true']) {
    background: var(--cp-color-primary-container);
  }
}
</style>
