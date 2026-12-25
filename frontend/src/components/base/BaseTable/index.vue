<script setup lang="ts" generic="Row extends object = Record<string, unknown>">
import type { BaseTableProps, BaseTableSort, BaseTableSortState, ResolvedTableColumn } from './columns'

import { Triangle } from '@lucide/vue'
import { useEventListener, useResizeObserver, useTimeoutFn } from '@vueuse/core'
import { computed, nextTick, onMounted, onUpdated, shallowRef, useSlots, useTemplateRef, watch } from 'vue'
import { t } from '@/i18n'
import BaseEmpty from '../BaseEmpty.vue'
import BasePopover from '../BasePopover.vue'
import BaseScrollbar from '../BaseScrollbar.vue'
import { useComponentSize } from '../controls/size'
import {
  alignClass,
  cellContentClass,
  cellDisplayValue,
  cellValue,
  columnSortKey,
  columnStyle,
  stickyStyle,
  tableStyle,
} from './columns'
import TableResizeHandle from './TableResizeHandle.vue'
import { useTableColumnMotion } from './useTableColumnMotion'
import { useTableExpandMotion } from './useTableExpandMotion'
import { useTableResize } from './useTableResize'

const props = withDefaults(defineProps<BaseTableProps<Row>>(), {
  rowKey: 'id',
  selectedRowKeys: () => [],
  expandedRowKeys: () => [],
  stripe: true,
  showHeaderWhenEmpty: false,
  loading: false,
  emptyText: '暂无数据',
  scrollbarAlwaysVisible: false,
  sort: undefined,
  columnLayout: 'proportional',
})
const emit = defineEmits<{
  'update:sortState': [state: BaseTableSortState]
  'columnSort': [event: { column: ResolvedTableColumn<Row>, key: string, order: BaseTableSort['direction'] | undefined }]
  'sortChange': [sort: BaseTableSort | undefined]
}>()
const componentSize = useComponentSize(() => props.size ?? (props.density === 'compact' ? 'sm' : props.density === 'default' ? 'md' : undefined))
const expandMotion = useTableExpandMotion()
const slots = useSlots()
const scrollbarRef = useTemplateRef<InstanceType<typeof BaseScrollbar>>('scrollbar')
const horizontalScrolled = shallowRef(false)
const horizontalCanScrollRight = shallowRef(false)

const tableRef = useTemplateRef<HTMLTableElement>('table')
const guide = useTemplateRef<HTMLElement>('guide')
const measured = shallowRef<number[]>([])
const resize = useTableResize(props, guide, tableRef, afterResize)
const computedColumns = resize.columns
const motion = useTableColumnMotion(tableRef, () => computedColumns.value.map(column => column.key), () => {
  measureWidths()
  revealHandle()
})
function afterResize(_width: number, _previous: number, column: BaseTableProps<Row>['columns'][number], event: PointerEvent | KeyboardEvent) {
  if (event.type !== 'keydown')
    motion.requestResize()
  const wrap = scrollbarRef.value?.wrapRef
  const followRight = wrap && !horizontalCanScrollRight.value && resize.isEndColumn(column.key)
  void nextTick(() => {
    if (followRight)
      wrap.scrollLeft = wrap.scrollWidth
    revealHandle()
  })
}
function resetColumnWidth(key: string) {
  if (resize.clearWidth(key)) {
    resize.resetLayout()
    motion.requestResize()
  }
}
const resolvedTableStyle = computed(() => tableStyle(computedColumns.value))

const retainedRows = shallowRef<Row[]>([])
watch(
  [() => props.rows, () => props.loading],
  ([rows, loading]) => {
    if (rows.length > 0 || !loading)
      retainedRows.value = rows
  },
  { immediate: true },
)
const displayRows = computed(() => (props.loading && props.rows.length === 0 ? retainedRows.value : props.rows))
const hasRows = computed(() => displayRows.value.length > 0)

const overflowCell = shallowRef<HTMLElement>()
const overflowText = shallowRef('')
const pendingCell = shallowRef<HTMLElement>()
const { start: scheduleShow, stop: cancelShow } = useTimeoutFn(() => {
  overflowCell.value = pendingCell.value
  pendingCell.value = undefined
  refreshTooltip()
}, 350, { immediate: false })
const { start: scheduleHide, stop: cancelHide } = useTimeoutFn(() => {
  overflowCell.value = undefined
}, 200, { immediate: false })

