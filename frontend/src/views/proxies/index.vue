<script setup lang="ts">
import type { OutboundProxyRecord } from '@/api'
import { LockKeyhole, Pencil, Plus, Power, RefreshCw, Search, Trash2, Users, Wifi, X } from '@lucide/vue'
import { watchDebounced } from '@vueuse/core'
import { computed, onMounted, onScopeDispose, reactive, ref, shallowRef, watch } from 'vue'
import { createProxy, getProxies, probeProxy, testProxy, updateProxy } from '@/api'
import { defaultRequestLocation, testProxyBatch } from '@/api/modules/proxies'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCard from '@/components/base/BaseCard.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseMenuItem from '@/components/base/BaseMenuItem.vue'
import BasePageHeader from '@/components/base/BasePageHeader.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import { defineTableColumns } from '@/components/base/BaseTable/columns'
import BaseTable from '@/components/base/BaseTable/index.vue'
import { toast } from '@/components/base/BaseToast'
import BatchActionMenu from '@/components/BatchActionMenu.vue'
import ProxyCountryFlag from '@/components/ProxyCountryFlag.vue'
import RowActionMenu from '@/components/RowActionMenu.vue'
import TextDetail from '@/components/TextDetail.vue'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { t } from '@/i18n'
import { formatDateTime } from '@/utils/date'
import ManagedProxyPanel from './components/ManagedProxyPanel.vue'
import ProxyAccountsModal from './components/ProxyAccountsModal.vue'
import ProxyBatchCreateModal from './components/ProxyBatchCreateModal.vue'
import ProxyBatchResults from './components/ProxyBatchResults.vue'
import ProxyFormModal from './components/ProxyFormModal.vue'
import ProxyTargetDialog from './components/ProxyTargetDialog.vue'
import { useProxyBatchTesting } from './composables/useProxyBatchTesting'
import { useProxyDeletion } from './composables/useProxyDeletion'
import { proxyLocationMessage, proxyTestFeedback } from './utils/location'

const search = shallowRef('')
const searchPending = shallowRef(false)
const activeTab = shallowRef('regular')
const tabs = [{ id: 'regular', label: '普通代理' }, { id: 'subscriptions', label: '订阅管理' }, { id: 'dynamic', label: '动态代理' }, { id: 'nodes', label: '节点管理' }, { id: 'kernel', label: '内核与规则' }]
const query = usePagedQuery({
  tableId: 'proxies',
  initialPageSize: 20,
  load: (pagination, options) => getProxies({ ...pagination, search: search.value.trim() || undefined }, options),
})
const { items: proxies, loading } = query
const pagination = computed(() => ({ currentPage: query.page.value, pageSize: query.pageSize.value, total: query.total.value }))
const columns = defineTableColumns<OutboundProxyRecord>([
  { key: 'selection', label: '', kind: 'selection' },
  { key: 'identity', label: '代理', kind: 'identity' },
  { key: 'status', label: '状态', kind: 'status' },
  { key: 'exitIp', label: '出口 IP', kind: 'custom', size: 'xl' },
  { key: 'location', label: '地区 / 时区', kind: 'custom' },
  { key: 'latency', label: '耗时', kind: 'custom', size: 'sm' },
  { key: 'accounts', label: '关联账号', kind: 'custom', size: 'lg' },
  { key: 'testedAt', label: '测试时间', kind: 'datetime' },
  { key: 'actions', label: '操作', kind: 'actions', actionCount: 3 },
])
const targetProxy = shallowRef<OutboundProxyRecord | null>(null)
const targetSelection = shallowRef<OutboundProxyRecord[]>([])
const showForm = shallowRef(false)
const editing = shallowRef<OutboundProxyRecord | null>(null)
const form = reactive({ name: '', proxyUrl: '', maxWebsocketConnections: 0, autoLocation: false, locationEnabled: false, location: defaultRequestLocation() })
const saveAction = useAsyncAction()
const { loading: saving } = saveAction
const testingIds = ref(new Set<string>())
const updatingIds = ref(new Set<string>())
const showDisable = shallowRef(false)
const pendingDisable = shallowRef<OutboundProxyRecord | null>(null)
const disabling = computed(() => pendingDisable.value !== null && updatingIds.value.has(pendingDisable.value.id))
const formTestAction = useAsyncAction()
let formProbe: AbortController | undefined
function cancelProbe() {
  formProbe?.abort()
  formProbe = undefined
}
// A new test result replaces the record without changing the edited proxy.
watch([() => showForm.value, () => editing.value?.id, () => form.proxyUrl], cancelProbe, { flush: 'sync' })
onScopeDispose(cancelProbe)
const testingForm = computed(() => formTestAction.loading.value || (editing.value !== null && testingIds.value.has(editing.value.id)))
const showAccounts = shallowRef(false)
const inspected = shallowRef<OutboundProxyRecord | null>(null)
const showBatchCreate = ref(false)
const selected = ref(new Map<string, OutboundProxyRecord>())
function dialogActive(proxy: OutboundProxyRecord) {
  return (showForm.value && editing.value?.id === proxy.id) || (showDisable.value && pendingDisable.value?.id === proxy.id)
}
function openTargetTest(proxy: OutboundProxyRecord) {
  targetProxy.value = proxy
  targetSelection.value = selected.value.has(proxy.id) && selected.value.size > 1 ? [...selected.value.values()] : []
}

