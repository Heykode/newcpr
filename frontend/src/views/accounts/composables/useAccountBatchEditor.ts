import type { Ref } from 'vue'
import type { Account, AccountModelAccess, getAccounts } from '@/api'
import type { RequestOptions } from '@/api/request'
import { computed, ref, shallowRef, watch } from 'vue'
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
  accounts: Ref<AccountRow[]>
  selectedIds: Ref<Set<string>>
  reloadAccounts: (options?: RequestOptions) => Promise<unknown>
  reloadGroups: () => Promise<unknown>
}) {
  const selectedAccountsById = new Map<string, AccountRow>()
  const showBatchEditModal = shallowRef(false)
  const editingCount = shallowRef(0)
  const customName = shallowRef('')
  const purchaseAmount = shallowRef('')
  const purchaseCycleStart = shallowRef('')
  const updatePurchaseCost = ref(false)
  const updateCustomName = ref(false)
  const requestProxyAvailable = shallowRef(false)
  const schedulingEnabled = shallowRef(true)
  const requestProxySource = shallowRef<import('@/utils/request-proxy-source').RequestProxySource>('account')
  const concurrencyLimit = shallowRef('')
  const weight = shallowRef('1')
  const modelAccess = ref<AccountModelAccess | undefined>()
  const updateModelAccess = ref(false)
  const provider = shallowRef<string>()
  const catalogAccount = shallowRef<Pick<Account, 'id' | 'provider'>>()
  const proxyMode = shallowRef('preserve')
  const proxyId = shallowRef('')
  const selectedGroupIds = ref<string[]>([])
  const updateEnabled = ref(false)
  const updateConcurrencyLimit = ref(false)
  const updateWeight = ref(false)
  const updateGroups = ref(false)
  const updateProxy = ref(false)
  const egressMode = shallowRef('fixed_ipv6_reuse')
  const hasUpdates = computed(() =>
    updateCustomName.value
    || updatePurchaseCost.value
    || updateEnabled.value
    || updateConcurrencyLimit.value
    || updateWeight.value
    || updateModelAccess.value
    || updateGroups.value
    || (updateProxy.value && proxyMode.value !== 'preserve'),
  )
  const saveAction = useAsyncAction()
  const saving = saveAction.loading

  function resetUpdateSelection() {
    updatePurchaseCost.value = false
    purchaseAmount.value = ''
    purchaseCycleStart.value = ''
    updateCustomName.value = false
    updateEnabled.value = false
    updateConcurrencyLimit.value = false
    updateWeight.value = false
    updateModelAccess.value = false
    updateGroups.value = false
    updateProxy.value = false
  }

  function open() {
    const accounts = selectedAccounts()
    if (accounts.length === 0)
      return
    editingCount.value = accounts.length
    const firstName = accounts[0]?.customName ?? ''
    customName.value = accounts.every(account => (account.customName ?? '') === firstName) ? firstName : ''

    schedulingEnabled.value = accounts.every(account => account.enabled)
    requestProxyAvailable.value = accounts.every(account => account.provider === 'openai')
    egressMode.value = 'fixed_ipv6_reuse'
    requestProxySource.value = accounts[0]?.requestProxySource ?? 'account'
    proxyMode.value = 'preserve'
    proxyId.value = ''
    concurrencyLimit.value = sharedConcurrencyLimit(accounts)
    weight.value = sharedWeight(accounts)
    modelAccess.value = { mode: 'all', models: [] }
    provider.value = accounts.every(account => account.provider === accounts[0]?.provider) ? accounts[0]?.provider : undefined
    catalogAccount.value = accounts[0]
    selectedGroupIds.value = sharedGroupIds(accounts)
    resetUpdateSelection()
    showBatchEditModal.value = true
  }

  async function save() {
    if (saving.value || options.selectedIds.value.size === 0)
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
      const accountIds = selectedAccounts().map(account => account.id)
      const payload: Parameters<typeof batchUpdateAccounts>[0] = {
        accountIds,
      }
      if (updateCustomName.value)
        payload.customName = normalizeAccountName(customName.value)
      if (updatePurchaseCost.value)
        payload.purchaseCost = purchaseCostPatch(purchaseAmount.value, purchaseCycleStart.value)
      if (updateEnabled.value)
        payload.enabled = schedulingEnabled.value
      if (updateConcurrencyLimit.value)
        payload.concurrencyLimit = scheduling.values.concurrencyLimit
      if (updateWeight.value)
        payload.weight = scheduling.values.weight
      if (updateModelAccess.value && modelAccess.value)
        payload.modelAccess = { ...modelAccess.value, models: [...modelAccess.value.models] }
      if (updateGroups.value)
        payload.groupIds = [...new Set(selectedGroupIds.value)]
      if (updateProxy.value) {
        const mode = proxyMode.value
        const hasOpenai = selectedAccounts().some(account => account.provider === 'openai')
        const commonMode = mode === 'direct' || mode === 'proxy'
        Object.assign(payload, accountEgressPatch({ proxyMode: mode, proxyId: proxyId.value, egressMode: egressMode.value }, requestProxyAvailable.value || (hasOpenai && commonMode)))
      }
      await batchUpdateAccounts(payload)
      showBatchEditModal.value = false
      options.selectedIds.value = new Set()
      toast.success(`已更新 ${accountIds.length} 个账号`)
      void Promise.all([options.reloadAccounts(), options.reloadGroups()]).catch(() => undefined)
    }, { onError: () => void options.reloadAccounts({ silent: true }) })
  }

  function selectedAccounts() {
    return [...options.selectedIds.value].map((accountId) => {
      const account = selectedAccountsById.get(accountId)
      if (!account)
        throw new Error(t('accounts.batchEdit.staleAccount', { accountId }))
      return account
    })
  }

  watch(
    [options.accounts, options.selectedIds],
    ([accounts, selectedIds]) => {
      for (const account of accounts) {
        if (selectedIds.has(account.id))
          selectedAccountsById.set(account.id, account)
      }
      for (const accountId of selectedAccountsById.keys()) {
        if (!selectedIds.has(accountId))
          selectedAccountsById.delete(accountId)
      }
    },
    { immediate: true, flush: 'sync' },
  )

  function clear() {
    if (showBatchEditModal.value)
      return
    editingCount.value = 0
    customName.value = ''
    schedulingEnabled.value = true
    requestProxyAvailable.value = false
    requestProxySource.value = 'account'
    egressMode.value = 'fixed_ipv6_reuse'
    proxyMode.value = 'preserve'
    proxyId.value = ''
    concurrencyLimit.value = ''
    weight.value = '1'
    modelAccess.value = undefined
    catalogAccount.value = undefined
    selectedGroupIds.value = []
    resetUpdateSelection()
  }

  return {
    purchaseAmount,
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
    weight,
    modelAccess,
    updateModelAccess,
    catalogAccount,
    provider,
    proxyMode,
    proxyId,
    selectedGroupIds,
    updateEnabled,
    updateConcurrencyLimit,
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

function sharedConcurrencyLimit(accounts: AccountRow[]) {
  const first = accounts[0]?.concurrencyLimit ?? null
  return accounts.every(account => account.concurrencyLimit === first)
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