function cancelPending() {
  cancelShow()
  pendingCell.value = undefined
}
function leaveCell() {
  cancelPending()
  if (overflowCell.value)
    scheduleHide()
}
function refreshTooltip() {
  const cell = overflowCell.value
  if (cell?.isConnected && cell.hasAttribute('data-overflow-tooltip') && !props.loading && cell.scrollWidth > cell.clientWidth)
    overflowText.value = cell.textContent?.trim() ?? ''
  else
    overflowCell.value = undefined
}
function hoverCell(event: Event) {
  const cell = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-overflow-tooltip]') : null
  if (!cell || props.loading || cell.closest('table') !== tableRef.value || cell.scrollWidth <= cell.clientWidth) {
    leaveCell()
    return
  }
  cancelHide()
  if (cell === overflowCell.value || cell === pendingCell.value)
    return
  overflowCell.value = undefined
  pendingCell.value = cell
  scheduleShow()
}
const tooltipContent = useTemplateRef<HTMLElement>('tooltipContent')
useEventListener(tableRef, ['mouseover', 'focusin'], hoverCell)
useEventListener(tableRef, ['mouseleave', 'focusout'], leaveCell)
const pendingWindow = computed(() => pendingCell.value?.ownerDocument.defaultView ?? null)
useEventListener(pendingWindow, 'scroll', (event) => {
  if (pendingCell.value && event.target instanceof Node && event.target.contains(pendingCell.value))
    cancelPending()
}, { capture: true, passive: true })
useEventListener(pendingWindow, 'keydown', (event) => {
  if (event instanceof KeyboardEvent && event.key === 'Escape')
    cancelPending()
})
watch(() => props.loading, cancelPending)
useEventListener(tooltipContent, ['mouseenter', 'focusin'], cancelHide)
useEventListener(tooltipContent, ['mouseleave', 'focusout'], scheduleHide)
onUpdated(refreshTooltip)
useResizeObserver(overflowCell, refreshTooltip)

function revealHandle() {
  const wrap = scrollbarRef.value?.wrapRef
  const handle = document.activeElement
  if (!wrap || !handle || !tableRef.value?.contains(handle) || !handle.closest('[data-column-key]') || handle.closest('table') !== tableRef.value)
    return
  const frame = wrap.getBoundingClientRect()
  const bounds = handle.getBoundingClientRect()
  const cell = handle.closest<HTMLElement>('[data-column-key]')
  if (cell?.style.left || cell?.style.right)
    return
  const pinned = (side: 'left' | 'right') => computedColumns.value.reduce((total, column, index) =>
    column.sticky === side ? total + (measured.value[index] ?? column.basisWidth) : total, 0)
  const left = frame.left + pinned('left')
  const right = frame.right - pinned('right')
  if (bounds.right > right)
    wrap.scrollLeft += bounds.right - right
  else if (bounds.left < left)
    wrap.scrollLeft -= left - bounds.left
}

useEventListener(tableRef, 'focusin', revealHandle)
watch(resize.editing, (editing) => {
  if (!editing)
    return
  const handles = Array.from(tableRef.value?.tFoot?.querySelectorAll<HTMLElement>('[role="separator"]') ?? [])
  const frame = scrollbarRef.value?.wrapRef?.getBoundingClientRect()
  const target = handles.find(handle => frame && handle.getBoundingClientRect().right >= frame.left) ?? handles[0]
  target?.focus({ preventScroll: true })
  target?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
}, { flush: 'post' })

function measureWidths() {
  const cells = tableRef.value?.tHead?.rows[0]?.cells
  if (!cells || motion.isMoving() || !props.ruler)
    return
  const widths = Array.from(cells, cell => cell.offsetWidth)
  if (widths.some((width, i) => width !== measured.value[i]) || measured.value.length !== widths.length)
    measured.value = widths
}
watch([computedColumns, resize.editing, tableRef], measureWidths, { flush: 'post' })

let viewportWidth = 0
function measureHorizontalScroll() {
  measureWidths()
  const wrap = scrollbarRef.value?.wrapRef
  if (!wrap) {
    horizontalScrolled.value = false
    horizontalCanScrollRight.value = false
    return
  }
  const range = Math.max(wrap.scrollWidth - wrap.clientWidth, 0)
  if (viewportWidth !== wrap.clientWidth) {
    if (viewportWidth) {
      motion.cancel()
      resize.resetLayout()
    }
    viewportWidth = wrap.clientWidth
  }
  horizontalScrolled.value = wrap.scrollLeft > 1
  horizontalCanScrollRight.value = wrap.scrollLeft < range - 1
}

function handleTableScroll(payload: { scrollTop: number, scrollLeft: number }) {
  cancelPending()
  overflowCell.value = undefined
  const wrap = scrollbarRef.value?.wrapRef
  if (!wrap)
    return
  const range = Math.max(wrap.scrollWidth - wrap.clientWidth, 0)
  horizontalScrolled.value = payload.scrollLeft > 1
  horizontalCanScrollRight.value = payload.scrollLeft < range - 1
}

