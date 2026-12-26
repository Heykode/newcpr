import { computed, shallowRef, watch } from 'vue'
import { getProxyAccounts, removeProxyAccount } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { useProxySearch } from './useProxySearch'

export function useProxyAccounts(options: {
  isOpen: () => boolean
  proxyId: () => string | undefined
  onRemoved: () => void
}) {
  const search = shallowRef('')
  const removeAction = useAsyncAction()
  const query = usePagedQuery({
    initialPageSize: 20,
    load: (pagination, requestOptions) => getProxyAccounts({
      ...pagination,
      proxyId: options.proxyId() ?? '',
      search: search.value.trim() || undefined,
    }, requestOptions),
  })
  const { resetSearch, searchPending } = useProxySearch(search, () => {
    if (options.isOpen() && options.proxyId())
      void query.reloadFromStart()
  }, () => query.invalidate({ resetLoading: options.isOpen() }))
  const loading = computed(() => searchPending.value || query.loading.value)
  const blocked = computed(() => !options.isOpen() || !options.proxyId() || loading.value || removeAction.loading.value)
  const pagination = computed(() => ({
    currentPage: query.page.value,
    pageSize: query.pageSize.value,
    total: query.total.value,
  }))

  function setPage(page: number) {
    if (!blocked.value)
      void query.execute({ page })
  }

  function setPageSize(size: number) {
    if (!blocked.value)
      void query.execute({ page: 1, pageSize: size })
  }

  async function removeAccount(accountId: string) {
    const proxyId = options.proxyId()
    if (!proxyId || blocked.value || !query.items.value.some(account => account.id === accountId && account.businessBound !== false))
      return false
    return await removeAction.run(async () => {
      await removeProxyAccount({ proxyId, accountId })
      options.onRemoved()
      toast.success('业务绑定已解除，独立维护绑定保持不变')
      if (options.isOpen() && options.proxyId() === proxyId) {
        query.invalidate()
        // A shared business route can remove several rows, or none for dual bindings.
        await query.execute()
      }
      return true
    }) ?? false
  }

  watch([options.isOpen, options.proxyId], () => {
    // 关闭或切换代理后丢弃旧请求，避免上一条代理的账号覆盖新列表。
    query.invalidate({ resetLoading: options.isOpen() })
    resetSearch()
    if (!options.isOpen())
      return
    if (options.proxyId()) {
      void query.reloadFromStart()
    }
    else {
      query.items.value = []
      query.total.value = 0
    }
  }, { immediate: true, flush: 'sync' })

  return {
    accounts: query.items,
    loading,
    error: query.error,
    pagination,
    search,
    setPage,
    setPageSize,
    removing: removeAction.loading,
    removeAccount,
    reload: () => {
      if (options.isOpen() && options.proxyId() && !searchPending.value)
        return query.execute()
    },
  }
}
