import type { OutboundProxyRecord } from '@/api'
import { computed, shallowRef, watch } from 'vue'
import { batchUpdateAccounts, getAccounts, MAX_ACCOUNT_BATCH_UPDATE } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { usePageSelection } from '@/composables/usePageSelection'
import { t } from '@/i18n'
import { useProxySearch } from './useProxySearch'

export function useProxyAccountAssignment(options: {
  isOpen: () => boolean
  proxy: () => OutboundProxyRecord | null
  onAssigned: () => void
}) {
  const search = shallowRef('')
  const action = useAsyncAction()
  const query = usePagedQuery({
    initialPageSize: 20,
    load: (pagination, requestOptions) => getAccounts({
      ...pagination,
      search: search.value.trim() || undefined,
    }, requestOptions),
  })
  const { resetSearch, searchPending } = useProxySearch(search, () => {
    if (options.isOpen() && options.proxy())
      void query.reloadFromStart()
  }, () => query.invalidate({ resetLoading: options.isOpen() }))
  const loading = computed(() => searchPending.value || query.loading.value)
  const blocked = computed(() => !options.isOpen() || !options.proxy() || loading.value || action.loading.value)
  const selectableAccounts = computed(() => query.items.value.filter(account => account.outboundProxyId !== options.proxy()?.id))
  const selection = usePageSelection(selectableAccounts)
  const tooManySelected = computed(() => selection.selectedIds.value.size > MAX_ACCOUNT_BATCH_UPDATE)
  const pagination = computed(() => ({
    currentPage: query.page.value,
    pageSize: query.pageSize.value,
    total: query.total.value,
  }))

  function setPage(page: number) {
    if (!blocked.value)
      void query.execute({ page })
  }

  function setPageSize(pageSize: number) {
    if (!blocked.value)
      void query.execute({ page: 1, pageSize })
  }

  function toggleSelection(id: string) {
    if (!blocked.value && selectableAccounts.value.some(account => account.id === id))
      selection.toggleSelection(id)
  }

  function toggleAll() {
    if (!blocked.value)
      selection.toggleAll()
  }

  async function assign() {
    const proxy = options.proxy()
    const accountIds = [...selection.selectedIds.value]
    if (blocked.value || query.error.value || !proxy?.enabled || !accountIds.length || tooManySelected.value)
      return false
    return await action.run(async () => {
      // 只写代理字段，保留账号的凭据、分组与调度设置
      const result = await batchUpdateAccounts({ accountIds, outboundProxyId: proxy.id })
      options.onAssigned()
      toast.success(t('proxies.assignment.assigned', { count: result.accountIds.length, name: proxy.name }))
      return options.isOpen() && options.proxy()?.id === proxy.id
    }) ?? false
  }

  watch([
    options.isOpen,
    () => options.proxy()?.id,
  ], () => {
    query.invalidate({
      resetLoading: options.isOpen(),
    })
    selection.selectedIds.value = new Set()
    resetSearch()
    if (!options.isOpen())
      return
    if (options.proxy())
      void query.reloadFromStart()
  }, { immediate: true, flush: 'sync' })

  return {
    accounts: query.items,
    loading,
    error: query.error,
    search,
    pagination,
    setPage,
    setPageSize,
    ...selection,
    toggleSelection,
    toggleAll,
    tooManySelected,
    maximumAccounts: MAX_ACCOUNT_BATCH_UPDATE,
    assigning: action.loading,
    assign,
  }
}