onMounted(async () => {
  await nextTick()
  measureHorizontalScroll()
})
useResizeObserver(() => [scrollbarRef.value?.wrapRef, tableRef.value?.tHead].filter(Boolean), measureHorizontalScroll)
watch([() => displayRows.value.length, () => props.columns], async () => {
  await nextTick()
  measureHorizontalScroll()
})

// 空态遮罩和滚动条沿用表头高度，单元格内容沿用行高，切换密度时保持对齐
const tableSizeClasses = {
  sm: '[--table-header-height:2rem] [--table-row-height:var(--cp-table-row-height-sm)] [--table-row-gap:4px]',
  md: '[--table-header-height:2.5rem] [--table-row-height:var(--cp-table-row-height)] [--table-row-gap:6px]',
  lg: '[--table-header-height:3rem] [--table-row-height:var(--cp-table-row-height-lg)] [--table-row-gap:6px]',
}
const cellPaddingClass = computed(() => (componentSize.value === 'sm' ? 'px-3' : 'px-4'))
const bodyTextClass = computed(() => (componentSize.value === 'sm' ? 'text-cp-sm' : componentSize.value === 'lg' ? 'text-cp-lg' : 'text-cp'))
const bodyCellFrameClass = computed(() =>
  componentSize.value === 'sm'
    ? 'border-y-2 border-transparent bg-clip-padding'
    : 'border-y-[3px] border-transparent bg-clip-padding',
)
const firstRowTopGapClass = computed(() => (componentSize.value === 'sm' ? 'border-t-4' : 'border-t-[6px]'))

function getRowKey(row: Row, index: number) {
  if (typeof props.rowKey === 'function')
    return props.rowKey(row, index)
  const value = cellValue(row, props.rowKey)
  return typeof value === 'string' || typeof value === 'number' ? value : index
}

function isRowSelected(row: Row, index: number) {
  return props.selectedRowKeys.includes(getRowKey(row, index))
}

const expandedKeys = computed(() => new Set(props.expandedRowKeys))
const rowExpanded = computed(() => displayRows.value.map((row, index) => {
  const key = getRowKey(row, index)
  return computed(() => expandedKeys.value.has(key))
}))

function rowBackgroundClass(row: Row, index: number) {
  if (isRowSelected(row, index))
    return 'bg-(--cp-table-row-selected-bg)'
  if (props.stripe && index % 2 === 1)
    return 'bg-(--cp-table-row-stripe-bg)'
  return 'bg-(--cp-table-row-bg)'
}

function rowClass(row: Row, index: number) {
  return [
    'h-(--table-row-height)',
    typeof props.rowClassName === 'function' ? props.rowClassName({ row, rowIndex: index }) : props.rowClassName,
    isRowSelected(row, index)
      ? 'hover:[&>td]:bg-(--cp-table-row-selected-bg)'
      : 'hover:[&>td]:bg-(--cp-table-row-hover-bg)',
  ]
}

function stickyClass(column: ResolvedTableColumn<Row>, header = false) {
  if (!column.sticky)
    return undefined
  const showShadow = column.sticky === 'left' ? horizontalScrolled.value : horizontalCanScrollRight.value
  return [
    'sticky',
    header ? 'z-40' : 'z-20',
    showShadow
      ? column.sticky === 'left'
        ? 'shadow-[8px_0_14px_-14px_var(--cp-color-shadow)]'
        : 'shadow-[-8px_0_14px_-14px_var(--cp-color-shadow)]'
      : undefined,
  ]
}

const sortRanks = computed(() => {
  if (!props.sortState)
    return
  return new Map(Object.keys(props.sortState).map((key, index) => [key, index + 1]))
})

function columnSortDirection(column: ResolvedTableColumn<Row>) {
  if (!column.sortable)
    return
  const key = columnSortKey(column)
  if (props.sortState) {
    return sortRanks.value?.has(key)
      ? props.sortState[key]
      : undefined
  }
  return props.sort?.key === key
    ? props.sort.direction
    : undefined
}

function sortPriority(column: ResolvedTableColumn<Row>) {
  const ranks = sortRanks.value
  return ranks && ranks.size > 1
    ? ranks.get(columnSortKey(column))
    : undefined
}

function sortDescription(column: ResolvedTableColumn<Row>) {
  const priority = sortPriority(column)
  const direction = columnSortDirection(column)
  if (priority && direction) {
    return direction === 'asc'
      ? t('common.table.priorityAscending', { priority })
      : t('common.table.priorityDescending', { priority })
  }
}

