import type { MaybeRefOrGetter } from 'vue'
import { useDocumentVisibility, useIntervalFn, watchDebounced } from '@vueuse/core'

import { computed, onMounted, onScopeDispose, shallowRef, watch } from 'vue'
import { getAccounts } from '@/api'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { useTableSortState } from '@/composables/useTableSort'
import { quotaWindowTokens } from '../components/AccountUsageWindow/presenter'
import { accountColumns } from '../constants'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]

export function useAccountsQuery(visibleColumns: MaybeRefOrGetter<typeof accountColumns> = accountColumns) {
  const searchQuery = shallowRef('')
  const providerQuery = shallowRef('')
  const statusQuery = shallowRef('')
  const groupQuery = shallowRef('')
  const planTypeQuery = shallowRef('')
  const sort = useTableSortState(visibleColumns, 'accounts')
  const sortBy = computed(() => Object.keys(sort.value).join(',') || 'addedAt')
  const sortDirection = computed(() => Object.values(sort.value).join(',') || 'desc')
  const activeRequests = shallowRef(0)
  const manualRefreshing = shallowRef(false)
  let loadedQueryKey: string | undefined
  let disposed = false
  onScopeDispose(() => {
    disposed = true
  })
  const refreshing = computed(() => activeRequests.value > 0)
  const accountSummary = shallowRef({
    total: 0,
    normal: 0,
    codexQualityNormal: 0,
    quotaPaused: 0,
    quotaExhausted: 0,
    rateLimited: 0,
    disabled: 0,
    error: 0,
  })

  const query = usePagedQuery({
    tableId: 'accounts',
    initialPageSize: 100,
    load: async ({ page, pageSize }, options) => {
      activeRequests.value += 1
      try {
        const queryKey = currentQueryKey(page, pageSize)
        const result = await getAccounts({
          page,
          pageSize,
          search: searchQuery.value,
          provider: providerQuery.value || undefined,
          status: statusQuery.value || undefined,
          planType: planTypeQuery.value || undefined,
          groupId: groupQuery.value || undefined,
          sortBy: sortBy.value,
          sortDirection: sortDirection.value,
        }, options)
        return { ...result, queryKey }
      }
      finally {
        activeRequests.value -= 1
      }
    },
    onSuccess: (result) => {
      loadedQueryKey = result.queryKey
      accountSummary.value = result.summary
    },
  })

  function currentQueryKey(page: number, pageSize: number) {
    return JSON.stringify([
      page,
      pageSize,
      searchQuery.value,
      providerQuery.value,
      statusQuery.value,
      groupQuery.value,
      planTypeQuery.value,
      sortBy.value,
      sortDirection.value,
    ])
  }

  function preservesList(previous: AccountRow, updated: AccountRow) {
    // Only known stable sorts qualify; usage/last-used ordering remains server-owned.
    if (Object.keys(sort.value).some(key => !['addedAt', 'createdAt', 'name', 'status', 'planType'].includes(key)))
      return false
    const fields: (keyof AccountRow)[] = [
      'name',
      'customName',
      'email',
      'accountId',
      'userId',
      'resourceRef',
      'label',
      'provider',
      'authenticationKind',
      'planType',
      'planTypeDisplay',
      'enabled',
      'status',
      'addedAt',
    ]
    return fields.every(field => previous[field] === updated[field])
      && JSON.stringify(previous.groups?.map(group => group.id).sort())
      === JSON.stringify(updated.groups?.map(group => group.id).sort())
  }

  const accountPagination = computed(() => ({
    currentPage: query.page.value,
    pageSize: query.pageSize.value,
    total: query.total.value,
  }))

  watch(() => Math.min(...query.items.value.flatMap(({ quota }) => [
    ...(quota.modelRateLimits ?? []).map(limit => Date.parse(limit.until)),
    ...(quota.windows ?? []).map(window => window.groupDeniedUntil
      ? Date.parse(window.groupDeniedUntil)
      : Infinity),
  ])), (until, _previous, onCleanup) => {
    const delay = until - Date.now() + 100
    if (!Number.isFinite(delay) || delay > 2_147_483_647)
      return
    // 到期回读同时校准状态、筛选和统计；不在前端推测账号是否已恢复
    const timer = setTimeout(() => void query.execute({ silent: true }), Math.max(0, delay))
    onCleanup(() => clearTimeout(timer))
  })

  const visibility = useDocumentVisibility()
  let lastVisibleCheck = Date.now()
  watch(visibility, (state) => {
    if (state !== 'visible' || refreshing.value)
      return
    const since = lastVisibleCheck - 10 * 60_000
    const now = Date.now()
    lastVisibleCheck = now
    if (query.items.value.some(account => account.scheduleDuty
      || account.quota.windows?.some((window) => {
        if (!window.resetAt)
          return false
        // 上游使用率仍为零时，窗口内也可能已经累计本地 Token
        if (!window.limitReached && (window.usedPercent ?? 0) <= 0 && !quotaWindowTokens(window)?.total)
          return false
        const reset = Date.parse(window.resetAt)
        return reset > since && reset <= now
      }))) {
      void query.execute({ silent: true })
    }
  })

  function handlePageChange(page: number) {
    void query.execute({ page })
  }

  function handlePageSizeChange(pageSize: number) {
    void query.execute({ page: 1, pageSize })
  }

  watch(sort, () => {
    void query.reloadFromStart()
  }, { flush: 'sync' })

  async function refreshScheduling(accountIds: string[], enabled: boolean): Promise<'refreshed' | 'filtered' | 'superseded' | 'failed'> {
    if (disposed)
      return 'superseded'
    // 翻页期间控件已指向新页，但行数据仍属于上一页，不能据此取消跨页勾选。
    const page = query.page.value
    const pageSize = query.pageSize.value
    const key = currentQueryKey(page, pageSize)
    const checkMembership = statusQuery.value && loadedQueryKey === key && accountIds.length === 1
      && query.items.value.some(row => row.id === accountIds[0])
    // 只同步已确认写入的开关，状态、分组、筛选结果和统计均以后端回读为准。
    const updated = new Set(accountIds)
    query.items.value = query.items.value.map(row => updated.has(row.id) ? { ...row, enabled } : row)
    let failed = false
    const accepted = await query.execute({
      silent: true,
      onFailure: () => { failed = true },
    })
    if (!accepted || disposed)
      return failed && !disposed ? 'failed' : 'superseded'
    // 末页变空时会自动回退；同一筛选下接受的回退结果仍属于本次回读。
    if (checkMembership && currentQueryKey(page, pageSize) === key
      && loadedQueryKey === currentQueryKey(query.page.value, query.pageSize.value)
      && !query.items.value.some(row => row.id === accountIds[0])) {
      return 'filtered'
    }
    return 'refreshed'
  }

  async function replaceAccount(updated: AccountRow, options: { authoritative?: boolean, previous?: AccountRow } = {}) {
    if (disposed)
      return true
    const index = query.items.value.findIndex(account => account.id === updated.id)
    const previous = query.items.value[index]
    if (options.authoritative && previous && options.previous === previous
      && loadedQueryKey === currentQueryKey(query.page.value, query.pageSize.value)
      && preservesList(previous, updated)) {
      query.invalidate()
      query.items.value = query.items.value.map((account, row) => row === index ? updated : account)
      return true
    }
    // Partial patches and changed list membership still require authoritative reconciliation.
    query.invalidate()
    if (!await query.execute(options.authoritative ? { silent: true } : {}))
      return true // 回读失败或被新查询取代时，不依据旧页面取消选择。
    return query.items.value.some(account => account.id === updated.id)
  }

  watchDebounced(
    searchQuery,
    () => {
      void query.reloadFromStart()
    },
    { debounce: 250 },
  )

  watch([providerQuery, statusQuery, groupQuery], () => {
    void query.reloadFromStart()
  })

  watch(planTypeQuery, () => {
    void query.reloadFromStart()
  })

  onMounted(() => {
    void query.execute()
  })

  async function refreshAccounts() {
    if (refreshing.value)
      return false
    manualRefreshing.value = true
    try {
      return await query.execute({ background: true })
    }
    finally {
      manualRefreshing.value = false
    }
  }

  useIntervalFn(async () => {
    if (refreshing.value)
      return
    await query.execute({ silent: true })
  }, 10_000)

  return {
    page: query.page,
    pageSize: query.pageSize,
    totalAccounts: query.total,
    loading: query.loading,
    refreshing,
    manualRefreshing,
    accounts: query.items,
    loadAccounts: query.execute,
    refreshAccounts,
    refreshAccountsSilently: () => query.execute({ silent: true }),
    refreshScheduling,
    searchQuery,
    providerQuery,
    statusQuery,
    groupQuery,
    planTypeQuery,
    sort,
    accountSummary,
    accountPagination,
    replaceAccount,
    handlePageChange,
    handlePageSizeChange,
  }
}
