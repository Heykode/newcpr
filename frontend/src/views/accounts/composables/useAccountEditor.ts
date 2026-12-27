import type { Ref } from 'vue'
import type { AccountConnection, AccountModelAccess, getAccounts } from '@/api'
import type { AccountEgressDraft, AccountEgressReadState } from '@/utils/account-egress'
import { onScopeDispose, ref, shallowRef, watch } from 'vue'

import { updateAccount } from '@/api'
import { getIpv6Egress } from '@/api/modules/ipv6-egress'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { accountEgressFromAccount, accountEgressPatch, sameAccountEgress } from '@/utils/account-egress'
import { normalizeAccountName } from '@/utils/account-name'
import { accountModelAccessError } from '../utils/modelAccess'
import { purchaseCostPatch, trimAmount } from '../utils/purchaseCost'
import { concurrencyLimitInput, parseAccountSchedulingForm } from '../utils/schedulingForm'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]

export function useAccountEditor(options: {
  credentialEgress?: boolean
  accounts: Ref<AccountRow[]>
  reloadAccounts: () => Promise<unknown>
  reloadGroups: () => Promise<unknown>
}) {
  const showEditModal = shallowRef(false)
  const editingAccountId = shallowRef<string | null>(null)
  const platformIcon = shallowRef<string>()
  let initialPlatformIcon: string | undefined
  const selectedTransport = shallowRef<AccountConnection['transport'] | ''>('')
  let initialConnection: AccountConnection | undefined
  const customName = shallowRef('')
  const purchaseAmount = shallowRef('')
  const salePrice = shallowRef('')
  let initialSalePrice = ''
  const purchaseCycleStart = shallowRef('')
  let initialPurchase = ''
  let initialCustomName = ''
  const schedulingEnabled = shallowRef(true)
  const requestProxySource = shallowRef<import('@/utils/request-proxy-source').RequestProxySource>('account')
  const concurrencyLimit = shallowRef('')
  const rpmLimit = shallowRef('')
  const weight = shallowRef('1')
  const modelAccess = ref<AccountModelAccess | undefined>()
  let initialModelAccess = ''
  const proxyMode = shallowRef('')
  const proxyId = shallowRef('')
  const credentialProxyId = shallowRef<string | null>(null)
  const egressMode = shallowRef('fixed_ipv6_reuse')
  const egressReadState = shallowRef<AccountEgressReadState>({ loading: false, error: false })
  let initialEgress: AccountEgressDraft | undefined
  let egressController: AbortController | undefined
  const selectedGroupIds = ref<string[]>([])
  const saveAction = useAsyncAction()
  const saving = saveAction.loading
  const editingAccount = shallowRef<AccountRow | null>(null)

  function applyInitialEgress(draft: AccountEgressDraft | undefined) {
    initialEgress = draft
    proxyMode.value = draft?.proxyMode ?? ''
    proxyId.value = draft?.proxyId ?? ''
    egressMode.value = draft?.egressMode ?? 'fixed_ipv6_reuse'
  }

  async function loadEgress(account: AccountRow) {
    egressController?.abort()
    applyInitialEgress(accountEgressFromAccount(account))
    egressReadState.value = { loading: account.provider === 'openai', error: false }
    if (account.provider !== 'openai')
      return
    const owner = new AbortController()
    egressController = owner
    try {
      const config = await getIpv6Egress({ silent: true, signal: owner.signal })
      if (owner.signal.aborted || !showEditModal.value || editingAccountId.value !== account.id)
        return
      const draft = accountEgressFromAccount(account, config)
      egressReadState.value = { config, loading: false, error: !draft }
      if (!initialEgress && proxyMode.value === '')
        applyInitialEgress(draft)
    }
    catch {
      if (!owner.signal.aborted)
        egressReadState.value = { loading: false, error: true }
    }
  }

  watch(showEditModal, (open) => {
    if (!open)
      egressController?.abort()
  }, { flush: 'sync' })
  onScopeDispose(() => egressController?.abort())

  function open(account: AccountRow) {
    purchaseAmount.value = trimAmount(account.purchaseCost?.amountCny ?? '')
    salePrice.value = trimAmount(account.purchaseCost?.salePriceCnyPerUsd ?? '')
    initialSalePrice = salePrice.value
    purchaseCycleStart.value = account.purchaseCost?.cycleAnchor ?? ''
    initialPurchase = JSON.stringify([purchaseAmount.value, purchaseCycleStart.value])
    editingAccountId.value = account.id
    initialConnection = account.provider === 'openai' && account.authenticationKind === 'oauth'
      && account.connection && ['http', 'prefer_websocket'].includes(account.connection.transport)
      && Number.isSafeInteger(account.connection.credentialRevision)
      ? { ...account.connection }
      : undefined
    selectedTransport.value = initialConnection?.transport ?? ''
    editingAccount.value = { ...account, connection: initialConnection }
    credentialProxyId.value = account.credentialProxyId ?? null
    platformIcon.value = account.platformIcon ?? undefined
    initialPlatformIcon = platformIcon.value
    customName.value = account.customName ?? ''
    initialCustomName = customName.value
    schedulingEnabled.value = account.enabled
    requestProxySource.value = account.requestProxySource ?? 'account'
    concurrencyLimit.value = concurrencyLimitInput(account.concurrencyLimit)
    rpmLimit.value = concurrencyLimitInput(account.rpmLimit ?? null)
    weight.value = String(account.weight)
    modelAccess.value = account.modelAccess
      ? { ...account.modelAccess, models: [...account.modelAccess.models] }
      : { mode: 'all', models: [] }
    initialModelAccess = JSON.stringify(modelAccess.value)
    selectedGroupIds.value = account.groups.map(group => group.id)
    showEditModal.value = true
    void loadEgress({ ...account })
  }

  async function save() {
    const accountId = editingAccountId.value
    if (!accountId || saving.value)
      return
    const modelError = accountModelAccessError(modelAccess.value)
    if (modelError) {
      toast.warning(modelError)
      return
    }
    const scheduling = parseAccountSchedulingForm(concurrencyLimit.value, weight.value, rpmLimit.value)
    if (!scheduling.valid) {
      toast.warning(scheduling.message)
      return
    }

    await saveAction.run(async () => {
      const egress = { proxyMode: proxyMode.value, proxyId: proxyId.value, egressMode: egressMode.value }
      if (!initialEgress && egress.proxyMode !== '')
        throw new Error('出口配置尚未读取成功，请关闭后重新打开编辑')
      const payload: Parameters<typeof updateAccount>[0] = {
        accountId,
        ...(options.credentialEgress && editingAccount.value?.provider === 'openai' && credentialProxyId.value !== (editingAccount.value.credentialProxyId ?? null) ? { credentialProxyId: credentialProxyId.value } : {}),
        ...(initialEgress && !sameAccountEgress(initialEgress, egress)
          ? accountEgressPatch(egress, editingAccount.value?.provider === 'openai')
          : {}),
        enabled: schedulingEnabled.value,
        concurrencyLimit: scheduling.values.concurrencyLimit,
        rpmLimit: scheduling.values.rpmLimit,
        weight: scheduling.values.weight,
        groupIds: [...new Set(selectedGroupIds.value)],
      }
      if (initialConnection && selectedTransport.value && initialConnection.transport !== selectedTransport.value)
        payload.connection = { ...initialConnection, transport: selectedTransport.value }
      if (platformIcon.value !== initialPlatformIcon)
        payload.platformIcon = platformIcon.value ?? ''
      const name = normalizeAccountName(customName.value)
      const costChanged = JSON.stringify([purchaseAmount.value, purchaseCycleStart.value]) !== initialPurchase
      const saleChanged = salePrice.value !== initialSalePrice
      if (costChanged || saleChanged) {
        payload.purchaseCost = purchaseCostPatch(
          costChanged ? purchaseAmount.value : undefined,
          costChanged ? purchaseCycleStart.value : '',
          saleChanged ? salePrice.value : undefined,
        )
      }
      if (name !== normalizeAccountName(initialCustomName))
        payload.customName = name
      if (modelAccess.value && JSON.stringify(modelAccess.value) !== initialModelAccess)
        payload.modelAccess = { ...modelAccess.value, models: [...modelAccess.value.models] }
      await updateAccount(payload)
      showEditModal.value = false
      toast.success('账号已更新')
      void Promise.all([options.reloadAccounts(), options.reloadGroups()]).catch(() => undefined)
    })
  }

  function clear() {
    if (showEditModal.value)
      return
    editingAccountId.value = null
    editingAccount.value = null
    initialConnection = undefined
    selectedTransport.value = ''
    purchaseAmount.value = ''
    salePrice.value = ''
    initialSalePrice = ''
    purchaseCycleStart.value = ''
    initialPurchase = ''
    platformIcon.value = undefined
    initialPlatformIcon = undefined
    customName.value = ''
    initialCustomName = ''
    applyInitialEgress(undefined)
    egressReadState.value = { loading: false, error: false }
    schedulingEnabled.value = true
    requestProxySource.value = 'account'
    concurrencyLimit.value = ''
    rpmLimit.value = ''
    weight.value = '1'
    modelAccess.value = undefined
    initialModelAccess = ''
    selectedGroupIds.value = []
  }

  return {
    purchaseAmount,
    salePrice,
    purchaseCycleStart,
    platformIcon,
    customName,
    showEditModal,
    editingAccount,
    selectedTransport,
    schedulingEnabled,
    requestProxySource,
    concurrencyLimit,
    rpmLimit,
    weight,
    modelAccess,
    proxyMode,
    proxyId,
    credentialProxyId,
    egressMode,
    egressReadState,
    selectedGroupIds,
    saving,
    open,
    save,
    clear,
  }
}