function toggleColumnSort(column: ResolvedTableColumn<Row>) {
  const key = columnSortKey(column)
  const direction = columnSortDirection(column)
  const order = !direction
    ? 'asc'
    : direction === 'asc'
      ? 'desc'
      : undefined
  if (props.sortState) {
    const next = { ...props.sortState }
    if (order)
      next[key] = order
    else delete next[key]
    emit('update:sortState', next)
    emit('columnSort', { column, key, order })
    return
  }
  emit('sortChange', order
    ? { key, direction: order }
    : undefined)
}

function columnAriaSort(column: ResolvedTableColumn<Row>) {
  // aria-sort 只标记首列，其他已排序列通过按钮描述提供方向和优先级
  if ((sortPriority(column) ?? 0) > 1)
    return
  const direction = columnSortDirection(column)
  if (direction === 'asc')
    return 'ascending'
  if (direction === 'desc')
    return 'descending'
  return column.sortable ? 'none' : undefined
}

function sortButtonLabel(column: ResolvedTableColumn<Row>) {
  const direction = columnSortDirection(column)
  if (!direction)
    return `${column.label || column.key}：升序排列`
  if (direction === 'asc')
    return `${column.label || column.key}：降序排列`
  return `${column.label || column.key}：取消排序`
}

defineExpose({
  getScrollElement: () => scrollbarRef.value?.wrapRef ?? undefined,
  getTableElement: () => tableRef.value ?? undefined,
})
</script>

