import { clamp, range } from 'es-toolkit'

export interface BaseTablePagination {
  currentPage: number
  pageSize: number
  total: number
  pageSizes?: number[]
}

export type PagerItem = number | 'prev' | 'next'

const DEFAULT_PAGE_SIZES = [10, 20, 50, 100]
const PAGER_COUNT = 7
export const PAGE_JUMP = PAGER_COUNT - 2

export function getTotalPages(pagination?: BaseTablePagination) {
  if (!pagination) {
    return 0
  }

  if (pagination.total <= 0) {
    return 1
  }

  return clamp(Math.ceil(pagination.total / pagination.pageSize), 1, Number.POSITIVE_INFINITY)
}

export function getCurrentPage(pagination: BaseTablePagination | undefined, totalPages: number) {
  if (!pagination || totalPages === 0) {
    return 0
  }

  return clamp(pagination.currentPage, 1, totalPages)
}

export function getPageSizeOptions(pagination: BaseTablePagination, label: (count: number) => string) {
  const pageSizes = pagination?.pageSizes?.length ? pagination.pageSizes : DEFAULT_PAGE_SIZES

  return pageSizes.map(pageSize => ({
    label: label(pageSize),
    value: String(pageSize),
  }))
}

export function getPagerItems(total: number, current: number): PagerItem[] {
  if (total <= PAGER_COUNT)
    return range(1, total + 1)

  // 首尾页固定，中间一组连续页码也是省略号的跳转步长
  const start = clamp(current - Math.floor(PAGE_JUMP / 2), 2, total - PAGE_JUMP)
  const end = start + PAGE_JUMP
  const items: PagerItem[] = [1]
  if (start > 2)
    items.push('prev')
  items.push(...range(start, end))
  if (end < total)
    items.push('next')
  items.push(total)
  return items
}
