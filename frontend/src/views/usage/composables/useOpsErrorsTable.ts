import type { Ref } from 'vue'
import type { UsageTimeRangeParams } from './useUsageTimeRange'
import type { UsageFilterParams } from '@/api'
import { watchDebounced } from '@vueuse/core'

import { computed, onScopeDispose, shallowRef, watch } from 'vue'
import { getOpsErrors } from '@/api'
import { useStablePagedQuery } from '@/composables/useStablePagedQuery'
import { withMinimumDuration } from '@/utils/async'
import { usageSearchParam } from '../utils/search'

interface UseOpsErrorsTableOptions {
  timeRangeParams: Readonly<Ref<UsageTimeRangeParams>>
  latestTimeRangeParams: () => UsageTimeRangeParams
  provider: Readonly<Ref<string>>
  active: Readonly<Ref<boolean>>
  filters?: Readonly<Ref<UsageFilterParams | undefined>>
}

export function useOpsErrorsTable(options: UseOpsErrorsTableOptions) {
  const refreshing = shallowRef(false)
  const searchQuery = shallowRef('')
  const search = computed(() => usageSearchParam(searchQuery.value))
  let disposed = false
  // 时间、平台和搜索共同构成分页快照，避免翻页混入另一组筛选结果。
  let tableParams = snapshot()
  const filterKey = () => JSON.stringify([search.value, options.filters?.value])
  let tableFilterKey: string | undefined

  function snapshot() {
    return {
      ...options.latestTimeRangeParams(),
      provider: options.provider.value || undefined,
      search: search.value,
      ...options.filters?.value,
    }
  }

  const query = useStablePagedQuery({
    initialPageSize: 10,
    load: ({ currentPage, pageSize }, requestOptions) => getOpsErrors({
      currentPage,
      pageSize,
      ...tableParams,
    }, requestOptions),
  })
  const pagination = computed(() => ({
    currentPage: query.currentPage.value,
    pageSize: query.pageSize.value,
    total: query.total.value,
  }))

  function handlePageChange(nextPage: number) {
    if (tableFilterKey !== filterKey()) {
      void reloadLatest()
      return
    }
    void query.execute(nextPage)
  }

  function handlePageSizeChange(nextPageSize: number) {
    query.pageSize.value = nextPageSize
    if (tableFilterKey !== filterKey())
      void reloadLatest()
    else
      void query.reloadFromStart()
  }

  function reloadLatest() {
    tableParams = snapshot()
    tableFilterKey = filterKey()
    return query.reloadFromStart()
  }

  async function refresh() {
    if (refreshing.value || query.loading.value)
      return
    refreshing.value = true
    try {
      await withMinimumDuration(reloadLatest)
    }
    finally {
      refreshing.value = false
    }
  }

  watchDebounced(
    filterKey,
    () => {
      if (!disposed && options.active.value && tableFilterKey !== filterKey())
        void reloadLatest()
    },
    { debounce: 250, flush: 'sync' },
  )

  watch(filterKey, () => {
    // 清空列表后，即使在防抖期内撤销筛选，也需要重新加载原条件。
    tableFilterKey = undefined
    query.reset()
  }, { flush: 'sync' })

  watch([options.timeRangeParams, options.provider, options.active], () => {
    if (options.active.value)
      void reloadLatest()
    else
      query.invalidate()
  }, { immediate: true })

  onScopeDispose(() => disposed = true)

  return {
    loading: query.loading,
    error: query.error,
    refreshing,
    records: query.items,
    searchQuery,
    pagination,
    handlePageChange,
    handlePageSizeChange,
    refresh,
  }
}