const batch = useProxyBatchTesting({
  test: (proxies, options, detectLocation) => testProxyBatch(proxies.map(({ id, revision }) => ({ id, revision, detectLocation })), options),
  reload: () => query.execute({ silent: true }),
})
const batchTesting = batch.busy
const listBusy = computed(() => searchPending.value || loading.value)
const deleteBlocked = computed(() => listBusy.value || batchTesting.value || testingIds.value.size > 0 || updatingIds.value.size > 0 || saving.value || testingForm.value)
const { showDelete, pendingDelete, linked, deleting, requestDelete, confirmDelete, cancelPreview } = useProxyDeletion({
  selected,
  blocked: () => deleteBlocked.value,
  reload: () => query.execute({ silent: true }),
})
const selectionBusy = computed(() => listBusy.value || batchTesting.value || deleting.value)
const selectedRowKeys = computed(() => [...selected.value.keys()])
const allSelected = computed(() => proxies.value.length > 0 && proxies.value.every(proxy => selected.value.has(proxy.id)))
const indeterminate = computed(() => !allSelected.value && proxies.value.some(proxy => selected.value.has(proxy.id)))
watch(proxies, (items) => {
  for (const item of items) {
    if (selected.value.has(item.id))
      selected.value.set(item.id, item)
  }
})
function select(proxy: OutboundProxyRecord, value: boolean) {
  if (selectionBusy.value)
    return
  if (value)
    selected.value.set(proxy.id, proxy)
  else
    selected.value.delete(proxy.id)
}
function selectPage(value: boolean) {
  for (const proxy of proxies.value)
    select(proxy, value)
}
async function testSelected() {
  if (!selected.value.size || deleting.value || listBusy.value)
    return
  if (batchTesting.value || testingIds.value.size || updatingIds.value.size || testingForm.value) {
    toast.warning(t('proxies.page.underTest'))
    return
  }
  await batch.start([...selected.value.keys()])
}

function openForm(proxy: OutboundProxyRecord | null = null) {
  editing.value = proxy
  form.name = proxy?.name ?? ''
  form.proxyUrl = ''
  form.autoLocation = proxy?.autoLocation ?? false
  form.maxWebsocketConnections = proxy?.maxWebsocketConnections ?? 0
  form.locationEnabled = Boolean(proxy?.requestLocation)
  form.location = proxy?.requestLocation ? { ...proxy.requestLocation } : defaultRequestLocation()
  showForm.value = true
}

