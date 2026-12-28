<script setup lang="ts">
import type { QualityMonitoring } from '@/api/modules/quality-ops'
import type { ReloginEntry, ReloginList } from '@/api/modules/relogin'
import type { ReportSummary } from '@/api/modules/team-desk'
import type { TeamAction, TeamBatch, TeamCommand, TeamMember, TeamTarget, TeamView } from '@/api/modules/team-maintenance'
import { ChevronDown, RefreshCw, Settings2, Upload, UserPlus } from '@lucide/vue'
import { useEventListener, useIntervalFn, useNow } from '@vueuse/core'
import { computed, onBeforeUnmount, onMounted, provide, ref, shallowRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { getQualityMonitoring } from '@/api/modules/quality-ops'
import { getRelogin, maintainReloginBatch } from '@/api/modules/relogin'
import { teamDesk } from '@/api/modules/team-desk'
import { controlTeamTask, getTeamDetail, registerTeamMother, startTeamTask } from '@/api/modules/team-maintenance'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseMenuItem from '@/components/base/BaseMenuItem.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BasePageHeader from '@/components/base/BasePageHeader.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import { toast } from '@/components/base/BaseToast'
import { useAccountGroupCatalog } from '@/composables/useAccountGroupCatalog'
import { useCopyText } from '@/composables/useCopyText'
import { useDownload } from '@/composables/useDownload'
import { useProxyCatalog } from '@/composables/useProxyCatalog'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import AccountSetupFields from '../accounts/components/AccountCreateModal/AccountSetupFields.vue'
import { accountCreateEgress, accountImportQualityTemplate, accountImportSettings, accountProxyError, emptyAccountCreateForm } from '../accounts/components/AccountCreateModal/model'
import MaintenanceProxySelect from '../accounts/components/MaintenanceProxySelect.vue'
import AccountName from '../relogin/components/AccountName.vue'
import ReloginEgress from '../relogin/components/ReloginEgress.vue'
import ReloginEmailVerification from '../relogin/components/ReloginEmailVerification.vue'
import ReloginSessionStatus from '../relogin/components/ReloginSessionStatus.vue'
import { enrollmentPreview } from '../relogin/enrollment-plan'
import AccountList from '../relogin/index.vue'
import { maintenanceBusy, rotatingTotp } from '../relogin/maintenance'
import { maintenanceProxies } from '../relogin/maintenance-egress'
import { reloginDisplayName, shortWorkspace } from '../relogin/presentation'
import MemberHistory from './MemberHistory.vue'
import MotherReports from './MotherReports.vue'
import NumberDesk from './NumberDesk.vue'
import { actionLabels, roleLabel, seatLabel, statusLabels, toggleSelection, workspaceName, workspaceOptions } from './presentation'
import SeatDesk from './SeatDesk.vue'
import SpaceDesk from './SpaceDesk.vue'
import TeamInbox from './TeamInbox.vue'

const route = useRoute()
const list = shallowRef<ReloginList>()
const entries = computed(() => list.value?.items ?? [])
const emailChallenges = computed(() => entries.value.filter(entry => entry.emailVerification))
const emailNow = useNow({ scheduler: callback => useIntervalFn(callback, 1000) })
const accountList = ref<InstanceType<typeof AccountList>>()
const syncingMail = ref(false)
const reportRefresh = ref(0)
const accountBusy = ref(false)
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
const paused = computed(() => list.value?.settings.paused ?? false)
const tab = ref('accounts')
const tabs = [{ value: 'accounts', label: '账号管理' }, { value: 'mothers', label: '母号管理' }, { value: 'members', label: '工作区与成员' }, { value: 'spaces', label: '空间合并' }, { value: 'history', label: '任务记录' }, { value: 'seats', label: '席位恢复' }, { value: 'mail', label: '邮件管理' }, { value: 'numbers', label: '验证管理' }]
const snapshot = computed(() => detail.value?.snapshot?.workspaceId === workspaceId.value ? detail.value.snapshot : null)
const taskBusy = computed(() => busy.value || accountBusy.value || (!!mother.value && maintenanceBusy(mother.value)))
const current = computed(() => detail.value?.batch)
const detailCurrent = computed(() => !!mother.value && mother.value.revision === detailRevision.value && !failure.value && !detailFailure.value)
const membersRefreshing = computed(() => loading.value && !!mother.value && !!snapshot.value
  && detailRevision.value !== undefined && !detailCurrent.value && !failure.value && !detailFailure.value)
function needsFollowup(batch: TeamView['batch'] | undefined) {
  return !!batch && (['uncertain', 'waiting'].includes(batch.status) || (batch.status === 'failed' && !['refresh', 'scan_seats'].includes(batch.action)))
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
async function reload(poll = false) {
  if (!poll && list.value)
    void accountList.value?.loadProfiles()
  listController?.abort()
  loading.value = true
  const controller = new AbortController()
  listController = controller
  try {
    const value = await getRelogin({ signal: controller.signal, silent: true })
    if (!alive || controller.signal.aborted)
      return
    list.value = value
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
    if (!poll || ((!busy.value && !accountBusy.value) && (!detailCurrent.value || !detail.value)))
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
function refreshPage() {
  if (tab.value === 'mothers')
    reportRefresh.value++
  return reload()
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
const trackingRotation = computed(() => tab.value === 'accounts' && !paused.value && entries.value.some(rotatingTotp))
function pollList() {
  // Long maintenance requests can pause for email input before returning their receipt.
  if (!loading.value && !document.hidden)
    void reload(true)
}
const { pause } = useIntervalFn(pollList, computed(() => trackingRotation.value && !failure.value ? 1500 : 5000))
useEventListener(document, 'visibilitychange', () => {
  if (trackingRotation.value)
    pollList()
})
onBeforeUnmount(() => {
  alive = false
  pause()
  listController?.abort()
  detailController?.abort()
  qualityController?.abort()
})

const pageSize = 25
const visible = shallowRef<ReloginEntry[]>([])
const memberEmails = computed(() => {
  if (!mothers.value.length)
    return new Set<string>()
  if ((!detailCurrent.value && !membersRefreshing.value) || !snapshot.value || snapshot.value.membersUnavailable || detail.value?.snapshotError)
    return null
  return new Set(snapshot.value.members.filter(m => m.active && canSelectMember(m)).map(m => m.email.trim().toLowerCase()))
})
const selectedMother = computed(() => mothers.value.some(row => selected.value.has(row.id)))
const teamDisabled = computed(() => blocked.value || selectedMother.value || !selected.value.size || selected.value.size > 500)
const memberSearch = ref('')
const memberStatus = ref('')
const filteredMembers = computed(() => (snapshot.value?.members ?? []).filter(m =>
  `${m.email} ${m.name} ${m.role} ${m.seatType} ${roleLabel(m.role)} ${seatLabel(m.seatType)}`.toLowerCase().includes(memberSearch.value.trim().toLowerCase())
  && (!memberStatus.value || (memberStatus.value === 'held' ? !!m.reclaimableSeatType : m.active === (memberStatus.value === 'active')))))
const visibleMembers = computed(() => filteredMembers.value.slice((memberPage.value - 1) * pageSize, memberPage.value * pageSize))
watch([memberSearch, memberStatus], () => {
  selectedMembers.value = new Set()
  memberPage.value = 1
})
function canSelectMember(member: TeamMember) {
  return member.email.toLowerCase() !== mother.value?.email.toLowerCase() && ['standard-user', 'member', 'user'].includes(member.role)
}
const selectableMembers = computed(() => visibleMembers.value.filter(canSelectMember))
const spaceDirectory = computed(() => memberEmails.value && snapshot.value ? snapshot.value.members.filter(canSelectMember) : [])
const quality = shallowRef<Record<string, QualityMonitoring>>({})
const qualityError = ref(false)
const qualityLoading = ref(false)
const visibleAccountIds = computed(() => tab.value === 'accounts' ? [...new Set(visible.value.flatMap(row => row.poolAccountIds))].sort() : [])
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
let lastQualityRefresh = 0
watch([() => visibleAccountIds.value.join(','), entries], ([ids], [previousIds]) => {
  if (ids !== previousIds)
    quality.value = {}
  else if (trackingRotation.value && Date.now() - lastQualityRefresh < 5000)
    return
  lastQualityRefresh = Date.now()
  void loadQuality()
}, { flush: 'post' })
watch(snapshot, (value) => {
  selectedMembers.value = new Set([...selectedMembers.value].filter(id => value?.members.some(member => member.id === id && canSelectMember(member))))
  memberPage.value = Math.min(memberPage.value, Math.max(1, Math.ceil(filteredMembers.value.length / pageSize)))
})
const copyText = useCopyText()
const { downloadJson, downloadBlob } = useDownload()

const { proxies, loading: proxyLoading, loadProxies, suffixes } = useProxyCatalog()
provide(maintenanceProxies, { byId: computed(() => new Map(proxies.value.map(p => [p.id, p]))), suffixes, loading: proxyLoading })
const registering = ref(false)
const registerId = ref('')
const profile = shallowRef<ReloginEntry | null>(null)
const unregister = ref(false)
const proxy = ref('')
const originalProxy = computed(() => profile.value?.credentialEgress?.source === 'credential' ? profile.value.credentialEgress.proxyId : null)
const legacyProxy = computed(() => profile.value?.team?.proxyId)
function proxyLabel(id: string) {
  const item = proxies.value.find(p => p.id === id)
  return item ? `${item.name} #${suffixes.value.get(id) || id}` : `不可用 #${id}`
}
const proxyOptions = computed(() => [
  { value: '', label: '跟随账号出口' },
  ...proxies.value.map(p => ({ value: p.id, label: p.enabled ? p.name : `${p.name}（已停用）`, disabled: !p.enabled, proxy: p, description: p.endpoint, suffix: suffixes.value.get(p.id) })),
  ...(proxy.value && !proxies.value.some(p => p.id === proxy.value) ? [{ value: proxy.value, label: '原代理不可用', disabled: true }] : []),
])
function editProfile(row?: ReloginEntry, remove = false) {
  registerId.value = row?.id || ''
  profile.value = row ?? null
  unregister.value = remove
  proxy.value = originalProxy.value || legacyProxy.value || ''
  registering.value = true
  void loadProxies()
}
function openMembers(row: ReloginEntry) {
  motherId.value = row.id
  workspaceId.value = scanWorkspace(row)
  autoWorkspace = false
  tab.value = 'members'
}
const motherSearch = ref('')
const motherSort = ref('')
const motherTargets = ref<Record<string, string>>({})
const checkedMothers = ref(new Set<string>())
const scanResults = ref<Record<string, string>>({})
const motherPage = ref(1)
const reportIndex = shallowRef(new Map<string, ReportSummary>())
const reportError = ref('')
const reportScope = computed(() => tab.value === 'mothers' ? JSON.stringify(mothers.value.map(row => [row.id, row.team?.summary?.checkedAt, row.team?.snapshotError])) : '')
watch([reportScope, reportRefresh], async ([scope], _, cleanup) => {
  if (!scope || !mothers.value.length)
    return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    const summaries = await teamDesk('report_index', {}, controller.signal)
    if (!controller.signal.aborted) {
      reportIndex.value = new Map(summaries.map(r => [`${r.entryId}/${r.workspaceId}`, r]))
      reportError.value = ''
    }
  }
  catch (error) {
    if (!controller.signal.aborted) {
      reportIndex.value = new Map()
      reportError.value = errorMessage(error)
    }
  }
})
function reportFor(row: ReloginEntry, workspace = scanWorkspace(row)): ReportSummary | undefined {
  if (!workspace)
    return
  const stored = reportIndex.value.get(`${row.id}/${workspace}`)
  const latest = row.team?.summary
  if (latest?.workspaceId !== workspace)
    return stored
  if (row.team?.snapshotError)
    return
  if (stored && Date.parse(stored.checkedAt) >= Date.parse(latest.checkedAt))
    return stored
  return { ...latest, entryId: row.id, seatsError: null }
}
function availableSeats(report?: ReportSummary) {
  const seats = report?.seats
  return !report?.seatsError && seats?.length && seats.every(s => s.available != null) ? seats.reduce((n, s) => n + (s.available ?? 0), 0) : -1
}
const capacity = computed(() => {
  const latest = new Map<string, ReportSummary | undefined>()
  for (const row of mothers.value) {
    for (const { value } of workspaceOptions(row)) {
      const report = reportFor(row, value)
      const previous = latest.get(value)
      if (!previous || (report && Date.parse(previous.checkedAt) < Date.parse(report.checkedAt)))
        latest.set(value, report)
    }
  }
  const counts = [...latest.values()].map(availableSeats)
  return { workspaces: counts.length, known: counts.reduce((sum, n) => sum + Math.max(n, 0), 0), unknown: counts.filter(n => n < 0).length }
})
function expiry(row: ReloginEntry) {
  const at = reportFor(row)?.expiresAt
  return at ? Date.parse(at) : Number.MAX_SAFE_INTEGER
}
const filteredMothers = computed(() => {
  const rows = mothers.value.filter(row => [row.email, reloginDisplayName(row), ...workspaceOptions(row).flatMap(w => [w.value, w.label])].join(' ').toLowerCase().includes(motherSearch.value.trim().toLowerCase()))
  if (motherSort.value === 'name')
    rows.sort((a, b) => reloginDisplayName(a).localeCompare(reloginDisplayName(b)))
  if (motherSort.value === 'expires')
    rows.sort((a, b) => expiry(a) - expiry(b))
  if (motherSort.value === 'seats')
    rows.sort((a, b) => availableSeats(reportFor(b)) - availableSeats(reportFor(a)))
  return rows
})
const visibleMothers = computed(() => filteredMothers.value.slice((motherPage.value - 1) * pageSize, motherPage.value * pageSize))
watch([motherSearch, motherSort], () => {
  motherPage.value = 1
  checkedMothers.value.clear()
})
watch(filteredMothers, (rows, previous) => {
  motherPage.value = Math.min(motherPage.value, Math.max(1, Math.ceil(rows.length / pageSize)))
  const original = new Map(previous.map(row => [row.id, scanWorkspace(row)]))
  checkedMothers.value = new Set(rows.filter(row => checkedMothers.value.has(row.id) && original.get(row.id) === scanWorkspace(row)).map(row => row.id))
  for (const row of rows) {
    if (motherTargets.value[row.id] && !workspaceOptions(row).some(w => w.value === motherTargets.value[row.id]))
      delete motherTargets.value[row.id]
  }
})
function scanWorkspace(row: ReloginEntry) {
  const choices = workspaceOptions(row)
  if (choices.length === 1)
    return choices[0]!.value
  const target = motherTargets.value[row.id]
  return choices.find(w => w.value === target)?.value ?? ''
}
function changeTarget(row: ReloginEntry, value: string) {
  if (value !== scanWorkspace(row)) {
    checkedMothers.value.delete(row.id)
    delete scanResults.value[row.id]
    motherTargets.value[row.id] = value
  }
}
async function scanSeats(action: 'scan_seats' | 'refresh') {
  if (busy.value || paused.value)
    return
  const targets = filteredMothers.value.filter(row => checkedMothers.value.has(row.id)).map(row => ({ row, workspace: scanWorkspace(row) }))
  if (!targets.length || targets.some(t => !t.workspace))
    return
  busy.value = true
  scanResults.value = {}
  try {
    for (const { row, workspace } of targets) {
      if (!alive)
        break
      try {
        if (maintenanceBusy(row) || needsFollowup(row.team?.batch))
          throw new Error('有未完成任务')
        await startTeamTask({ id: row.id, revision: row.revision, action, workspaceId: workspace, seatType: 'default', targets: [] })
        delete scanResults.value[row.id]
        checkedMothers.value.delete(row.id)
      }
      catch (error) {
        scanResults.value[row.id] = `未入队 · ${errorMessage(error)}`
      }
    }
    if (alive)
      await reload()
  }
  finally {
    busy.value = false
  }
}
function seats(row: ReloginEntry) {
  const summary = row.team?.summary
  if (!summary)
    return '尚未刷新成员'
  const available = summary.seats.map(s => `${seatLabel(s.seatType)} 可用 ${s.available ?? '未知'}`)
  return [summary.memberCount == null ? '成员暂不可用' : `${summary.memberCount} 名成员`, ...available].join(' · ')
}
const registerOptions = computed(() => entries.value.filter(e => !e.team?.mother).map(accountOption))
async function register() {
  const row = profile.value ?? entries.value.find(e => e.id === registerId.value && !e.team?.mother)
  if (!row || busy.value)
    return
  busy.value = true
  try {
    await registerTeamMother(row.id, row.revision, !unregister.value, profile.value && !unregister.value ? proxy.value : undefined)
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
    let queued = 0
    let reason = ''
    for (let i = 0; i < rows.length; i += 500) {
      if (!alive)
        break
      const revisions = Object.fromEntries(rows.slice(i, i + 500).map(e => [e.id, e.revision]))
      try {
        const results = await maintainReloginBatch({ action: 'workspaces', revisions })
        queued += results.filter(r => r.success).length
        reason ||= results.find(r => !r.success)?.message ?? ''
      }
      catch (error) {
        reason ||= errorMessage(error)
      }
    }
    if (!alive)
      return
    if (queued !== rows.length)
      toast.warning(`已入队 ${queued}/${rows.length}，其余未确认：${reason || '请刷新任务状态'}`)
    else toast.success('已排队刷新工作区')
    await reload()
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
    const action = tab.value === 'seats' ? 'scan_seats' : 'refresh'
    await startTeamTask({ id: mother.value.id, revision: mother.value.revision, action, workspaceId: workspaceId.value, seatType: 'default', targets: [] })
    toast.success(`已排队${actionLabels[action]}`)
    await reload()
  }
  catch (error) {
    toast.error(errorMessage(error))
  }
  finally {
    busy.value = false
  }
}

function openMaintenance(row: ReloginEntry) {
  accountList.value?.openMaintenance(row)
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
    const personal = (row?.maintenance?.workspaces ?? []).filter(w => ['free', 'go', 'plus', 'pro'].includes(w.planType ?? ''))
    const options = personal.filter(w => w.available && w.id !== pending.value?.workspaceId).map(w => ({ value: w.id, label: workspaceName(w.name, w.id, w.planType), description: shortWorkspace(w.id) === w.id ? undefined : w.id }))
    return { email: pendingEmails.value[i], options, ambiguous: personal.length > 1 }
  })
})
const intervalSeconds = ref('10')
const retryCount = ref('2')
const retrySeconds = ref('3')
const phaseDelays = ref({ afterInvite: '', afterAccept: '', afterMerge: '' })
const stopOnFailure = ref(false)
const personalBatch = computed(() => pending.value?.action === 'merge_personal' && pending.value.targets.length > 1)
const timing = computed(() => {
  const values = [intervalSeconds.value, retryCount.value, retrySeconds.value]
  if (!values.every((v, i) => /^\d+$/.test(v) && Number(v) <= (i === 1 ? 10 : 120)))
    return null
  const delays = Object.entries(phaseDelays.value).filter(([, v]) => v !== '')
  if (!delays.every(([, v]) => /^\d+$/.test(v) && Number(v) <= 120))
    return null
  return { intervalSeconds: Number(intervalSeconds.value), retryCount: Number(retryCount.value), retrySeconds: Number(retrySeconds.value), ...Object.fromEntries(delays.map(([k, v]) => [k, Number(v)])), ...(stopOnFailure.value ? { stopOnFailure: true } : {}) }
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
  return cmd.targets.some(t => (t.entryId && (rows.get(t.entryId)?.revision !== t.revision || (!t.memberId && rows.get(t.entryId)?.team?.mother)))
    || (t.memberId && !snapshot.value?.members.some(m => m.id === t.memberId && m.email === t.email && canSelectMember(m))))
})
const conflictingSource = computed(() => (automatic.value || pending.value?.action === 'merge_personal') && sourceRows.value.some(r => r.ambiguous))
const sourceValid = computed(() => !merging.value || (!conflictingSource.value && sourceRows.value.every((r, i) => r.options.some(w => w.value === sources.value[i])) && (!(automatic.value || personalBatch.value) || consent.value)))
function ask(action: TeamAction, members = false, ids = members ? selectedMembers.value : selected.value) {
  if (!mother.value || blocked.value || (!members && ids === selected.value && teamDisabled.value))
    return
  let targets: TeamTarget[]
  if (members) {
    targets = spaceDirectory.value.filter(m => ids.has(m.id)).map((m) => {
      const entry = entries.value.find(e => e.email.toLowerCase() === m.email.toLowerCase())
      return { email: m.email, memberId: m.id, ...(entry ? { entryId: entry.id, revision: entry.revision } : {}) }
    })
    if (targets.length !== ids.size)
      return
  }
  else {
    targets = entries.value.filter(e => !e.team?.mother && ids.has(e.id)).map((e) => {
      const match = ['kick', 'leave'].includes(action) ? snapshot.value?.members.find(m => m.active && canSelectMember(m) && m.email.toLowerCase() === e.email.toLowerCase()) : null
      return { entryId: e.id, revision: e.revision, ...(match ? { memberId: match.id, email: match.email } : {}) }
    })
    if (action === 'kick' && targets.some(t => !t.memberId))
      return
    if (targets.length !== ids.size)
      return
  }
  if (!targets.length || targets.length > 500) {
    toast.warning('请选择 1–500 个账号')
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
  form.value = { ...emptyAccountCreateForm(), provider: 'openai', proxyMode: 'preserve' }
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
      else if (personalBatch.value) {
        command.confirm = 'confirm_personal_batch'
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
    openHistory(command.id)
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
const archive = shallowRef<TeamBatch[] | null>(null)
const archiveSearch = ref('')
const appliedSearch = ref('')
function openHistory(id: string) {
  appliedSearch.value = ''
  archiveSearch.value = ''
  motherId.value = id
  tab.value = 'history'
}
const moreArchive = ref(false)
const loadingArchive = ref(false)
const archiveError = ref('')
let archiveController: AbortController | undefined
const exporting = shallowRef<AbortController>()
const exported = ref(0)
const matchingCurrent = computed(() => {
  const batch = current.value
  const term = appliedSearch.value.toLowerCase()
  return batch && (!term || batch.workspaceId.toLowerCase().includes(term) || batch.items.some(item => item.email.toLowerCase().includes(term))) ? batch : null
})
watch(archiveSearch, () => exporting.value?.abort())
async function exportAll() {
  const id = motherId.value
  const search = appliedSearch.value
  if (!id || exporting.value || !detailCurrent.value)
    return
  const controller = new AbortController()
  exporting.value = controller
  exported.value = 0
  try {
    const parts: BlobPart[] = ['[']
    const add = (batch: TeamBatch) => {
      if (exported.value)
        parts.push(',')
      parts.push(new Blob([JSON.stringify(batch)]))
      exported.value++
    }
    const latest = current.value
    if (matchingCurrent.value)
      add(matchingCurrent.value)
    let before: string | undefined
    while (!controller.signal.aborted) {
      const result = await teamDesk('archive', { id, search, before }, controller.signal)
      if (controller.signal.aborted)
        return
      for (const batch of result.items) {
        if (batch.id !== latest?.id)
          add(batch)
      }
      if (!result.more)
        break
      const next = result.items.at(-1)?.id
      if (!next || (before && next >= before))
        throw new Error('历史记录分页异常，请重新查询')
      before = next
    }
    if (!exported.value)
      return toast.warning('没有匹配的任务')
    parts.push(']\n')
    await downloadBlob(new Blob(parts, { type: 'application/json;charset=utf-8' }), 'team-maintenance-all.json')
  }
  catch (e) {
    if (!controller.signal.aborted)
      toast.error(errorMessage(e))
  }
  finally {
    exporting.value = undefined
  }
}
async function loadArchive(append = false) {
  archiveController?.abort()
  loadingArchive.value = false
  if (!motherId.value || tab.value !== 'history')
    return
  const controller = new AbortController()
  archiveController = controller
  const previous = append ? archive.value ?? [] : []
  loadingArchive.value = true
  archiveError.value = ''
  try {
    const result = await teamDesk('archive', { id: motherId.value, search: appliedSearch.value, before: previous.at(-1)?.id }, controller.signal)
    if (!controller.signal.aborted) {
      archive.value = [...previous, ...result.items]
      moreArchive.value = result.more
    }
  }
  catch (e) {
    if (!controller.signal.aborted)
      archiveError.value = errorMessage(e)
  }
  finally {
    if (!controller.signal.aborted)
      loadingArchive.value = false
  }
}
watch([tab, motherId, () => current.value?.id, appliedSearch], () => {
  exporting.value?.abort()
  archive.value = null
  moreArchive.value = false
  archiveError.value = ''
  void loadArchive()
})
onBeforeUnmount(() => {
  archiveController?.abort()
  exporting.value?.abort()
})
const batches = computed(() => {
  const records = archive.value ?? (appliedSearch.value ? [] : detail.value?.history ?? [])
  const history = records.filter(r => r.id !== current.value?.id)
  return matchingCurrent.value ? [matchingCurrent.value, ...history] : history
})
const autoTask = computed(() => ['auto_merge', 'auto_merge_remove'].includes(current.value?.action ?? ''))
const unfinished = computed(() => awaitingRemoval.value || (autoTask.value && current.value?.status === 'uncertain') || (taskNeedsFollowup.value && current.value?.status === 'failed') || current.value?.status === 'waiting' || current.value?.items.some(item => ['queued', 'running'].includes(item.status) || (item.step === 'apply_quality' && ['failed', 'uncertain'].includes(item.status))))
const resumable = computed(() => current.value && (autoTask.value || current.value.action === 'workspace_merge' || current.value.action === 'merge_personal' || current.value.timing?.stopOnFailure ? ['failed', 'uncertain', 'waiting'].includes(current.value.status) : current.value.items.some(item => ['failed', 'uncertain', 'cancelled'].includes(item.status))))
</script>

<template>
  <div class="team-maintenance flex min-w-0 flex-col gap-3" :class="{ 'md:max-h-(--page-height) md:overflow-auto': tab === 'accounts' }">
    <BasePageHeader title="账号维护" class="maintenance-heading">
      <template v-if="!['mail', 'numbers'].includes(tab)" #actions>
        <BaseIconButton label="刷新页面" :disabled="busy || accountBusy" :loading="loading" @click="refreshPage">
          <RefreshCw class="size-4" />
        </BaseIconButton>
        <BaseIconButton label="维护设置" :disabled="busy || accountBusy" @click="accountList?.openRetrySettings()">
          <Settings2 class="size-4" />
        </BaseIconButton>
        <BaseIconButton label="登记已有母号" class="md:hidden" :disabled="busy || accountBusy" @click="editProfile()">
          <UserPlus class="size-4" />
        </BaseIconButton>
        <BaseButton class="max-md:hidden" variant="secondary" :disabled="busy || accountBusy" @click="editProfile()">
          <template #icon>
            <UserPlus class="size-4" />
          </template>登记已有母号
        </BaseButton>
        <BaseButton v-if="enrollmentPreview" :disabled="busy || accountBusy" @click="accountList?.addSampleDrafts()">
          添加示例资料
        </BaseButton>
        <BaseButton variant="primary" aria-label="导入账号资料" :disabled="busy || accountBusy" @click="accountList?.openImport()">
          <template #icon>
            <Upload class="size-4" />
          </template><span>导入<span class="hidden md:inline">账号资料</span></span>
        </BaseButton>
      </template>
    </BasePageHeader>
    <p v-if="failure || detailFailure" role="alert" class="text-cp-error">
      {{ failure || detailFailure }}（保留上次读取结果）
    </p>
    <p v-if="paused && !['accounts', 'mail', 'numbers'].includes(tab)" class="text-cp-warning">
      维护队列已暂停。
    </p>
    <BaseSegmented v-model="tab" :options="tabs" label="账号维护页面" size="sm" class="team-tabs shrink-0 self-start" />
    <section v-if="!['mothers', 'mail', 'numbers'].includes(tab) && (tab !== 'accounts' || mothers.length)" class="grid min-w-0 shrink-0 gap-3 border-b border-cp-border-secondary pb-3">
      <div class="grid min-w-0 gap-3 md:grid-cols-2" :class="{ 'grid-cols-2': tab === 'accounts' }">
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
      <div v-if="mother && ['members', 'seats', 'spaces'].includes(tab)" class="flex flex-wrap items-center gap-2 text-cp-sm">
        <ReloginSessionStatus class="team-session" :row="mother" />
        <div class="mr-auto flex min-w-0 items-center gap-2 text-cp-text-secondary">
          <span class="shrink-0">维护出口</span>
          <ReloginEgress :row="mother" maintenance-only />
        </div>
        <BaseButton size="sm" variant="secondary" :disabled="busy" @click="openMaintenance(mother)">
          登录与维护
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="taskBusy || paused" @click="refreshWorkspaces()">
          刷新工作区
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="blocked" @click="refreshMembers">
          {{ tab === 'seats' ? '扫描临停席位' : '刷新成员与席位' }}
        </BaseButton>
      </div>
      <p v-if="detail?.snapshotError && ['members', 'seats', 'spaces'].includes(tab)" class="text-cp-sm text-cp-warning">
        {{ detail.snapshotError }}
      </p>
      <BaseButton v-if="current && taskNeedsFollowup && tab !== 'history' && (tab !== 'spaces' || current.workspaceId !== workspaceId)" variant="link" size="sm" @click="openHistory(motherId)">
        {{ actionLabels[current.action] }} · {{ statusLabels[current.status] }}，查看任务
      </BaseButton>
      <div v-if="workspaceId && tab === 'members'" class="flex flex-wrap items-center gap-2 text-cp-xs text-cp-text-secondary">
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
    <section v-if="tab !== 'accounts' && emailChallenges.length" class="grid gap-3 border-b border-cp-border-secondary pb-3" aria-label="待完成邮箱验证">
      <div v-for="entry in emailChallenges" :key="entry.id" class="min-w-0">
        <AccountName :row="entry" />
        <ReloginEmailVerification :row="entry" :now="emailNow.getTime()" @changed="reload(true)" />
      </div>
    </section>
    <TeamInbox v-if="tab === 'mail' || syncingMail" v-show="tab === 'mail'" v-model:syncing="syncingMail" />
    <NumberDesk v-if="tab === 'numbers'" :entries="entries" @refresh-entries="reload()" />
    <SpaceDesk v-if="tab === 'spaces'" :key="`${motherId}/${workspaceId}`" :entries="entries" :members="memberEmails" :directory="spaceDirectory" :mother-id="motherId" :workspace="workspaceId" :batch="current" :blocked="blocked" @start="(action, ids, fromDirectory) => ask(action, fromDirectory, ids)" @history="openHistory">
      <template #controls>
        <BaseButton v-if="awaitingRemoval" size="sm" variant="destructive" :disabled="taskBusy || paused || !detailCurrent" @click="askRemoval">
          确认移出成员
        </BaseButton>
        <BaseButton v-else-if="resumable" size="sm" variant="secondary" :disabled="taskBusy || paused || !detailCurrent" @click="control(true)">
          {{ current?.status === 'waiting' ? '核实入队与迁移' : '核实并继续未完成项' }}
        </BaseButton>
        <BaseButton v-if="unfinished" size="sm" variant="secondary" :disabled="busy || !detailCurrent" @click="control(false)">
          {{ awaitingRemoval ? '保留成员并结束' : '停止后续步骤' }}
        </BaseButton>
      </template>
    </SpaceDesk>
    <SeatDesk v-if="tab === 'seats'" :key="`${motherId}/${workspaceId}`" :mother="mother" :workspace="workspaceId" :snapshot="snapshot" :blocked="blocked || !!detail?.snapshotError" :tasks="detail?.recovery?.tasks" @refresh="reload()" />
    <section v-if="tab === 'mothers'" class="space-y-4">
      <div class="flex flex-wrap items-center gap-2">
        <strong>母号 {{ filteredMothers.length }} / {{ mothers.length }}</strong>
        <span class="mr-auto text-cp-sm">全部工作区 {{ capacity.workspaces }} · 已知可用 {{ capacity.known }}<template v-if="capacity.unknown"> · {{ capacity.unknown }} 个容量未知</template></span>
        <BaseButton :disabled="busy || accountBusy" @click="accountList?.openImport(true)">
          导入母号
        </BaseButton>
        <BaseButton variant="secondary" :disabled="busy || !mothers.length || paused" @click="refreshWorkspaces(true)">
          批量刷新母号工作区
        </BaseButton>
      </div>
      <p v-if="reportError" role="alert" class="text-cp-error">
        {{ reportError }}
      </p>
      <div class="flex flex-wrap items-center gap-2">
        <BaseInput v-model="motherSearch" class="min-w-40 flex-1" placeholder="搜索母号、邮箱或工作区" aria-label="搜索母号" clearable />
        <BaseSelect v-model="motherSort" class="w-40" aria-label="母号排序" :options="[{ value: '', label: '默认排序' }, { value: 'name', label: '按名称' }, { value: 'expires', label: '到期时间最早' }, { value: 'seats', label: '可用席位最多' }]" />
        <BaseCheckbox label="本页母号" show-label :model-value="!!visibleMothers.length && visibleMothers.every(row => checkedMothers.has(row.id))" :disabled="busy || !visibleMothers.length" @update:model-value="v => checkedMothers = toggleSelection(checkedMothers, visibleMothers.map(row => row.id), v)" />
        <BaseButton variant="secondary" :disabled="busy || paused || !checkedMothers.size || filteredMothers.some(row => checkedMothers.has(row.id) && !scanWorkspace(row))" @click="scanSeats('refresh')">
          刷新套餐与成员
        </BaseButton>
        <BaseButton variant="secondary" :disabled="busy || paused || !checkedMothers.size || filteredMothers.some(row => checkedMothers.has(row.id) && !scanWorkspace(row))" @click="scanSeats('scan_seats')">
          扫描所选席位（{{ checkedMothers.size }}）
        </BaseButton>
      </div>
      <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary bg-cp-bg-container">
        <article v-for="row in visibleMothers" :key="row.id" :data-team-mother="row.id" class="grid min-w-0 items-center gap-3 p-4 text-cp-sm xl:grid-cols-[minmax(0,1fr)_minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.2fr)]">
          <div class="min-w-0 break-all">
            <div class="flex min-w-0 items-center gap-2">
              <BaseCheckbox :label="`选择母号 ${row.email}`" :model-value="checkedMothers.has(row.id)" :disabled="busy" @update:model-value="v => checkedMothers = toggleSelection(checkedMothers, [row.id], v)" />
              <AccountName :row="row" />
            </div>
            <div v-if="reloginDisplayName(row) !== row.email" class="text-cp-xs text-cp-text-secondary">
              {{ row.email }}
            </div>
            <ReloginSessionStatus :row="row" />
          </div>
          <div class="min-w-0 break-all">
            <BaseSelect v-if="workspaceOptions(row).length > 1" :model-value="motherTargets[row.id] ?? ''" :options="workspaceOptions(row)" :aria-label="`${row.email} 操作工作区`" placeholder="选择操作工作区" :disabled="busy" @update:model-value="value => changeTarget(row, String(value))" />
            <div v-for="workspace in workspaceOptions(row)" :key="workspace.value">
              {{ workspace.label }}
              <div v-if="workspace.value === row.team?.summary?.workspaceId" class="text-cp-xs" :class="row.team.snapshotError ? 'text-cp-warning' : 'text-cp-text-secondary'">
                {{ seats(row) }} · {{ row.team.snapshotError ? '待刷新' : formatDateTime(row.team.summary.checkedAt) }}
                <div>到期 {{ row.team.summary.expiresAt ? formatDateTime(row.team.summary.expiresAt) : '未知' }}</div>
              </div>
              <div v-else-if="workspace.value === scanWorkspace(row) && reportFor(row)" class="text-cp-xs text-cp-text-secondary">
                可用 {{ availableSeats(reportFor(row)) < 0 ? '未知' : availableSeats(reportFor(row)) }} · 到期 {{ reportFor(row)?.expiresAt ? formatDateTime(reportFor(row)!.expiresAt!) : '未知' }}
              </div>
            </div>
            <MotherReports v-if="workspaceOptions(row).length > 1" :id="row.id" :workspaces="workspaceOptions(row)" :checked-at="row.team?.summary?.checkedAt" />
            <p v-if="scanResults[row.id]" class="text-cp-xs text-cp-text-secondary">
              {{ scanResults[row.id] }}
            </p>
            <span v-if="!workspaceOptions(row).length" class="text-cp-text-secondary">暂无可用团队工作区</span>
          </div>
          <div class="min-w-0 break-all">
            <div class="flex min-w-0 items-center gap-2">
              <span class="shrink-0">维护出口</span>
              <ReloginEgress :row="row" maintenance-only />
            </div>
            <BaseButton v-if="row.team?.batch" size="sm" variant="link" @click="openHistory(row.id)">
              {{ actionLabels[row.team.batch.action] }} · {{ statusLabels[row.team.batch.status] }}
            </BaseButton>
          </div>
          <div class="grid grid-cols-2 gap-2 sm:flex sm:flex-wrap xl:grid">
            <BaseButton size="sm" :disabled="busy" @click="openMembers(row)">
              查看工作区
            </BaseButton>
            <BaseButton size="sm" variant="secondary" :disabled="busy || !scanWorkspace(row)" @click="openMembers(row); tab = 'seats'">
              席位恢复
            </BaseButton>
            <BaseButton size="sm" variant="secondary" :disabled="busy" @click="openMaintenance(row)">
              登录与维护
            </BaseButton>
            <BaseButton size="sm" variant="secondary" :disabled="busy || maintenanceBusy(row)" @click="editProfile(row)">
              设置维护出口
            </BaseButton>
            <BaseButton size="sm" variant="link" :disabled="busy || maintenanceBusy(row) || needsFollowup(row.team?.batch)" @click="editProfile(row, true)">
              取消登记
            </BaseButton>
          </div>
        </article>
        <p v-if="!mothers.length" class="p-4 text-cp-text-secondary">
          先导入或登记母号，再刷新它的工作区。
        </p>
        <p v-else-if="!visibleMothers.length" class="p-4 text-cp-text-secondary">
          未找到匹配母号
        </p>
      </div>
      <BaseTablePagination v-if="filteredMothers.length > pageSize" :pagination="{ currentPage: motherPage, pageSize, pageSizes: [25], total: filteredMothers.length }" :loading="busy" @page-change="motherPage = $event" />
    </section>
    <section v-else-if="tab === 'members'" class="space-y-4">
      <div v-if="snapshot" class="space-y-4">
        <h3 class="break-words font-semibold">
          {{ workspaceName(snapshot.name, snapshot.workspaceId, snapshot.planType) }}
        </h3>
        <div class="text-cp-sm text-cp-text-secondary">
          订阅到期 {{ snapshot.expiresAt ? formatDateTime(snapshot.expiresAt) : '未知' }}
        </div>
        <div class="grid gap-3 sm:grid-cols-2">
          <div v-for="seat in snapshot.seats" :key="seat.seatType" class="rounded-cp-lg border border-cp-border-secondary p-3 text-cp-sm">
            <strong>{{ seatLabel(seat.seatType) }}</strong>
            <div>已购买 {{ seat.paid ?? '未知' }} · 已分配 {{ seat.used ?? '未知' }} · 可用 {{ seat.available ?? '未知' }} · 临停 {{ seat.held ?? '未知' }}</div>
          </div>
        </div>
        <p v-if="snapshot.seatsError" class="text-cp-warning">
          {{ snapshot.seatsError }}
        </p>
        <div class="flex flex-wrap items-center gap-2">
          <BaseInput v-model="memberSearch" class="min-w-40 flex-1" aria-label="搜索成员" placeholder="搜索成员、邮箱或席位" clearable />
          <BaseSelect v-model="memberStatus" class="w-36" aria-label="成员状态" :options="[{ value: '', label: '全部成员' }, { value: 'active', label: '活跃' }, { value: 'inactive', label: '已停用' }, { value: 'held', label: '临停席位' }]" />
          <BaseCheckbox label="本页成员" show-label :model-value="selectableMembers.length > 0 && selectableMembers.every(member => selectedMembers.has(member.id))" :disabled="!selectableMembers.length" @update:model-value="value => selectedMembers = toggleSelection(selectedMembers, selectableMembers.map(member => member.id), value)" />
          <strong>{{ snapshot.membersUnavailable ? '成员列表暂不可用' : `成员 ${filteredMembers.length}` }}</strong><BaseButton size="sm" variant="destructive" :disabled="snapshot.membersUnavailable || !selectedMembers.size || blocked || !!detail?.snapshotError" @click="ask('kick', true)">
            移出选中成员（{{ selectedMembers.size }}）
          </BaseButton>
        </div>
        <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary">
          <div v-for="member in visibleMembers" :key="member.id" class="flex min-w-0 items-start gap-3 p-3">
            <BaseCheckbox :model-value="selectedMembers.has(member.id)" :disabled="!canSelectMember(member)" :aria-label="`选择成员 ${member.email}`" @update:model-value="value => selectedMembers = toggleSelection(selectedMembers, [member.id], value)" />
            <div class="min-w-0 flex-1 [overflow-wrap:anywhere]">
              <div>{{ member.name || member.email }}</div><div class="break-all text-cp-xs text-cp-text-secondary">
                <span v-if="member.name && member.name !== member.email">{{ member.email }} · </span>{{ roleLabel(member.role) }} · {{ seatLabel(member.seatType) }}<span v-if="member.reclaimableSeatType"> · 临停席位 {{ seatLabel(member.reclaimableSeatType) }}</span>
                · {{ member.active ? '活跃' : '已停用' }} · 加入 {{ member.joinedAt ? formatDateTime(member.joinedAt) : '未知' }}
              </div>
            </div>
          </div>
        </div>
        <BaseTablePagination v-if="!snapshot.membersUnavailable" :pagination="{ currentPage: memberPage, pageSize, pageSizes: [25], total: filteredMembers.length }" :loading="false" @page-change="memberPage = $event" />
        <p v-if="snapshot.invitationsUnavailable" class="text-cp-warning">
          邀请与入队申请暂不可用
        </p>
        <details v-else class="rounded-cp-lg border border-cp-border-secondary p-3">
          <summary>邀请与入队申请（{{ snapshot.invitations.length }}）</summary><div v-for="invite in snapshot.invitations" :key="invite.id" class="break-all py-2 text-cp-sm">
            {{ invite.email }} · {{ !invite.status || invite.status === 'pending' ? '待处理' : invite.status }} · {{ seatLabel(invite.seatType) }}
          </div>
        </details>
      </div>
      <p v-else class="text-cp-text-secondary">
        点击“刷新成员与席位”加载。
      </p>
      <MemberHistory v-if="motherId && workspaceId" :id="motherId" :key="`${motherId}/${workspaceId}`" :workspace="workspaceId" :checked-at="snapshot?.checkedAt" />
    </section>
    <AccountList
      v-show="tab === 'accounts'" ref="accountList" v-model:selected="selected" v-model:busy="accountBusy"
      :list="list" :active="tab === 'accounts'" :loading="loading" :stale="!!failure" :refresh="reload" :member-emails="memberEmails" :members-refreshing="membersRefreshing"
      :proxy-options="proxyOptions" :proxy-loading="proxyLoading"
      :quality="quality" :quality-loading="qualityLoading" :quality-error="qualityError"
      @refresh-proxies="loadProxies" @visible="visible = $event" @activate="tab = 'accounts'"
    >
      <template #team-actions>
        <BasePopover v-if="mothers.length" trigger="click" placement="bottom-start">
          <template #trigger>
            <BaseButton variant="secondary" :disabled="teamDisabled" :title="selectedMother ? '团队操作不可选中母号' : undefined">
              团队操作 <ChevronDown class="size-4" />
            </BaseButton>
          </template>
          <template #default="{ close }">
            <div class="min-w-40 p-1">
              <BaseMenuItem :disabled="teamDisabled" @click="close(); ask('invite')">
                邀请并入队
              </BaseMenuItem>
              <BaseMenuItem :disabled="teamDisabled" @click="close(); ask('request_join')">
                申请并批准
              </BaseMenuItem>
              <BaseMenuItem :disabled="teamDisabled" @click="close(); ask('merge_personal')">
                个人空间合并
              </BaseMenuItem>
              <BaseMenuItem :disabled="teamDisabled" @click="close(); ask('workspace_merge')">
                空间合并任务
              </BaseMenuItem>
              <BaseMenuItem tone="destructive" :disabled="teamDisabled" @click="close(); ask('leave')">
                批量退出
              </BaseMenuItem>
            </div>
          </template>
        </BasePopover>
      </template>
    </AccountList>
    <section v-if="tab === 'history'" class="space-y-4">
      <form class="flex min-w-0 items-center gap-2" @submit.prevent="appliedSearch === archiveSearch.trim() ? loadArchive() : appliedSearch = archiveSearch.trim()">
        <BaseInput v-model="archiveSearch" aria-label="搜索历史任务" placeholder="历史任务邮箱或工作区 ID" class="min-w-0 flex-1" clearable @update:model-value="v => { if (!v) appliedSearch = '' }" />
        <BaseButton :loading="loadingArchive" @click="appliedSearch === archiveSearch.trim() ? loadArchive() : appliedSearch = archiveSearch.trim()">
          查询历史
        </BaseButton>
      </form>
      <p v-if="archiveError" role="alert" class="text-cp-error">
        {{ archiveError }}
      </p>
      <div class="flex flex-wrap gap-2">
        <BaseButton variant="secondary" title="导出已加载的匹配记录" :disabled="!batches.length || !detailCurrent || loadingArchive || archiveSearch.trim() !== appliedSearch" @click="downloadJson(batches, 'team-maintenance-history.json')">
          导出结果
        </BaseButton>
        <BaseButton v-if="exporting" variant="secondary" @click="exporting.abort()">
          取消导出（{{ exported }} 批）
        </BaseButton>
        <BaseButton v-else variant="secondary" :disabled="!detailCurrent || archiveSearch.trim() !== appliedSearch" @click="exportAll">
          {{ appliedSearch ? '导出全部匹配记录' : '导出全部记录' }}
        </BaseButton>
        <template v-if="matchingCurrent">
          <BaseButton v-if="awaitingRemoval" variant="destructive" :disabled="taskBusy || paused || !detailCurrent" @click="askRemoval">
            确认移出成员
          </BaseButton>
          <BaseButton v-else variant="secondary" :disabled="!resumable || taskBusy || paused || !detailCurrent" @click="control(true)">
            {{ current?.action === 'workspace_merge' && current.status === 'waiting' ? '核实入队与迁移' : '核实并继续未完成项' }}
          </BaseButton>
          <BaseButton variant="secondary" :disabled="!unfinished || busy || !detailCurrent" @click="control(false)">
            {{ awaitingRemoval ? '保留成员并结束' : '停止后续步骤' }}
          </BaseButton>
        </template>
      </div>
      <article v-for="batch in batches" :key="batch.id" class="rounded-cp-lg border border-cp-border-secondary p-4">
        <div class="flex flex-wrap justify-between gap-2">
          <strong>{{ actionLabels[batch.action] }} · {{ statusLabels[batch.status] }}</strong><span class="text-cp-xs text-cp-text-secondary">{{ batch.id === current?.id ? '当前批次 · ' : '' }}{{ formatDateTime(batch.createdAt) }}</span>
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
            <details v-if="item.events?.length" class="mt-1 text-cp-xs">
              <summary class="cursor-pointer text-cp-text-secondary">
                阶段记录（{{ item.events.length }}）
              </summary>
              <div v-for="(event, n) in item.events" :key="n" class="mt-1 flex flex-wrap gap-x-3 [overflow-wrap:anywhere]">
                <time class="tabular-nums text-cp-text-secondary">{{ formatDateTime(event.at) }}</time>
                <span>{{ statusLabels[event.status] }} · {{ event.message }}</span>
                <span class="tabular-nums">{{ (event.elapsedMs / 1000).toFixed(2) }} 秒</span>
              </div>
            </details>
          </div>
        </div>
      </article>
      <BaseButton v-if="moreArchive" :loading="loadingArchive" variant="secondary" @click="loadArchive(true)">
        加载更早任务
      </BaseButton>
      <p v-if="!batches.length && !loadingArchive && !archiveError" class="text-cp-text-secondary">
        {{ appliedSearch ? '没有匹配的历史任务' : '当前母号还没有任务记录。' }}
      </p>
    </section>

    <BaseModal v-model="registering" :title="unregister ? '取消母号登记' : profile ? '设置维护出口' : '登记已有母号'" :dismissible="!busy">
      <div class="space-y-3">
        <p v-if="profile" class="break-all">
          {{ profile.email }}
        </p>
        <BaseSelect v-else v-model="registerId" :options="registerOptions" aria-label="选择已有账号资料" :disabled="busy" />
        <p v-if="unregister">
          仅取消母号登记，保留维护出口、账号资料和历史记录。
        </p>
        <template v-else-if="profile">
          <p v-if="legacyProxy" class="break-all text-cp-sm text-cp-warning">
            旧母号代理为 {{ proxyLabel(legacyProxy) }}，原维护出口为 {{ originalProxy ? proxyLabel(originalProxy) : '跟随账号出口' }}。请确认统一后的维护出口。
          </p>
          <div class="text-cp-sm">
            凭据维护出口
          </div>
          <MaintenanceProxySelect v-model="proxy" :options="proxyOptions" aria-label="凭据维护出口" :disabled="busy || proxyLoading" />
          <p class="text-cp-sm text-cp-text-secondary">
            此账号的所有工作区共用该维护出口，子号保留自己的设置。
          </p>
        </template>
      </div>
      <template #footer>
        <BaseButton :loading="busy" :disabled="!registerId || (!!profile && !unregister && (proxyLoading || (!!proxy && !proxies.some(p => p.id === proxy && p.enabled))))" @click="register">
          {{ unregister ? '确认取消登记' : profile ? '保存维护出口' : '登记母号' }}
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
          </p><AccountSetupFields v-if="enroll" ref="fields" v-model="form" hide-provider preserve-egress :groups="groups" :groups-loading="groupsLoading" :disabled="busy" :proxy-error="accountProxyError(form)" />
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
          <BaseCheckbox v-else-if="personalBatch" v-model="consent" label="已逐项核实来源，确认批量合并，迁移无法撤回" show-label :disabled="busy" />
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
            <div v-for="(label, key) in { afterInvite: '邀请或申请后', afterAccept: '接受或批准后', afterMerge: '迁移后' }" :key="key">
              <span>{{ label }}（秒）</span><BaseInput v-model="phaseDelays[key]" :aria-label="label" type="number" min="0" max="120" :placeholder="intervalSeconds" :disabled="busy" />
            </div>
          </div>
          <BaseCheckbox v-model="stopOnFailure" label="遇到失败或结果待核实时停止后续账号" class="mt-3" show-label :disabled="busy" />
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
  </div>
</template>

<style scoped>
.maintenance-heading {
  padding-bottom: 0;
}
@media (max-width: 767px) {
  .maintenance-heading {
    gap: 6px;
  }
  .maintenance-heading :deep(> div:first-child) {
    flex-basis: auto;
  }
  .maintenance-heading :deep(h1) {
    font-size: 20px;
  }
  .maintenance-heading :deep(> div:last-child) {
    gap: 2px;
    margin-top: 0;
  }
  .maintenance-heading :deep(button) {
    min-width: 40px;
    min-height: 44px;
  }
}
.team-session {
  display: flex;
  flex-wrap: wrap;
  column-gap: 0.875rem;
}
.team-session :deep(span.w-8) {
  width: auto;
}
@media (max-width: 1023px) {
  .team-tabs {
    width: 100%;
    height: auto;
    grid-template-columns: repeat(4, minmax(0, 1fr)) !important;
  }

  .team-tabs > :deep(span) {
    display: none;
  }
  .team-tabs :deep(button) {
    min-height: 36px;
    padding-inline: 2px;
  }
  .team-tabs :deep(button[aria-checked='true']) {
    background: var(--cp-color-primary-container);
  }
}
@media (max-width: 359px) {
  .team-tabs :deep(button) {
    font-size: 11px;
    padding-inline: 0;
    white-space: normal;
    line-height: 1.15;
  }
}
</style>
