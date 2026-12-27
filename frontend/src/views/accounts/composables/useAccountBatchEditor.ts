import type { Ref } from 'vue'
import type { Account, AccountModelAccess, getAccounts } from '@/api'
import type { RequestOptions } from '@/api/request'
import { computed, ref, shallowRef } from 'vue'
import { batchUpdateAccounts } from '@/api'

import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { t } from '@/i18n'
import { accountEgressPatch } from '@/utils/account-egress'
import { normalizeAccountName } from '@/utils/account-name'
import { accountModelAccessError } from '../utils/modelAccess'
import { purchaseCostPatch } from '../utils/purchaseCost'
import { concurrencyLimitInput, parseAccountSchedulingForm } from '../utils/schedulingForm'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]

export function useAccountBatchEditor(options: {
  getSelectedAccounts: () => AccountRow[]
  selectedIds: Ref<Set<string>>
  reloadAccounts: (options?: RequestOptions) => Promise<unknown>
  reloadGroups: () => Promise<unknown>
}) {
  let editingAccounts: AccountRow[] = []
  const showBatchEditModal = shallowRef(false)
  const editingCount = shallowRef(0)
  const customName = shallowRef('')
  const purchaseAmount = shallowRef('')
  const salePrice = shallowRef('')
  const updateSalePrice = ref(false)
  const purchaseCycleStart = shallowRef('')
  const updatePurchaseCost = ref(false)
  const updateCustomName = ref(false)
  const requestProxyAvailable = shallowRef(false)
  const schedulingEnabled = shallowRef(true)
  const requestProxySource = shallowRef<import('@/utils/request-proxy-source').RequestProxySource>('account')
  const concurrencyLimit = shallowRef('')
  const rpmLimit = shallowRef('')
  const weight = shallowRef('1')
  const modelAccess = ref<AccountModelAccess | undefined>()
  const updateModelAccess = ref(false)
  const provider = shallowRef<string>()
  const catalogAccount = shallowRef<Pick<Account, 'id' | 'provider'>>()
  const proxyMode = shallowRef('preserve')
  const proxyId = shallowRef('')
  const credentialProxyId = shallowRef<string | null>()
  const selectedGroupIds = ref<string[]>([])
  const updateEnabled = ref(false)
  const updateConcurrencyLimit = ref(false)
  const updateRpmLimit = ref(false)
  const updateWeight = ref(false)
  const updateGroups = ref(false)
  const updateProxy = ref(false)
  const egressMode = shallowRef('fixed_ipv6_reuse')
  const hasUpdates = computed(() =>
    updateCustomName.value
    || updatePurchaseCost.value
    || updateSalePrice.value
    || updateEnabled.value
    || updateConcurrencyLimit.value
    || updateRpmLimit.value
    || updateWeight.value
    || updateModelAccess.value
    || updateGroups.value
    || (requestProxyAvailable.value && credentialProxyId.value !== undefined)
    || (updateProxy.value && proxyMode.value !== 'preserve'),
  )
  const saveAction = useAsyncAction()
  const saving = saveAction.loading

  function resetUpdateSelection() {
    updatePurchaseCost.value = false
    updateSalePrice.value = false
    salePrice.value = ''
    purchaseAmount.value = ''
    purchaseCycleStart.value = ''
    updateCustomName.value = false
    updateEnabled.value = false
    updateConcurrencyLimit.value = false
    updateRpmLimit.value = false
    updateWeight.value = false
    updateModelAccess.value = false
    updateGroups.value = false
    updateProxy.value = false
    credentialProxyId.value = undefined
  }

  function open() {
    if (saving.value)
      return
    let accounts: AccountRow[]
    try {
      accounts = options.getSelectedAccounts()
    }
    catch {
      toast.warning(t('accounts.actions.staleSelection'))
      return
    }
    if (accounts.length === 0)
      return
    editingAccounts = accounts
    editingCount.value = accounts.length
    const firstName = accounts[0]?.customName ?? ''
    customName.value = accounts.every(account => (account.customName ?? '') === firstName) ? firstName : ''

    schedulingEnabled.value = accounts.every(account => account.enabled)
    requestProxyAvailable.value = accounts.every(account => account.provider === 'openai')
    egressMode.value = 'fixed_ipv6_reuse'
    requestProxySource.value = accounts[0]?.requestProxySource ?? 'account'
    proxyMode.value = 'preserve'
    proxyId.value = ''
    concurrencyLimit.value = sharedLimit(accounts, 'concurrencyLimit')
    rpmLimit.value = sharedLimit(accounts, 'rpmLimit')
    weight.value = sharedWeight(accounts)
    modelAccess.value = { mode: 'all', models: [] }
    provider.value = accounts.every(account => account.provider === accounts[0]?.provider) ? accounts[0]?.provider : undefined
    catalogAccount.value = accounts[0]
    selectedGroupIds.value = sharedGroupIds(accounts)
    resetUpdateSelection()
    showBatchEditModal.value = true
  }

  async function save() {
    if (saving.value || !showBatchEditModal.value || editingAccounts.length === 0)
      return
    if (!hasUpdates.value) {
      toast.warning('请先勾选要更新的设置')
      return
    }
    const modelError = updateModelAccess.value ? accountModelAccessError(modelAccess.value) : undefined
    if (modelError || (updateModelAccess.value && !modelAccess.value)) {
      toast.warning(modelError ?? '请选择模型限制模式')
      return
    }
    const scheduling = parseAccountSchedulingForm(
      updateConcurrencyLimit.value ? concurrencyLimit.value : '',
      updateWeight.value ? weight.value : '1',
      updateRpmLimit.value ? rpmLimit.value : '',
    )
    if (updateProxy.value && proxyMode.value === 'proxy' && !proxyId.value.trim()) {
      toast.warning('请选择代理')
      return
    }
    if (!scheduling.valid) {
      toast.warning(scheduling.message)
      return
    }

    await saveAction.run(async () => {
      const accountIds = editingAccounts.map(account => account.id)
      const payload: Parameters<typeof batchUpdateAccounts>[0] = {
        accountIds,
      }
      if (updateCustomName.value)
        payload.customName = normalizeAccountName(customName.value)
      if (updatePurchaseCost.value || updateSalePrice.value) {
        payload.purchaseCost = purchaseCostPatch(
          updatePurchaseCost.value ? purchaseAmount.value : undefined,
          updatePurchaseCost.value ? purchaseCycleStart.value : '',
          updateSalePrice.value ? salePrice.value : undefined,
        )
      }
      if (updateEnabled.value)
        payload.enabled = schedulingEnabled.value
      if (updateConcurrencyLimit.value)
        payload.concurrencyLimit = scheduling.values.concurrencyLimit
      if (updateRpmLimit.value)
        payload.rpmLimit = scheduling.values.rpmLimit
      if (updateWeight.value)
        payload.weight = scheduling.values.weight
      if (updateModelAccess.value && modelAccess.value)
        payload.modelAccess = { ...modelAccess.value, models: [...modelAccess.value.models] }
      if (updateGroups.value)
        payload.groupIds = [...new Set(selectedGroupIds.value)]
      if (requestProxyAvailable.value && credentialProxyId.value !== undefined)
        payload.credentialProxyId = credentialProxyId.value
      if (updateProxy.value) {
        const mode = proxyMode.value
        const hasOpenai = editingAccounts.some(account => account.provider === 'openai')
        const commonMode = mode === 'direct' || mode === 'proxy'
        Object.assign(payload, accountEgressPatch({ proxyMode: mode, proxyId: proxyId.value, egressMode: egressMode.value }, requestProxyAvailable.value || (hasOpenai && commonMode)))
      }
      await batchUpdateAccounts(payload)
      showBatchEditModal.value = false
      const remaining = new Set(options.selectedIds.value)
      for (const id of accountIds)
        remaining.delete(id)
      options.selectedIds.value = remaining
      toast.success(`已更新 ${accountIds.length} 个账号`)
      void Promise.all([options.reloadAccounts(), options.reloadGroups()]).catch(() => undefined)
    }, { onError: () => void options.reloadAccounts({ silent: true }) })
  }

  function clear() {
    if (showBatchEditModal.value)
      return
    editingAccounts = []
    editingCount.value = 0
    provider.value = undefined
    customName.value = ''
    schedulingEnabled.value = true
    requestProxyAvailable.value = false
    requestProxySource.value = 'account'
    egressMode.value = 'fixed_ipv6_reuse'
    proxyMode.value = 'preserve'
    proxyId.value = ''
    concurrencyLimit.value = ''
    rpmLimit.value = ''
    weight.value = '1'
    modelAccess.value = undefined
    catalogAccount.value = undefined
    selectedGroupIds.value = []
    resetUpdateSelection()
  }

  return {
    purchaseAmount,
    salePrice,
    updateSalePrice,
    purchaseCycleStart,
    updatePurchaseCost,
    customName,
    updateCustomName,
    showBatchEditModal,
    editingCount,
    clear,
    requestProxyAvailable,
    schedulingEnabled,
    requestProxySource,
    concurrencyLimit,
    rpmLimit,
    weight,
    modelAccess,
    updateModelAccess,
    catalogAccount,
    provider,
    proxyMode,
    proxyId,
    credentialProxyId,
    selectedGroupIds,
    updateEnabled,
    updateConcurrencyLimit,
    updateRpmLimit,
    updateWeight,
    updateGroups,
    updateProxy,
    egressMode,
    hasUpdates,
    saving,
    open,
    save,
  }
}

function sharedLimit(accounts: AccountRow[], field: 'concurrencyLimit' | 'rpmLimit') {
  const first = accounts[0]?.[field] ?? null
  return accounts.every(account => (account[field] ?? null) === first)
    ? concurrencyLimitInput(first)
    : ''
}

function sharedWeight(accounts: AccountRow[]) {
  const first = accounts[0]?.weight ?? 1
  return accounts.every(account => account.weight === first) ? String(first) : '1'
}

function sharedGroupIds(accounts: AccountRow[]) {
  const [first, ...rest] = accounts
  if (!first)
    return []

  const shared = new Set(first.groups.map(group => group.id))
  for (const account of rest) {
    const current = new Set(account.groups.map(group => group.id))
    for (const groupId of shared) {
      if (!current.has(groupId))
        shared.delete(groupId)
    }
  }
  return [...shared]
}