async function checkProxy(proxy: OutboundProxyRecord, detectLocation = true, signal?: AbortSignal) {
  if (batchTesting.value || testingIds.value.has(proxy.id) || updatingIds.value.has(proxy.id)) {
    toast.warning(t('proxies.page.underTest'))
    return
  }
  testingIds.value.add(proxy.id)
  try {
    const result = await testProxy({ id: proxy.id, revision: proxy.revision, detectLocation }, { signal })
    if (signal?.aborted || result.id !== proxy.id)
      return
    if (editing.value?.id === result.id && editing.value.revision === proxy.revision)
      editing.value = result
    if (result.lastTest) {
      const feedback = proxyTestFeedback(result.lastTest)
      toast[feedback.tone](feedback.tone === 'warning' ? feedback.message : `${result.name}：${feedback.message}`)
    }
    else {
      toast.error('代理测试未返回结果')
    }
  }
  catch {}
  finally {
    testingIds.value.delete(proxy.id)
    if (!signal?.aborted)
      await query.execute({ silent: true })
  }
}

function canProbeForm() {
  if (batchTesting.value) {
    toast.warning(t('proxies.batchTest.probesPaused'))
    return false
  }
  return showForm.value && !saving.value && !testingForm.value
}

async function testConnection() {
  if (!canProbeForm())
    return
  const proxyUrl = form.proxyUrl.trim()
  formProbe = new AbortController()
  const { signal } = formProbe
  if (!proxyUrl && editing.value) {
    await formTestAction.run(() => checkProxy(editing.value!, false, signal))
    return
  }
  if (!proxyUrl) {
    toast.warning('请填写代理连接地址')
    return
  }
  await formTestAction.run(async () => {
    const result = await probeProxy({ proxyUrl, detectLocation: false }, { signal })
    if (signal.aborted)
      return
    const feedback = proxyTestFeedback(result)
    toast[feedback.tone](feedback.message)
  })
}

async function detectLocation() {
  if (!canProbeForm())
    return
  const proxyUrl = form.proxyUrl.trim()
  const proxy = editing.value
  if (!proxyUrl && !proxy) {
    toast.warning('请填写代理连接地址')
    return
  }
  formProbe = new AbortController()
  const { signal } = formProbe
  await formTestAction.run(async () => {
    let result
    if (proxyUrl) {
      result = await probeProxy({ proxyUrl, detectLocation: true }, { signal })
    }
    else {
      const updated = await testProxy({ id: proxy!.id, revision: proxy!.revision, detectLocation: true }, { signal })
      if (signal.aborted || updated.id !== proxy!.id)
        return
      if (editing.value?.id === updated.id && editing.value.revision === proxy!.revision)
        editing.value = updated
      result = updated.lastTest
      await query.execute({ silent: true })
    }
    if (signal.aborted)
      return
    if (result?.success && result.location?.status === 'detected') {
      form.location = { ...result.location.location }
      form.locationEnabled = true
      toast.success('已填入出口地区')
    }
    else if (result) {
      const feedback = proxyTestFeedback(result)
      toast[feedback.tone === 'success' ? 'warning' : feedback.tone](feedback.tone === 'success' ? '未获得出口地区' : feedback.message)
    }
  })
}

