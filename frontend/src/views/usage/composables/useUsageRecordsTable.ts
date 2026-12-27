import type { Ref } from 'vue'
import type { UsageDisplayRecord } from '../utils/records'
import type { UsageTimeRangeParams } from './useUsageTimeRange'
import type { UsageErrorOrigin, UsageFilterParams } from '@/api'
import { watchDebounced } from '@vueuse/core'

import { computed, onMounted, onScopeDispose, shallowRef, watch } from 'vue'
import {
  getUsageRecords,
} from '@/api'
import { useTablePageSize } from '@/composables/useTablePageSize'
import { usageSearchParam } from '../utils/search'
import { useUsageInsights } from './useUsageInsights'

interface UseUsageRecordsTableOptions {
  timeRangeParams: Readonly<Ref<UsageTimeRangeParams>>
  latestTimeRangeParams: () => UsageTimeRangeParams
  active: Readonly<Ref<boolean>>
  filters?: Readonly<Ref<UsageFilterParams>>
  provider?: Ref<string>
  recordStatus?: Readonly<Ref<'success' | 'error' | 'all'>>
  errorOrigin?: Readonly<Ref<UsageErrorOrigin | 'all'>>
}

type UsageLoadScope = 'all' | 'table'

interface UsageLoadOptions {
  scope?: UsageLoadScope
  background?: boolean
}

export function useUsageRecordsTable(options: UseUsageRecordsTableOptions) {
  const loading = shallowRef(true)
  const error = shallowRef('')
  const records = shallowRef<UsageDisplayRecord[]>([])
  const currentPage = shallowRef(1)
  const preferred = useTablePageSize('usage', 10)
  const pageSize = shallowRef(preferred.value)
  const totalRecords = shallowRef(0)
  const searchQuery = shallowRef('')
  const search = computed(() => usageSearchParam(searchQuery.value))
  const providerQuery = options.provider ?? shallowRef('')
  let tableParams = snapshot()
  // 明细可以单独刷新；图表切换和诊断翻页须沿用上次整页查询的范围。
  let analyticsParams = tableParams
  const refreshingList = shallowRef(false)
  let confirmed = { page: currentPage.value, size: pageSize.value }
  let tableRequestId = 0
  let tableController: AbortController | undefined
  let disposed = false
  const filterKey = () => JSON.stringify({
    ...options.timeRangeParams.value,
    provider: providerQuery.value || undefined,
    search: search.value,
    ...options.filters?.value,
  })
  let tableFilterKey = filterKey()
  const analytics = useUsageInsights(() => analyticsParams)
  const { loadUsageAnalytics } = analytics

  function handleDiagnosticPageChange(page: number) {
    if (tableFilterKey !== filterKey())
      return
    analytics.handleDiagnosticPageChange(page)
  }
  const usagePagination = computed(() => ({
    currentPage: currentPage.value,
    pageSize: pageSize.value,
    total: totalRecords.value,
  }))

  function snapshot() {
    return {
      ...options.latestTimeRangeParams(),
      provider: providerQuery.value || undefined,
      search: search.value,
      ...options.filters?.value,
    }
  }

  function resetPagination() {
    confirmed = { page: 1, size: confirmed.size }
    restorePagination()
    totalRecords.value = 0
    records.value = []
  }

  function restorePagination() {
    currentPage.value = confirmed.page
    pageSize.value = confirmed.size
  }

  async function loadUsageRecords(loadOptions: UsageLoadOptions = {}) {
    const { scope = 'all', background = false } = loadOptions
    if (scope === 'all') {
      resetPagination()
      tableParams = snapshot()
      analyticsParams = tableParams
      tableFilterKey = filterKey()
    }

    await Promise.all([
      ...(options.active.value ? [loadUsagePage(background)] : []),
      ...(scope === 'all' ? [loadUsageAnalytics()] : []),
    ])
  }

  async function loadUsagePage(background: boolean, params = tableParams) {
    const requestId = ++tableRequestId
    tableController?.abort()
    tableController = new AbortController()
    error.value = ''
    loading.value = !background
    try {
      const result = await getUsageRecords({
        recordStatus: options.recordStatus?.value,
        errorOrigin: options.recordStatus?.value === 'error' && options.errorOrigin?.value !== 'all' ? options.errorOrigin?.value : undefined,
        currentPage: currentPage.value,
        pageSize: pageSize.value,
        ...params,
      }, { signal: tableController.signal })
      if (requestId !== tableRequestId)
        return

      // 刷新和翻页竞争时，只有最后成功的请求才能推进后续翻页的时间范围。
      tableParams = params
      records.value = result.items
      pageSize.value = result.pageSize
      totalRecords.value = result.total
      currentPage.value = result.currentPage
      confirmed = { page: result.currentPage, size: result.pageSize }
      preferred.value = result.pageSize
    }
    catch {
      if (requestId === tableRequestId) {
        restorePagination()
        error.value = '请求明细加载失败，请重试'
      }
    }
    finally {
      if (requestId === tableRequestId) {
        loading.value = false
      }
    }
  }

  async function refreshUsageRecords() {
    if (disposed || !options.active.value || refreshingList.value || loading.value)
      return
    if (tableFilterKey !== filterKey())
      return reloadLatestTable()
    refreshingList.value = true
    try {
      await loadUsagePage(true, snapshot())
    }
    finally {
      refreshingList.value = false
    }
  }

  function reloadLatestTable() {
    return loadUsageRecords()
  }

  function handlePageChange(nextPage: number) {
    if (tableFilterKey !== filterKey()) {
      void reloadLatestTable()
      return
    }
    currentPage.value = nextPage
    void loadUsageRecords({ scope: 'table' })
  }

  function handlePageSizeChange(nextPageSize: number) {
    if (tableFilterKey !== filterKey()) {
      void reloadLatestTable()
      return
    }
    currentPage.value = 1
    pageSize.value = nextPageSize
    void loadUsageRecords({ scope: 'table' })
  }

  onMounted(() => {
    loadUsageRecords()
  })

  watch([() => options.recordStatus?.value, () => options.errorOrigin?.value], () => {
    resetPagination()
    if (tableFilterKey !== filterKey())
      return
    if (options.active.value)
      void loadUsageRecords({ scope: 'table' })
  })

  watch(providerQuery, () => {
    void loadUsageRecords({ background: true })
  })

  watch(options.active, (active) => {
    if (active) {
      if (tableFilterKey !== filterKey())
        void reloadLatestTable()
      else
        void loadUsageRecords({ scope: 'table' })
    }
    else {
      tableRequestId += 1
      tableController?.abort()
      restorePagination()
      loading.value = false
    }
  })

  watchDebounced(
    () => JSON.stringify([search.value, options.filters?.value]),
    () => {
      if (!disposed && tableFilterKey !== filterKey())
        void reloadLatestTable()
    },
    { debounce: 250 },
  )

  watch(() => JSON.stringify([search.value, options.filters?.value]), () => {
    ++tableRequestId
    tableController?.abort()
    analytics.invalidate()
    resetPagination()
    tableFilterKey = ''
    loading.value = true
  }, { flush: 'sync' })

  onScopeDispose(() => {
    disposed = true
    tableRequestId += 1
    tableController?.abort()
    analytics.invalidate()
  })

  return {
    currentPage,
    pageSize,
    searchQuery,
    providerQuery,
    usagePagination,
    loading,
    error,
    records,
    ...analytics,
    refreshingList,
    loadUsageRecords,
    refreshUsageRecords,
    handlePageChange,
    handlePageSizeChange,
    handleDiagnosticPageChange,
  }
}