<template>
  <div class="isolate flex h-full min-h-0 w-full max-w-full flex-col overflow-hidden" :class="tableSizeClasses[componentSize]">
    <div v-loading="loading" class="relative flex min-h-0 max-w-full flex-1 overflow-hidden">
      <div ref="guide" hidden class="pointer-events-none absolute inset-y-0 left-0 z-50 w-px bg-cp-primary" />
      <BaseScrollbar
        v-if="hasRows || showHeaderWhenEmpty"
        ref="scrollbar"
        :class="resize.editing.value ? '[--cp-scrollbar-track-inset-block-end:2.75rem]' : undefined"
        class="min-h-0 flex-1 [--cp-scrollbar-track-inset-block-start:calc(var(--table-header-height)+0.25rem)]"
        :always-visible="scrollbarAlwaysVisible" height="auto"
        horizontal
        @scroll="handleTableScroll"
      >
        <table ref="table" class="cp-data-table table-fixed border-separate border-spacing-0 text-left" :style="resolvedTableStyle">
          <colgroup>
            <col v-for="column in computedColumns" :key="column.key" :style="columnStyle(column, computedColumns, columnLayout)">
          </colgroup>
          <thead>
            <tr class="h-(--table-header-height) font-bold text-cp-text-secondary" :class="{ sm: 'text-cp-xs', md: 'text-cp-sm', lg: 'text-cp' }[componentSize]">
              <th
                v-for="(column, columnIndex) in computedColumns"
                :key="column.key"
                data-column-motion :data-column-key="column.key"
                class="sticky top-0 z-30 whitespace-nowrap bg-(--cp-table-header-bg) shadow-[0_10px_16px_-18px_var(--cp-color-shadow)]"
                :class="[
                  column.paddingClass ?? cellPaddingClass,
                  alignClass(column),
                  columnIndex === 0 ? 'rounded-l-cp pl-3.5' : undefined,
                  columnIndex === computedColumns.length - 1 ? 'rounded-r-cp pr-3.5' : undefined,
                  stickyClass(column, true),
                ]"
                :style="stickyStyle(column)"
                scope="col"
                :aria-sort="columnAriaSort(column)"
              >
                <div :class="cellContentClass(column)">
                  <button
                    v-if="column.sortable"
                    data-sort-button
                    type="button"
                    class="inline-flex max-w-full touch-manipulation items-center gap-1 border-0 bg-transparent p-0 text-inherit outline-none transition-colors duration-cp-fast ease-cp-standard hover:text-cp-text focus-visible:text-cp-primary-text"
                    :aria-label="sortButtonLabel(column)"
                    :aria-description="sortDescription(column)"
                    @click="toggleColumnSort(column)"
                  >
                    <span data-column-label class="truncate">
                      <slot :name="`header-${column.key}`" :column="column">{{ column.label }}</slot>
                    </span>
                    <span v-if="sortPriority(column)" data-sort-priority class="shrink-0 text-cp-xs text-cp-primary-text tabular-nums">{{ sortPriority(column) }}</span>
                    <span data-sort-indicator class="inline-flex shrink-0 flex-col gap-px">
                      <Triangle
                        class="size-1.25 fill-current"
                        :class="
                          columnSortDirection(column) === 'asc' ? 'text-cp-primary-text' : 'text-cp-text-tertiary'
                        "
                        :stroke-width="0"
                      />
                      <Triangle
                        class="size-1.25 rotate-180 fill-current"
                        :class="
                          columnSortDirection(column) === 'desc' ? 'text-cp-primary-text' : 'text-cp-text-tertiary'
                        "
                        :stroke-width="0"
                      />
                    </span>
                  </button>
                  <slot v-else :name="`header-${column.key}`" :column="column">
                    {{ column.label }}
                  </slot>
                </div>
              </th>
            </tr>
          </thead>
          <tbody>
            <template v-for="(row, index) in displayRows" :key="getRowKey(row, index)">
              <tr :class="[rowClass(row, index), slots.expanded && 'will-change-transform']" :data-row-key="getRowKey(row, index)" :aria-selected="isRowSelected(row, index) || undefined">
                <td
                  v-for="(column, columnIndex) in computedColumns"
                  :key="column.key"
                  data-column-motion :data-column-key="column.key"
                  class="min-w-0 transition-[background-color] duration-cp-fast ease-cp-standard"
                  :class="[
                    column.paddingClass ?? cellPaddingClass,
                    bodyTextClass,
                    bodyCellFrameClass,
                    column.contentClass,
                    alignClass(column),
                    index === 0 ? firstRowTopGapClass : undefined,
                    columnIndex === 0 ? 'rounded-l-cp pl-3.5' : undefined,
                    columnIndex === computedColumns.length - 1 ? 'rounded-r-cp pr-3.5' : undefined,
                    stickyClass(column),
                    rowBackgroundClass(row, index),
                  ]"
                  :style="stickyStyle(column)"
                >
                  <div class="grid min-h-[calc(var(--table-row-height)-var(--table-row-gap))] content-center">
                    <div :class="cellContentClass(column)" :data-overflow-tooltip="column.truncate && !slots[column.key] ? '' : undefined">
                      <slot
                        :name="column.key"
                        :row="row"
                        :value="cellValue(row, column.key)"
                        :display-value="cellDisplayValue(column, row)"
                        :index="index"
                      >
                        {{ cellDisplayValue(column, row) }}
                      </slot>
                    </div>
                  </div>
                </td>
              </tr>
              <Transition v-if="slots.expanded" :css="false" @enter="expandMotion.enter" @leave="expandMotion.leave">
                <tr v-if="rowExpanded[index]!.value">
                  <td
                    :colspan="computedColumns.length"
                    class="rounded-cp border-y-transparent bg-cp-fill-quaternary bg-clip-padding p-0"
                    :class="bodyCellFrameClass"
                  >
                    <div data-expanded-content>
                      <slot name="expanded" :row="row" :index="index" />
                    </div>
                  </td>
                </tr>
              </Transition>
            </template>
          </tbody>
          <tfoot v-if="resize.editing.value">
            <tr class="h-10">
              <td
                v-for="(column, index) in computedColumns" :key="column.key"
                class="sticky bottom-0 border-t border-cp-border-secondary bg-(--cp-table-header-bg) text-center text-cp-text-secondary"
                :class="column.sticky ? 'z-40' : 'z-30'" :style="stickyStyle(column)" data-column-motion :data-column-key="column.key"
              >
                <TableResizeHandle
                  v-if="resize.canResize(column)"
                  :resize="resize" :column="column" :width="measured[index] ?? column.basisWidth"
                  @reset="resetColumnWidth(column.key)"
                />
              </td>
            </tr>
          </tfoot>
        </table>
      </BaseScrollbar>
      <BasePopover
        v-if="overflowCell"
        :model-value="true"
        :anchor-element="overflowCell"
        placement="top"
        role="tooltip"
        class="absolute"
        @update:model-value="!$event && (overflowCell = undefined)"
      >
        <template #trigger />
        <div ref="tooltipContent" class="max-w-[min(24rem,calc(100vw-2rem))] px-3 py-2 text-cp-sm wrap-anywhere">
          {{ overflowText }}
        </div>
      </BasePopover>
      <div v-if="!hasRows" class="grid min-h-0 flex-1 place-items-center overflow-hidden px-4" :class="showHeaderWhenEmpty ? 'absolute inset-x-0 top-(--table-header-height) bottom-0' : undefined">
        <BaseEmpty v-if="!loading" :title="emptyText" surface="none" class="w-full max-w-80" />
      </div>
    </div>
  </div>
</template>