async function save() {
  if (saving.value || testingForm.value)
    return
  const name = form.name.trim()
  const proxyUrl = form.proxyUrl.trim()
  if (!Number.isInteger(form.maxWebsocketConnections) || form.maxWebsocketConnections < 0 || form.maxWebsocketConnections > 4_294_967_295) {
    toast.warning('WS 连接上限须为非负整数')
    return
  }
  if (!name || (!editing.value && !proxyUrl)) {
    toast.warning('请填写代理名称和连接地址')
    return
  }
  await saveAction.run(async () => {
    const requestLocation = form.locationEnabled ? { ...form.location } : null
    // 编辑时留空保留已保存的地址和认证，不能用脱敏地址覆盖原连接。
    const result = await (editing.value
      ? updateProxy({ id: editing.value.id, revision: editing.value.revision, name, proxyUrl: proxyUrl || undefined, maxWebsocketConnections: form.maxWebsocketConnections, autoLocation: form.autoLocation, requestLocation })
      : createProxy({ name, proxyUrl, maxWebsocketConnections: form.maxWebsocketConnections, autoLocation: form.autoLocation, requestLocation }))
    showForm.value = false
    toast.success('代理已保存')
    if (result.record.autoLocation && result.record.lastTest) {
      const feedback = proxyTestFeedback(result.record.lastTest)
      if (feedback.tone !== 'success')
        toast[feedback.tone](feedback.message)
    }
    if (search.value)
      search.value = ''
    else
      await query.reloadFromStart()
  })
}

async function setEnabled(proxy: OutboundProxyRecord, enabled: boolean) {
  if (updatingIds.value.has(proxy.id) || testingIds.value.has(proxy.id))
    return
  updatingIds.value.add(proxy.id)
  try {
    await updateProxy({ id: proxy.id, revision: proxy.revision, name: proxy.name, enabled })
    showDisable.value = false
    toast.success(enabled ? '代理已启用' : '代理已禁用')
  }
  catch {}
  finally {
    updatingIds.value.delete(proxy.id)
    await query.execute({ silent: true })
  }
}

function toggleEnabled(proxy: OutboundProxyRecord) {
  if (proxy.enabled) {
    pendingDisable.value = proxy
    showDisable.value = true
  }
  else {
    void setEnabled(proxy, true)
  }
}

async function confirmDisable() {
  if (pendingDisable.value)
    await setEnabled(pendingDisable.value, false)
}

function setPage(page: number) {
  void query.execute({ page })
}

function setPageSize(size: number) {
  void query.execute({ page: 1, pageSize: size })
}

function clearForm() {
  if (!showForm.value) {
    form.proxyUrl = ''
  }
}
watch(search, () => {
  selected.value.clear()
  cancelPreview()
  query.invalidate()
  searchPending.value = true
}, { flush: 'sync' })
watch(activeTab, cancelPreview)
watchDebounced(search, () => {
  searchPending.value = false
  void query.reloadFromStart()
}, { debounce: 300, flush: 'sync' })
onMounted(() => void query.execute())
</script>

