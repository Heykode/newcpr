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
const mother = computed(() => entries.value.find(e => e.id === motherId.value))
function accountOption(entry: ReloginEntry) {
  const label = reloginDisplayName(entry)
  return { value: entry.id, label, description: label === entry.email ? undefined : entry.email }
}
const motherOptions = computed(() => mothers.value.map(accountOption))
const workspaces = computed(() => workspaceOptions(mother.value))
const detail = shallowRef<TeamView | null>(null)
const loading = ref(false)
const busy = ref(false)
const failure = ref('')
const detailFailure = ref('')
const paused = ref(false)
const tab = ref('children')
const tabs = [{ value: 'mothers', label: '母号与工作区' }, { value: 'children', label: '子号管理' }, { value: 'history', label: '任务记录' }]
const snapshot = computed(() => detail.value?.snapshot?.workspaceId === workspaceId.value ? detail.value.snapshot : null)
const taskBusy = computed(() => busy.value || (!!mother.value && maintenanceBusy(mother.value)))
let listController: AbortController | undefined
let detailController: AbortController | undefined
const selectedMembers = ref(new Set<string>())
const memberPage = ref(1)
let qualityController: AbortController | undefined
let alive = true
async function loadDetail() {
  detailController?.abort()
  const controller = new AbortController()
  detailController = controller
  const id = motherId.value
  if (!id) {
    detail.value = null
    return
  }
  try {
    const value = await getTeamDetail(id, { signal: controller.signal, silent: true })
    if (alive && !controller.signal.aborted && id === motherId.value) {
      detail.value = value
      detailFailure.value = ''
    }
  }
  catch (error) {
    if (alive && !controller.signal.aborted && id === motherId.value)
      detailFailure.value = errorMessage(error)
  }
}
async function reload() {
  if (loading.value)
    return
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
    if (!motherId.value && mothers.value[0])
      motherId.value = mothers.value[0].id
    if (motherId.value && !mother.value) {
      motherId.value = ''
      detail.value = null
    }
    if (motherId.value)
      await loadDetail()
    await loadQuality()
  }
  catch (error) {
    if (alive && !controller.signal.aborted)
      failure.value = errorMessage(error)
  }
  finally {
    if (alive)
      loading.value = false
  }
}
watch(motherId, () => {
  workspaceId.value = ''
  detail.value = null
  selectedMembers.value = new Set()
  void loadDetail()
})
watch(workspaces, (options) => {
  if (!workspaceId.value && options[0])
    workspaceId.value = options[0].value
})
watch(workspaceId, () => {
  selectedMembers.value = new Set()
  memberPage.value = 1
})
onMounted(reload)
const { pause } = useIntervalFn(() => {
  if (!busy.value)
    void reload()
}, 5000)
onBeforeUnmount(() => {
  alive = false
  pause()
  listController?.abort()
  detailController?.abort()
  qualityController?.abort()
})

