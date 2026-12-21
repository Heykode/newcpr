import type { Ref } from 'vue'
import type { useAccountsQuery } from './useAccountsQuery'
import type { AccountImportTask, getAccounts } from '@/api'
import type { RequestOptions } from '@/api/request'
import dayjs from 'dayjs'
import { chunk } from 'es-toolkit'
import { computed, onScopeDispose, ref, shallowReactive, watch } from 'vue'
import {
  batchUpdateAccounts,
  deleteAccounts,
  exportAccounts,
  getAccountModelCatalog,
  MAX_ACCOUNT_BATCH_UPDATE,
  MAX_ACCOUNT_DELETE_EXPORT,
  recoverAccount,
  refreshAccount,
  refreshAccountQuota,
} from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { useDownload } from '@/composables/useDownload'
import { useIdSet } from '@/composables/useIdSet'
import { t } from '@/i18n'
import { errorMessage, withMinimumDuration } from '@/utils/async'

import { useAccountOnboarding } from './useAccountOnboarding'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]

export function useAccountMutations(options: {
  accounts: Ref<AccountRow[]>
  selectedIds: Ref<Set<string>>
  selectedAccountsById: ReadonlyMap<string, AccountRow>
  getSelectedAccounts: () => AccountRow[]
  reload: (options?: RequestOptions) => Promise<unknown>
  refreshScheduling: ReturnType<typeof useAccountsQuery>['refreshScheduling']
  replaceAccount: (account: AccountRow, options?: { authoritative?: boolean, previous?: AccountRow }) => Promise<boolean>
  onImportTaskCreated: (task: AccountImportTask) => void
}) {
  const loadAccounts = options.reload
  const { downloadJson } = useDownload()
  let downloadQueue = Promise.resolve()
  const onboarding = useAccountOnboarding({
    reload: loadAccounts,
    onImportTaskCreated: options.onImportTaskCreated,
  })
  const { selectedAccountsById, getSelectedAccounts } = options
  const showDeleteModal = ref(false)
  const deletingCount = ref(0)
  const deleteRelogin = ref(false)
  const batchDeleteRelogin = ref(false)
  watch(showDeleteModal, (open) => {
    if (open)
      batchDeleteRelogin.value = false
  }, { flush: 'sync' })
  const showSingleDeleteModal = ref(false)
  const showExportModal = ref(false)
  const pendingDeleteAccount = ref<AccountRow | null>(null)
  const recoveringAccounts = useIdSet<string>()
  const refreshingAccounts = useIdSet<string>()
  const refreshingQuotaAccounts = useIdSet<string>()
  const deletingAccountAction = useAsyncAction()
  const batchDeletingAction = useAsyncAction()
  const exportingAccountsAction = useAsyncAction()
  const exportingModelCatalogs = useIdSet<string>()
  const catalogDownloads = new Map<string, AbortController>()
  let disposed = false
  onScopeDispose(() => {
    disposed = true
    for (const controller of catalogDownloads.values())
      controller.abort()
    catalogDownloads.clear()
  })
  const togglingAccountIds = shallowReactive(new Set<string>())
  const schedulingSelected = computed(() => [...togglingAccountIds].some(id => options.selectedIds.value.has(id)))
  const recoveringAccountIds = recoveringAccounts.ids
  const refreshingAccountIds = refreshingAccounts.ids
  const refreshingQuotaAccountIds = refreshingQuotaAccounts.ids
  const deletingAccount = deletingAccountAction.loading
  const batchDeleting = batchDeletingAction.loading
  const exportingAccounts = exportingAccountsAction.loading

  watch([showDeleteModal, batchDeleting, () => options.selectedIds.value.size], ([open, busy, count]) => {
    if (open && !busy)
      deletingCount.value = count
  }, { flush: 'sync' })

  function removeFromSelection(ids: string[]) {
    const remaining = new Set(options.selectedIds.value)
    for (const id of ids)
      remaining.delete(id)
    options.selectedIds.value = remaining
  }

  function requestDeleteAccount(account: AccountRow) {
    deleteRelogin.value = false
    pendingDeleteAccount.value = account
    showSingleDeleteModal.value = true
  }

  async function handleDelete() {
    const account = pendingDeleteAccount.value
    if (deletingAccount.value || !account)
      return

    await deletingAccountAction.run(
      async () => {
        await deleteAccountBatch([account], deleteRelogin.value)
        removeFromSelection([account.id])
        showSingleDeleteModal.value = false
        toast.success('账号已删除')
        void loadAccounts().catch(() => undefined)
      },
    )
  }

  async function handleBatchDelete() {
    if (!showDeleteModal.value || batchDeleting.value || options.selectedIds.value.size === 0)
      return

    const removeRelogin = batchDeleteRelogin.value
    let deletedCount = 0
    await batchDeletingAction.run(
      async () => {
        const selected = getSelectedAccounts()
        for (const accounts of accountDeletionGroups(selected)) {
          if (disposed)
            return
          await deleteAccountBatch(accounts, removeRelogin, { silent: true })
          if (disposed)
            return
          deletedCount += accounts.length
          removeFromSelection(accounts.map(account => account.id))
        }
        showDeleteModal.value = false
        toast.success(`已删除 ${deletedCount} 个账号`)
        void loadAccounts().catch(() => undefined)
      },
      {
        errorText: false,
        onError: (error) => {
          if (disposed)
            return
          void loadAccounts({ silent: true }).catch(() => undefined)
          toast.error(
            deletedCount > 0
              ? `已删除 ${deletedCount} 个账号，后续操作已停止，请核对剩余账号：${errorMessage(error, '操作失败')}`
              : errorMessage(error, '批量删除失败'),
          )
        },
      },
    )
  }

  async function handleExportAccounts() {
    if (exportingAccounts.value)
      return
    const selected = [...options.selectedIds.value]
    if (selected.length === 0) {
      toast.warning('请选择要导出的账号')
      return
    }
    if (!canExportSelection(selected))
      return
    showExportModal.value = true
  }

  function canExportSelection(ids: string[]) {
    if (ids.length > MAX_ACCOUNT_DELETE_EXPORT) {
      toast.warning(t('accounts.actions.exportLimit', { count: MAX_ACCOUNT_DELETE_EXPORT }))
      return false
    }
    for (const id of ids) {
      const account = selectedAccountsById.get(id)
      if (!account || !account.capabilities?.credentialExport) {
        toast.warning(t(account ? 'accounts.actions.exportUnsupported' : 'accounts.actions.staleSelection'))
        return false
      }
    }
    return ids.length > 0
  }

  async function confirmExportAccounts() {
    if (!showExportModal.value || exportingAccounts.value || !options.selectedIds.value.size)
      return
    const selected = [...options.selectedIds.value]
    if (!canExportSelection(selected))
      return
    await exportingAccountsAction.run(
      async () => {
        const payload = await exportAccounts({
          accountIds: selected.join(','),
          confirm: 'export_sensitive_accounts',
        })
        const fileName = payload?.fileName && /^cpr-accounts-\d{4}-\d{2}-\d{2}\.json$/.test(payload.fileName)
          ? payload.fileName
          : `cpr-accounts-selected-${selected.length}-${dayjs().format('YYYY-MM-DD')}.json`
        await queueDownloadJson(payload, fileName)
        toast.success(`已导出 ${selected.length} 个账号`)
        showExportModal.value = false
      },
      { errorText: '导出失败' },
    )
  }

  async function handleRefresh(accountId: string) {
    await refreshingAccounts.run(accountId, async () => {
      try {
        const result = await withMinimumDuration(() =>
          refreshAccount({
            accountId,
          }),
        )
        await loadAccounts()
        if (result.result === 'skipped') {
          toast.warning(result.error || 'Token 正在刷新中')
          return
        }
        if (result.result === 'failed') {
          toast.error(result.error || '刷新失败')
          return
        }
        toast.success('Token 已刷新')
      }
      catch {}
    })
  }

  async function handleExportModelCatalog(account: AccountRow) {
    if (account.provider !== 'openai')
      return
    const accountId = account.id
    await exportingModelCatalogs.run(accountId, async () => {
      const controller = new AbortController()
      catalogDownloads.set(accountId, controller)
      try {
        const result = await getAccountModelCatalog(
          { accountId },
          { silent: true, signal: controller.signal },
        )
        if (controller.signal.aborted)
          return
        const safeId = accountId.replace(/[^\w-]/g, '-')
        await queueDownloadJson(result.catalog, `cpr-model-catalog-${safeId}.json`, controller.signal)
        if (!controller.signal.aborted)
          toast.success(`已导出 ${result.modelCount} 个模型的原生目录`)
      }
      catch (error) {
        if (!controller.signal.aborted)
          toast.error(errorMessage(error, '模型目录导出失败'))
      }
      finally {
        catalogDownloads.delete(accountId)
      }
    })
  }

  function queueDownloadJson(payload: unknown, fileName: string, signal?: AbortSignal) {
    // The shared downloader owns one object URL, so only file delivery is serialized.
    const pending = downloadQueue.then(async () => {
      if (!signal?.aborted)
        await downloadJson(payload, fileName)
    })
    downloadQueue = pending.catch(() => undefined)
    return pending
  }

  async function handleRefreshQuota(accountId: string) {
    await refreshingQuotaAccounts.run(accountId, async () => {
      try {
        const previous = options.accounts.value.find(account => account.id === accountId)
        if (!previous?.capabilities?.quotaRefresh)
          return
        const result = await withMinimumDuration(() => refreshAccountQuota({ accountId }))
        const remainsVisible = await options.replaceAccount(result.account, { authoritative: true, previous })
        if (!remainsVisible)
          removeFromSelection([accountId])
        toast.success('额度已刷新')
      }
      catch {}
    })
  }

  async function handleToggleEnabled(target: AccountRow | 'selected', enabled: boolean) {
    if (batchDeleting.value || deletingAccount.value || (target !== 'selected' && target.enabled && target.status === 'error'))
      return
    const accountIds = target === 'selected' ? [...options.selectedIds.value] : [target.id]
    if (!accountIds.length || accountIds.length > MAX_ACCOUNT_BATCH_UPDATE || accountIds.some(id => togglingAccountIds.has(id)))
      return
    for (const id of accountIds)
      togglingAccountIds.add(id)
    try {
      await batchUpdateAccounts({ accountIds, enabled })
      if (disposed)
        return
      if (target === 'selected')
        removeFromSelection(accountIds)
      const refreshed = await options.refreshScheduling(accountIds, enabled)
      if (disposed)
        return
      if (refreshed === 'failed') {
        toast.warning(t('accounts.actions.schedulingRefreshFailed'))
        return
      }
      if (target !== 'selected' && refreshed === 'filtered')
        removeFromSelection(accountIds)
      toast.success(t(enabled ? 'accounts.actions.schedulingIsEnabled' : 'accounts.actions.schedulingIsDisabled', { count: accountIds.length }))
    }
    catch {}
    finally {
      for (const id of accountIds)
        togglingAccountIds.delete(id)
    }
  }

  async function handleRecover(accountId: string) {
    await recoveringAccounts.run(accountId, async () => {
      try {
        const previous = options.accounts.value.find(account => account.id === accountId)
        const result = await withMinimumDuration(() => recoverAccount({ accountId }))
        const remainsVisible = await options.replaceAccount(result.account, { authoritative: true, previous })
        if (!remainsVisible)
          removeFromSelection([accountId])
        toast.success('账号状态已恢复')
      }
      catch {}
    })
  }

  async function deleteAccountBatch(accounts: AccountRow[], removeRelogin: boolean, options?: RequestOptions) {
    const account = accounts[0]
    if (!account)
      return
    const payload = {
      provider: account.provider,
      deleteRelogin: removeRelogin,
      accountIds: accounts.map(account => account.id),
    }
    const result = await deleteAccounts(payload, options)
    const confirmed = new Set(Array.isArray(result?.accountIds) ? result.accountIds : [])
    if (result?.deletedCount !== accounts.length || result.accountIds?.length !== accounts.length
      || payload.accountIds.some(id => !confirmed.has(id))) {
      throw new Error(t('accounts.actions.deletionResultUnknown'))
    }
  }

  function* accountDeletionGroups(accounts: AccountRow[]) {
    const groups = new Map<string, AccountRow[]>()
    for (const account of accounts) {
      const key = account.provider
      const group = groups.get(key)
      if (group)
        group.push(account)
      else
        groups.set(key, [account])
    }
    for (const group of groups.values())
      yield* chunk(group, MAX_ACCOUNT_DELETE_EXPORT)
  }

  return {
    ...onboarding,
    showDeleteModal,
    deleteRelogin,
    batchDeleteRelogin,
    deletingCount,
    showSingleDeleteModal,
    showExportModal,
    pendingDeleteAccount,
    recoveringAccountIds,
    refreshingAccountIds,
    refreshingQuotaAccountIds,
    deletingAccount,
    batchDeleting,
    exportingAccounts,
    exportingModelCatalogIds: exportingModelCatalogs.ids,
    togglingAccountIds,
    schedulingSelected,
    requestDeleteAccount,
    handleDelete,
    handleBatchDelete,
    handleExportAccounts,
    confirmExportAccounts,
    handleExportModelCatalog,
    handleRecover,
    handleRefresh,
    handleRefreshQuota,
    handleToggleEnabled,
  }
}
