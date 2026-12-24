import type { BaseTableSort } from '@/components/base/BaseTable/columns'
import { refDebounced } from '@vueuse/core'

import { computed, onMounted, shallowRef, watch } from 'vue'
import { getApiKeys } from '@/api'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { useTableSort } from '@/composables/useTableSort'
import { formatDateTime } from '@/utils/date'
import { apiKeyColumns } from '../constants'

export function useApiKeysQuery() {
  const searchQuery = shallowRef('')
  const sort = useTableSort(apiKeyColumns, 'api-keys')
  const search = refDebounced(searchQuery, 250)
  let cursors: (string | undefined)[] = [undefined]
  let cursorSize = 20
  const table = usePagedQuery({
    tableId: 'keys',
    initialPageSize: 20,
    async load({ page, pageSize }, options) {
      const query = {
        limit: pageSize,
        search: search.value.trim() || undefined,
        sortBy: sort.value?.key,
        sortDirection: sort.value?.direction,
      }
      // 只提交当前成功请求的游标。中途失败或取消时仍可沿用上一页的边界。
      const next = pageSize === cursorSize ? cursors.slice() : [undefined]
      const start = Math.min(Math.max(1, page), next.length)
      let rebuilt = start === 1
      for (let current = start; ; current++) {
        const result = await getApiKeys({ ...query, cursor: next[current - 1] }, options)
        options.signal?.throwIfAborted()
        // 旧游标之后的记录可能已被删除。最多从首页重建一次，避免反复回读同一空页。
        if (current > 1 && result.items.length === 0) {
          if (rebuilt)
            throw new Error('密钥分页已变化，请刷新后重试')
          rebuilt = true
          next.length = 1
          current = 0
          continue
        }
        if (next[current] !== (result.nextCursor || undefined)) {
          next.length = current
          if (result.nextCursor)
            next.push(result.nextCursor)
        }
        if (current >= page || !result.nextCursor) {
          return {
            items: result.items.map(item => ({ ...item, createdAtDisplay: formatDateTime(item.createdAt) })),
            page: { page: current, pageSize, total: result.total, totalPages: Math.ceil(result.total / pageSize) },
            cursors: next,
          }
        }
      }
    },
    onSuccess(result) {
      cursors = result.cursors
      cursorSize = result.page.pageSize
    },
  })
  const apiKeyPagination = computed(() => ({
    currentPage: table.page.value,
    pageSize: table.pageSize.value,
    total: table.total.value,
  }))

  function reloadFromStart() {
    cursors = [undefined]
    return table.reloadFromStart()
  }

  function handlePageChange(page: number) {
    void table.execute({ page })
  }

  function handlePageSizeChange(pageSize: number) {
    void table.execute({ page: 1, pageSize })
  }

  function handleSortChange(nextSort: BaseTableSort | undefined) {
    sort.value = nextSort
    void reloadFromStart()
  }

  watch(search, () => void reloadFromStart())
  onMounted(() => void table.execute())

  return {
    loading: table.loading,
    apiKeys: table.items,
    loadApiKeys: reloadFromStart,
    searchQuery,
    sort,
    apiKeyPagination,
    handlePageChange,
    handlePageSizeChange,
    handleSortChange,
  }
}