<template>
  <div class="flex h-page min-h-min! w-full flex-none! flex-col">
    <BasePageHeader
      class="h-17"
      :title="t('navigation.proxies')"
      :description="t('proxies.page.description')"
    />
    <nav class="flex shrink-0 gap-5 overflow-x-auto border-b border-cp-border" aria-label="代理管理分类">
      <button v-for="tab in tabs" :key="tab.id" class="whitespace-nowrap border-b-2 px-1 py-3 text-cp-sm" :class="activeTab === tab.id ? 'border-cp-primary font-medium text-cp-primary' : 'border-transparent text-cp-text-secondary'" :aria-current="activeTab === tab.id ? 'page' : undefined" @click="activeTab = tab.id">
        {{ tab.label }}
      </button>
    </nav>
    <ManagedProxyPanel v-if="activeTab !== 'regular'" :key="activeTab" :tab="activeTab" />
    <BaseCard v-else class="mt-5 flex min-h-0 flex-1 flex-col">
      <template #header>
        <div class="flex w-full flex-col gap-3 sm:flex-row sm:items-center">
          <BaseInput v-model="search" class="sm:w-80" :aria-label="t('proxies.page.searchLabel')" :placeholder="t('proxies.page.searchPlaceholder')">
            <template #prefix>
              <Search class="size-4.5 text-cp-text-tertiary" />
            </template>
          </BaseInput>
          <div class="flex min-w-0 flex-wrap items-center justify-end gap-2 sm:ml-auto">
            <BatchActionMenu :count="selected.size" :loading="selectionBusy">
              <BaseMenuItem :disabled="deleteBlocked || deleting" @click="testSelected">
                <template #icon>
                  <Wifi class="size-4" />
                </template>
                {{ t('proxies.page.batchTest', { count: selected.size }) }}
              </BaseMenuItem>
              <BaseMenuItem tone="destructive" :disabled="deleteBlocked || deleting" @click="requestDelete()">
                <template #icon>
                  <Trash2 class="size-4" />
                </template>
                {{ t('common.batch.delete') }}
              </BaseMenuItem>
            </BatchActionMenu>
            <BaseButton v-if="batchTesting" :disabled="batch.tests.stopping.value" @click="batch.stop">
              停止后续测试
            </BaseButton>
            <BaseIconButton v-if="selected.size" :label="t('common.batch.clear')" :disabled="selectionBusy" @click="selected.clear()">
              <X class="size-4" />
            </BaseIconButton>
            <BaseButton :disabled="batchTesting || deleting" @click="showBatchCreate = true">
              <template #icon>
                <Plus class="size-4" />
              </template>批量新增
            </BaseButton>
            <BaseIconButton label="刷新代理列表" :loading="loading" :disabled="deleting" @click="query.execute()">
              <RefreshCw class="size-4" />
            </BaseIconButton>
            <BaseButton variant="primary" :disabled="deleting" @click="openForm()">
              <template #icon>
                <Plus class="size-4" />
              </template>
              {{ t('proxies.editor.createTitle') }}
            </BaseButton>
          </div>
        </div>
      </template>
      <template #body>
        <div class="flex h-full min-h-0 flex-col">
          <ProxyBatchResults v-if="batch.tests.items.value.length" :tests="batch.tests.items.value" class="mb-3 max-h-64 shrink-0 overflow-auto" />
          <BaseTable class="min-h-0 flex-1" :columns="columns" :rows="proxies" :selected-row-keys="selectedRowKeys" :loading="loading" :empty-text="search.trim() ? '没有找到匹配的代理，请尝试其他名称' : '暂无代理，请点击新增代理添加'">
            <template #header-selection>
              <BaseCheckbox :model-value="allSelected" :indeterminate="indeterminate" :disabled="selectionBusy || !proxies.length" :label="t('proxies.page.selectCurrentPageProxy')" @update:model-value="selectPage" />
            </template>
            <template #selection="{ row }">
              <BaseCheckbox :model-value="selected.has(row.id)" :disabled="selectionBusy" :label="t('proxies.page.selectProxy', { name: row.name })" @update:model-value="select(row, $event)" />
            </template>
            <template #identity="{ row }">
              <div class="grid min-w-0 gap-1">
                <strong data-overflow-tooltip class="truncate text-cp text-cp-text">{{ row.name }}</strong>
                <span class="flex min-w-0 items-center gap-1 text-cp-xs font-emphasis text-cp-text-quaternary">
                  <LockKeyhole v-if="row.hasAuthentication" class="size-3 shrink-0" aria-label="已保存代理认证" />
                  <span data-overflow-tooltip class="truncate font-mono">{{ row.endpoint }}</span>
                </span>
              </div>
            </template>
            <template #exitIp="{ row }">
              <div v-if="row.lastTest?.exitIpv4 && row.lastTest?.exitIpv6" class="flex min-w-0 flex-col gap-0.5 font-mono text-cp-xs">
                <span data-overflow-tooltip class="truncate">{{ row.lastTest.exitIpv4 }}</span>
                <span data-overflow-tooltip class="truncate">{{ row.lastTest.exitIpv6 }}</span>
              </div>
              <div v-else-if="row.lastTest?.exitIpv4" data-overflow-tooltip class="block truncate font-mono text-cp-xs">
                {{ row.lastTest.exitIpv4 }}
              </div>
              <div v-else-if="row.lastTest?.exitIpv6" data-overflow-tooltip class="block truncate font-mono text-cp-xs">
                {{ row.lastTest.exitIpv6 }}
              </div>
              <span v-else-if="row.lastTest?.exitIp" data-overflow-tooltip class="block truncate font-mono text-cp-xs">{{ row.lastTest.exitIp }}</span>
              <span v-else class="text-cp-text-quaternary">-</span>
            </template>
            <template #latency="{ row }">
              <span v-if="testingIds.has(row.id)" class="text-cp-text-secondary">{{ t('proxies.page.underTest') }}</span>
              <span v-else-if="row.lastTest?.success" class="tabular-nums text-cp-success">
                {{ row.lastTest.latencyMs }} ms
              </span>
              <TextDetail v-else-if="row.lastTest" :text="`${row.lastTest.message}（耗时 ${row.lastTest.latencyMs} ms）`">
                <span class="text-cp-error">{{ t('common.status.failed') }}</span>
              </TextDetail>
              <span v-else class="text-cp-text-quaternary">{{ t('proxies.page.notTested') }}</span>
            </template>
            <template #location="{ row }">
              <div class="grid min-w-0 gap-1">
                <span class="flex items-center gap-1.5 text-cp-xs text-cp-text-quaternary">
                  <ProxyCountryFlag :proxy="row" />
                  {{ row.autoLocation ? '自动' : row.requestLocation ? '自定义' : '默认' }}
                </span>
                <span data-overflow-tooltip class="truncate text-cp-xs text-cp-text-secondary">{{ proxyLocationMessage(row) }}</span>
              </div>
            </template>
            <template #accounts="{ row }">
              <BaseButton variant="link" size="sm" class="inline-flex cursor-pointer items-center gap-1.5 rounded-sm border-0 bg-transparent p-0 text-cp-sm text-cp-text-secondary outline-none transition-colors hover:text-cp-primary-text focus-visible:ring-2 focus-visible:ring-cp-control-outline focus-visible:ring-offset-2 focus-visible:ring-offset-cp-bg-container" :aria-label="`查看 ${row.name} 的 ${row.accountCount} 个关联账号`" @click="inspected = row; showAccounts = true">
                <Users class="size-3.5" aria-hidden="true" />
                <span class="grid gap-0.5 text-left text-cp-xs tabular-nums">
                  <span>业务 {{ row.businessAccountCount ?? row.accountCount }} · 维护 {{ row.maintenanceAccountCount ?? 0 }}</span>
                  <span v-if="row.pendingProfileCount" class="text-cp-text-tertiary">未入池 {{ row.pendingProfileCount }}</span>
                </span>
              </BaseButton>
            </template>
            <template #testedAt="{ row }">
              {{ row.lastTestAt ? formatDateTime(row.lastTestAt) : '-' }}
            </template>
            <template #status="{ row }">
              <span :class="row.enabled ? 'text-cp-success' : 'text-cp-text-quaternary'">{{ row.enabled ? '已启用' : '已禁用' }}</span>
            </template>
            <template #actions="{ row }">
              <div class="flex items-center gap-0.5">
                <BaseIconButton size="sm" :label="t('proxies.actions.test')" :loading="testingIds.has(row.id) && !batchTesting && !dialogActive(row)" :disabled="selectionBusy || testingIds.has(row.id) || updatingIds.has(row.id)" @click="checkProxy(row)">
                  <Wifi class="size-3.5 text-cp-link" />
                </BaseIconButton>
                <BaseIconButton size="sm" :label="t('proxies.actions.edit')" :disabled="selectionBusy || testingIds.has(row.id) || updatingIds.has(row.id)" @click="openForm(row)">
                  <Pencil class="size-3.5 text-cp-link" />
                </BaseIconButton>
                <RowActionMenu label="更多代理操作" menu-class="w-36 p-1.5" :loading="updatingIds.has(row.id) && !dialogActive(row)" :disabled="selectionBusy || testingIds.has(row.id) || updatingIds.has(row.id)">
                  <BaseMenuItem :disabled="batchTesting || testingIds.has(row.id) || updatingIds.has(row.id)" @click="openTargetTest(row)">
                    {{ t('proxies.targets.custom') }}
                  </BaseMenuItem>
                  <BaseMenuItem :disabled="batchTesting || testingIds.has(row.id) || updatingIds.has(row.id)" @click="toggleEnabled(row)">
                    <template #icon>
                      <Power class="size-3.5" :class="row.enabled ? 'text-cp-warning' : 'text-cp-success'" />
                    </template>
                    {{ row.enabled ? '禁用代理' : '启用代理' }}
                  </BaseMenuItem>
                  <BaseMenuItem tone="destructive" :disabled="deleteBlocked || deleting" @click="requestDelete(row)">
                    <template #icon>
                      <Trash2 class="size-3.5" />
                    </template>
                    {{ t('proxies.actions.deleteProxy') }}
                  </BaseMenuItem>
                </RowActionMenu>
              </div>
            </template>
          </BaseTable>
          <BaseTablePagination :pagination="pagination" :loading="loading" @page-change="setPage" @page-size-change="setPageSize" />
        </div>
      </template>
    </BaseCard>

    <ProxyTargetDialog v-if="targetProxy" :proxy="targetProxy" :selected-proxies="targetSelection" @closed="targetProxy = null; targetSelection = []" />
    <ProxyFormModal
      v-model="showForm"
      v-model:name="form.name"
      v-model:proxy-url="form.proxyUrl"
      v-model:max-websocket-connections="form.maxWebsocketConnections"
      v-model:auto-location="form.autoLocation"
      v-model:location-enabled="form.locationEnabled"
      v-model:location="form.location"
      :proxy="editing"
      :saving="saving"
      :testing="testingForm"
      :batch-testing="batchTesting"
      @after-leave="clearForm"
      @save="save"
      @test="testConnection"
      @detect-location="detectLocation"
    />
    <ProxyBatchCreateModal v-if="showBatchCreate" v-model="showBatchCreate" @created="query.execute({ silent: true })" />
    <BaseConfirmModal v-model="showDelete" :title="t('proxies.actions.deleteProxy')" destructive :loading="deleting" :confirm-disabled="deleteBlocked" @confirm="confirmDelete">
      <p class="m-0 wrap-anywhere">
        {{ pendingDelete.length === 1 ? t('proxies.page.delete', { name: pendingDelete[0]!.name }) : t('proxies.page.deleteMany', { count: pendingDelete.length }) }}
        {{ t('proxies.page.deleteDescription', linked) }}
        <span v-if="linked.pending">{{ t('proxies.page.deletePending', { count: linked.pending }) }}</span>
      </p>
    </BaseConfirmModal>
    <BaseConfirmModal v-model="showDisable" :title="t('proxies.actions.disableProxy')" :loading="disabling" @confirm="confirmDisable">
      <p class="m-0 wrap-anywhere">
        禁用“{{ pendingDisable?.name }}”后保留所有绑定。业务绑定（{{ pendingDisable?.businessAccountCount ?? pendingDisable?.accountCount ?? 0 }} 个）改用部署默认出口，独立维护绑定（{{ pendingDisable?.maintenanceAccountCount ?? 0 }} 个）将暂停维护。重新启用后恢复使用。
        <span v-if="pendingDisable?.pendingProfileCount">另有 {{ pendingDisable.pendingProfileCount }} 份未入池资料引用此代理。</span>
      </p>
    </BaseConfirmModal>
    <ProxyAccountsModal v-model="showAccounts" :proxy="inspected" @changed="query.execute({ silent: true })" />
  </div>
</template>