const selected = ref(new Set<string>())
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
const visibleAccountIds = computed(() => [...new Set(visible.value.flatMap(row => row.poolAccountIds))].sort())
async function loadQuality() {
  qualityController?.abort()
  const controller = new AbortController()
  qualityController = controller
  const ids = visibleAccountIds.value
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
}
watch(() => visibleAccountIds.value.join(','), () => {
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
async function saveImport() {
  if (busy.value || !importText.value.trim())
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
          await registerTeamMother(id, revision, true)
        }
        catch (error) {
          failed.push(errorMessage(error))
        }
      }
    }
    if (failed.length) {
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
const registerOptions = computed(() => entries.value.filter(e => !e.team?.mother).map(accountOption))
async function register() {
  const row = entries.value.find(e => e.id === registerId.value)
  if (!row || busy.value)
    return
  busy.value = true
  try {
    await registerTeamMother(row.id, row.revision, true)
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
  if (!mother.value || !workspaceId.value || taskBusy.value)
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
const sourceWorkspace = ref('')
const sourceOptions = computed(() => {
  const row = entries.value.find(e => e.id === pending.value?.targets[0]?.entryId)
  return (row?.maintenance?.workspaces ?? []).filter(w => w.available && ['free', 'go', 'plus', 'pro'].includes(w.planType ?? '')).map(w => ({ value: w.id, label: workspaceName(w.name, w.id, w.planType), description: w.id }))
})
const form = ref({ ...emptyAccountCreateForm(), provider: 'openai' as const })
const { groups, loading: groupsLoading } = useAccountGroupCatalog()
const fields = ref<InstanceType<typeof AccountSetupFields>>()
const commandError = ref('')
const joining = computed(() => ['invite', 'request_join'].includes(pending.value?.action ?? ''))
function ask(action: TeamAction, members = false) {
  if (!mother.value || !workspaceId.value || taskBusy.value)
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
  pending.value = { id: mother.value.id, revision: mother.value.revision, action, workspaceId: workspaceId.value, seatType: 'default', targets, confirm: 'maintain_team' }
  pendingName.value = workspaceName(snapshot.value?.name ?? mother.value.maintenance?.workspaces.find(w => w.id === workspaceId.value)?.name, workspaceId.value)
  enroll.value = true
  seatType.value = 'default'
  sourceWorkspace.value = ''
  commandError.value = ''
  form.value = { ...emptyAccountCreateForm(), provider: 'openai' }
  confirmation.value = true
}
async function execute() {
  if (!pending.value || busy.value)
    return
  busy.value = true
  commandError.value = ''
  try {
    const command = { ...pending.value, targets: pending.value.targets.map(t => ({ ...t })), seatType: seatType.value }
    if (command.action === 'merge_personal') {
      if (!sourceWorkspace.value)
        throw new Error('请先刷新该子号工作区，并选择个人空间来源')
      command.targets[0]!.sourceWorkspaceId = sourceWorkspace.value
    }
    if (joining.value && enroll.value) {
      const error = accountProxyError(form.value)
      if (error || await fields.value?.validate() === false)
        throw new Error(error || '请检查入池设置')
      command.newAccount = { settings: accountImportSettings(form.value), outboundProxyId: accountCreateEgress(form.value, true).outboundProxyId || undefined, qualityTemplate: accountImportQualityTemplate(form.value) }
    }
    await startTeamTask(command)
    confirmation.value = false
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
async function control(resume: boolean) {
  if (!mother.value || busy.value)
    return
  busy.value = true
  try {
    await controlTeamTask(mother.value.id, mother.value.revision, resume)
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
const unfinished = computed(() => detail.value?.batch?.items.some(item => ['queued', 'running'].includes(item.status) || (item.step === 'apply_quality' && ['failed', 'uncertain'].includes(item.status))) ?? false)
const resumable = computed(() => detail.value?.batch?.items.some(item => ['failed', 'uncertain', 'cancelled'].includes(item.status)) ?? false)
</script>

<template>
  <div class="team-maintenance space-y-5">
    <BasePageHeader title="账号维护" />
    <div class="flex flex-wrap items-center gap-2">
      <BaseButton @click="importing = true">
        导入账号资料
      </BaseButton>
      <BaseButton variant="secondary" @click="registering = true">
        登记已有母号
      </BaseButton>
      <BaseButton variant="secondary" :loading="loading" @click="reload">
        刷新页面
      </BaseButton>
      <RouterLink to="/relogin" class="text-cp-primary">
        失效重登
      </RouterLink>
      <RouterLink to="/quality-ops" class="text-cp-primary">
        质量运维
      </RouterLink>
    </div>
    <p v-if="failure || detailFailure" role="alert" class="text-cp-error">
      {{ failure || detailFailure }}（保留上次读取结果）
    </p>
    <p v-if="paused" class="text-cp-warning">
      维护队列已暂停，请在失效重登恢复队列。
    </p>
    <section class="grid min-w-0 gap-3 rounded-cp-lg border border-cp-border-secondary bg-cp-bg-container p-4">
      <div class="grid min-w-0 gap-3 md:grid-cols-2">
        <div class="min-w-0">
          <div id="team-mother-label" class="mb-1 block text-cp-sm">
            母号
          </div><BaseSelect id="team-mother" v-model="motherId" :options="motherOptions" aria-labelledby="team-mother-label" placeholder="选择母号" />
        </div>
        <div class="min-w-0">
          <div id="team-workspace-label" class="mb-1 block text-cp-sm">
            目标工作区
          </div><BaseSelect id="team-workspace" v-model="workspaceId" :options="workspaces" aria-labelledby="team-workspace-label" placeholder="先刷新母号工作区" />
        </div>
      </div>
      <div v-if="mother" class="flex flex-wrap items-center gap-2 text-cp-sm">
        <span class="break-all">{{ mother.email }}</span><ReloginSessionStatus :row="mother" />
        <BaseButton size="sm" variant="secondary" :disabled="busy" @click="openMaintenance(mother)">
          登录与维护
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="taskBusy || paused" @click="refreshWorkspaces()">
          刷新工作区
        </BaseButton>
        <BaseButton size="sm" variant="secondary" :disabled="taskBusy || !workspaceId || paused" @click="refreshMembers">
          刷新成员与席位
        </BaseButton>
      </div>
      <div v-if="workspaceId" class="flex flex-wrap items-center gap-2 text-cp-xs text-cp-text-secondary">
        <span class="break-all">工作区 ID：{{ workspaceId }}</span><BaseButton variant="link" size="sm" @click="copyText(workspaceId)">
          复制
        </BaseButton>
        <span>当前授权：{{ shortWorkspace(mother?.workspaceId ?? null) }}</span>
        <span v-if="snapshot">成员更新：{{ formatDateTime(snapshot.checkedAt) }}</span>
      </div>
      <p v-if="!mothers.length" class="text-cp-sm text-cp-text-secondary">
        先导入或登记母号，再刷新它的工作区。
      </p>
    </section>
    <BaseSegmented v-model="tab" :options="tabs" label="账号维护页面" />
    <section v-if="tab === 'mothers'" class="space-y-4">
      <BaseButton variant="secondary" :disabled="busy || !mothers.length || paused" @click="refreshWorkspaces(true)">
        批量刷新母号工作区
      </BaseButton>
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
          <strong>成员 {{ snapshot.members.length }}</strong><BaseButton size="sm" variant="destructive" :disabled="!selectedMembers.size || taskBusy || paused" @click="ask('kick', true)">
            移出选中成员（{{ selectedMembers.size }}）
          </BaseButton>
        </div>
        <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary">
          <div v-for="member in visibleMembers" :key="member.id" class="flex min-w-0 items-start gap-3 p-3">
            <BaseCheckbox :model-value="selectedMembers.has(member.id)" :disabled="!canSelectMember(member)" :aria-label="`选择成员 ${member.email}`" @update:model-value="value => selectedMembers = toggleSelection(selectedMembers, [member.id], value)" />
            <div class="min-w-0 flex-1 break-words">
              <div>{{ member.name || member.email }}</div><div class="break-all text-cp-xs text-cp-text-secondary">
                <span v-if="member.name && member.name !== member.email">{{ member.email }} · </span>{{ member.role || '角色未知' }} · {{ member.seatType || '席位未知' }}<span v-if="member.reclaimableSeatType"> · 临停席位 {{ member.reclaimableSeatType }}</span>
              </div>
            </div>
          </div>
        </div>
        <BaseTablePagination :pagination="{ currentPage: memberPage, pageSize, pageSizes: [25], total: snapshot.members.length }" :loading="false" @page-change="memberPage = $event" />
        <details class="rounded-cp-lg border border-cp-border-secondary p-3">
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
        <BaseCheckbox label="本页" show-label :model-value="visible.length > 0 && visible.every(e => selected.has(e.id))" @update:model-value="value => selected = toggleSelection(selected, visible.map(e => e.id), value)" />
        <span class="text-cp-sm">已选 {{ selectionCount }}</span>
        <BaseButton variant="link" size="sm" :disabled="!selectionCount" @click="selected = new Set()">
          清空选择
        </BaseButton>
        <BaseButton :disabled="!selectionCount || !workspaceId || taskBusy || paused" @click="ask('invite')">
          邀请并入队
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!selectionCount || !workspaceId || taskBusy || paused" @click="ask('request_join')">
          申请并批准
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!selectionCount || !workspaceId || taskBusy || paused" @click="ask('leave')">
          批量退出
        </BaseButton>
        <BaseButton variant="secondary" :disabled="selectionCount !== 1 || !workspaceId || taskBusy || paused" @click="ask('merge_personal')">
          个人空间合并
        </BaseButton>
      </div>
      <div class="divide-y divide-cp-border-secondary rounded-cp-lg border border-cp-border-secondary">
        <div v-for="row in visible" :key="row.id" :data-team-entry="row.id" class="flex min-w-0 items-start gap-3 p-3">
          <BaseCheckbox :model-value="selected.has(row.id)" :aria-label="`选择 ${row.email}`" @update:model-value="value => selected = toggleSelection(selected, [row.id], value)" />
          <div class="min-w-0 flex-1">
            <div class="break-words font-medium">
              {{ reloginDisplayName(row) }}
            </div><div v-if="reloginDisplayName(row) !== row.email" class="break-all text-cp-xs text-cp-text-secondary">
              {{ row.email }}
            </div><div class="flex flex-wrap gap-x-3 gap-y-1 text-cp-xs">
              <ReloginSessionStatus :row="row" /><span>当前授权 {{ shortWorkspace(row.workspaceId) }}</span><span>已入池 {{ row.poolAccountIds.length }} 个工作区</span>
            </div><div v-if="row.poolAccounts?.length" class="break-all text-cp-xs text-cp-text-secondary">
              {{ row.poolAccounts.map(a => shortWorkspace(a.workspaceId)).join('、') }}
            </div>
            <div v-for="item in qualityRows(row)" :key="item.id" class="text-cp-xs" :class="qualityStatusColor(item.result.lastStatus)">
              <span v-if="row.poolAccountIds.length > 1">{{ item.workspace }} · </span>{{ qualityVerdictLabel(item.result.lastStatus, item.result.detectionMode) }}<span v-if="item.result.running"> · 检测中</span><span v-else-if="item.result.pending"> · 等待检测</span>
            </div>
            <div v-if="row.poolAccountIds.length && !qualityRows(row).length" class="text-cp-xs text-cp-text-secondary">
              {{ qualityError ? '质量状态读取失败' : '未配置质量检测' }}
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
        <BaseButton variant="secondary" :disabled="!resumable || taskBusy || paused" @click="control(true)">
          核实并继续未完成项
        </BaseButton>
        <BaseButton variant="secondary" :disabled="!unfinished || busy" @click="control(false)">
          停止后续步骤
        </BaseButton>
      </div>
      <article v-for="batch in batches" :key="batch.id" class="rounded-cp-lg border border-cp-border-secondary p-4">
        <div class="flex flex-wrap justify-between gap-2">
          <strong>{{ actionLabels[batch.action] }} · {{ statusLabels[batch.status] }}</strong><span class="text-cp-xs text-cp-text-secondary">{{ formatDateTime(batch.createdAt) }}</span>
        </div>
        <div class="break-all text-cp-xs text-cp-text-secondary">
          {{ batch.workspaceId }}<span v-if="batch.enroll"> · 成员确认后入池</span>
        </div>
        <div class="mt-3 max-h-[32rem] divide-y divide-cp-border-secondary overflow-y-auto">
          <div v-for="(item, index) in batch.items" :key="index" class="min-w-0 py-3 text-cp-sm">
            <div class="flex flex-wrap justify-between gap-2">
              <span class="break-all">{{ item.email }}</span><span :class="item.status === 'succeeded' ? 'text-cp-success' : ['failed', 'uncertain'].includes(item.status) ? 'text-cp-warning' : 'text-cp-primary'">{{ statusLabels[item.status] }}</span>
            </div><div class="break-words text-cp-text-secondary">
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
      <BaseTextarea v-model="importText" :rows="8" aria-label="账号资料" placeholder="邮箱----密码----2FA 密钥，每行一个；也支持已有 JSON 格式" />
      <div class="mt-3 flex flex-wrap gap-4">
        <BaseCheckbox v-model="asMother" label="登记为母号" show-label /><BaseCheckbox v-model="replace" label="确认替换已有资料" show-label />
      </div>
      <p v-if="importError" role="alert" class="text-cp-error">
        {{ importError }}
      </p>
      <template #footer>
        <BaseButton :loading="busy" :disabled="!importText.trim()" @click="saveImport">
          保存资料
        </BaseButton>
      </template>
    </BaseModal>
    <BaseModal v-model="registering" title="登记已有母号" :dismissible="!busy">
      <BaseSelect v-model="registerId" :options="registerOptions" aria-label="选择已有账号资料" />
      <template #footer>
        <BaseButton :loading="busy" :disabled="!registerId" @click="register">
          登记母号
        </BaseButton>
      </template>
    </BaseModal>
    <BaseModal v-model="confirmation" :title="pending ? actionLabels[pending.action] : '团队操作'" size="lg" :dismissible="!busy" @after-leave="pending = null">
      <div v-if="pending" class="space-y-4">
        <p class="break-words">
          {{ pendingName }} · 共 {{ pending.targets.length }} 个账号
        </p>
        <div class="max-h-32 overflow-y-auto rounded-cp border border-cp-border-secondary p-2 text-cp-sm">
          <div v-for="email in pendingEmails" :key="email" class="break-all">
            {{ email }}
          </div>
        </div>
        <p v-if="['kick', 'leave'].includes(pending.action)" class="text-cp-warning">
          移出后，该工作区的请求可能失败。
        </p>
        <template v-if="joining">
          <div id="team-seat-label" class="block text-cp-sm">
            席位类型
          </div><BaseSelect id="team-seat" v-model="seatType" :options="[{ value: 'default', label: 'Standard' }, { value: 'prolite', label: 'Premium' }]" aria-labelledby="team-seat-label" :disabled="busy" /><div class="flex items-center gap-2">
            <BaseSwitch v-model="enroll" :disabled="busy" aria-label="加入后自动入池" /><span>成员确认后自动授权入池</span>
          </div><p v-if="enroll" class="text-cp-xs text-cp-text-secondary">
            已入池账号保留设置；应用所选质量模板，自动重登跟随此团队。
          </p><AccountSetupFields v-if="enroll" ref="fields" v-model="form" hide-provider :groups="groups" :groups-loading="groupsLoading" :disabled="busy" :proxy-error="accountProxyError(form)" />
        </template>
        <template v-if="pending.action === 'merge_personal'">
          <p class="text-cp-warning">
            个人空间将合入目标团队，可能不可逆。
          </p><BaseSelect v-model="sourceWorkspace" :options="sourceOptions" aria-label="个人空间来源" :disabled="busy" /><p v-if="!sourceOptions.length" class="text-cp-sm">
            请先在子号维护中刷新工作区。
          </p>
        </template>
        <p v-if="commandError" role="alert" class="text-cp-error">
          {{ commandError }}
        </p>
      </div>
      <template #footer>
        <BaseButton variant="secondary" :disabled="busy" @click="confirmation = false">
          取消
        </BaseButton><BaseButton :loading="busy" @click="execute">
          确认执行
        </BaseButton>
      </template>
    </BaseModal>
    <ReloginMaintenanceModal v-model="maintenanceOpen" :entry="maintenanceRow" @changed="reload" @credentials="credentialsOpen = true" />
    <ReloginCredentialsModal v-model="credentialsOpen" :entry="maintenanceRow" @changed="reload" />
  </div>
</template>
