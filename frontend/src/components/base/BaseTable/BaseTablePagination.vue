<script setup lang="ts">
import type { ComponentSize } from '../controls/types'
import type { BaseTablePagination, PagerItem } from './pagination'
import { ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight, Ellipsis } from '@lucide/vue'
import { useRafFn, useResizeObserver } from '@vueuse/core'
import { computed, shallowRef, TransitionGroup, useTemplateRef, watch } from 'vue'
import { t } from '@/i18n'

import BaseIconButton from '../BaseIconButton.vue'
import BaseSelect from '../BaseSelect.vue'
import { useComponentSize } from '../controls/size'
import {
  getCurrentPage,
  getPagerItems,
  getPageSizeOptions,
  getTotalPages,
  PAGE_JUMP,
} from './pagination'

const props = defineProps<{
  size?: ComponentSize
  hideOnSinglePage?: boolean
  pagination: BaseTablePagination
  loading: boolean
}>()

const emit = defineEmits<{
  pageChange: [page: number]
  pageSizeChange: [pageSize: number]
}>()

const componentSize = useComponentSize(() => props.size, 'sm')
const pageSizeClasses = {
  sm: 'h-cp-control-sm min-w-cp-control-sm text-xs',
  md: 'h-cp-control min-w-cp-control text-cp',
  lg: 'h-cp-control-lg min-w-cp-control-lg text-cp-lg',
}

const totalPages = computed(() => getTotalPages(props.pagination))
const currentPage = computed(() => getCurrentPage(props.pagination, totalPages.value))
const pageSizeOptions = computed(() => getPageSizeOptions(props.pagination, count => t('ui.rowsPerPage', { count })))
const pagerItems = computed(() => getPagerItems(totalPages.value, currentPage.value))
const adjacentPagerItems = computed(() => {
  const count = Math.min(3, totalPages.value)
  const start = Math.max(1, Math.min(currentPage.value - 1, totalPages.value - count + 1))
  return Array.from({ length: count }, (_, index) => start + index)
})
const compactPagerItems = computed<PagerItem[]>(() => {
  const total = totalPages.value
  const current = currentPage.value
  if (total <= 5)
    return Array.from({ length: total }, (_, index) => index + 1)
  if (current <= 3)
    return [1, 2, 3, 'next', total]
  if (current >= total - 2)
    return [1, 'prev', total - 2, total - 1, total]
  return [1, 'prev', current, 'next', total]
})

const controlsRef = useTemplateRef<HTMLElement>('controls')
const totalLabelRef = useTemplateRef<HTMLElement>('totalLabel')
const sizeControlRef = useTemplateRef<HTMLElement>('sizeControl')
const pagerRef = useTemplateRef<HTMLElement>('pager')
const pagerGroupRefs = useTemplateRef<HTMLElement[]>('pagerGroup')
const activePagerVariant = shallowRef(0)
const showPageSize = shallowRef(true)

// 页码位数和字体都会影响宽度，沿用已有密度方案并按实际占用空间选择
function updatePagerLayout() {
  const controls = controlsRef.value
  const sizeControl = sizeControlRef.value
  const pager = pagerRef.value
  const groups = pagerGroupRefs.value
  if (!controls?.clientWidth || !sizeControl || !pager || !groups?.length)
    return

  const widths = groups.map(group => group.getBoundingClientRect().width)
  const navigationWidth = pager.getBoundingClientRect().width - widths[activePagerVariant.value]!
  const gap = Number.parseFloat(getComputedStyle(controls).columnGap)
  const hasTotal = totalLabelRef.value && getComputedStyle(totalLabelRef.value).display !== 'none'
  const spaceWithSize = controls.clientWidth - sizeControl.getBoundingClientRect().width - gap * (hasTotal ? 2 : 1) - navigationWidth
  showPageSize.value = widths[0]! <= spaceWithSize
  const available = showPageSize.value ? spaceWithSize : controls.clientWidth - gap * (hasTotal ? 1 : 0) - navigationWidth
  activePagerVariant.value = widths.reduce((selected, width, index) => width <= available ? index : selected, 0)
}

// 下一帧再切换布局，避免在 ResizeObserver 通知中再次改变被观察元素尺寸
const { pause: pauseLayout, resume: scheduleLayout } = useRafFn(() => {
  pauseLayout()
  updatePagerLayout()
}, { immediate: false })
useResizeObserver(() => [controlsRef.value, sizeControlRef.value, pagerRef.value, ...(pagerGroupRefs.value ?? [])], scheduleLayout)

const pageSizeModel = computed({
  get: () => String(props.pagination.pageSize),
  set: (value: string) => {
    if (props.loading) {
      return
    }

    const pageSize = Number(value)
    if (Number.isFinite(pageSize) && pageSize > 0 && pageSize !== props.pagination.pageSize) {
      emit('pageSizeChange', pageSize)
    }
  },
})

watch(totalPages, (count) => {
  if (props.pagination.currentPage > count)
    emit('pageChange', count)
})

function goToPage(target: number) {
  const page = Math.max(1, Math.min(target, totalPages.value))
  if (props.loading || page < 1 || page > totalPages.value || page === currentPage.value) {
    return
  }

  emit('pageChange', page)
}

function paginationPageClass(page: number) {
  return [
    pageSizeClasses[componentSize.value],
    'inline-flex items-center justify-center rounded-cp border-0 px-2 font-bold leading-none transition-colors duration-cp-fast ease-cp-standard outline-none',
    page === currentPage.value
      ? 'cursor-default bg-(--cp-pagination-active-bg) text-(--cp-pagination-active-color)'
      : 'cursor-pointer bg-cp-fill-quaternary text-cp-text hover:bg-cp-bg-text-hover focus-visible:ring-2 focus-visible:ring-cp-control-outline focus-visible:ring-offset-2 focus-visible:ring-offset-cp-bg-container',
  ]
}
</script>

<template>
  <footer
    v-if="!hideOnSinglePage || totalPages > 1"
    class="@container/pagination mt-2 min-h-10 min-w-0 shrink-0 px-0 py-1"
  >
    <div
      ref="controls"
      class="grid min-w-0 items-center gap-2 @min-[36rem]/pagination:gap-3"
      :class="showPageSize ? 'grid-cols-[auto_minmax(0,1fr)] @min-[36rem]/pagination:grid-cols-[minmax(0,1fr)_auto_auto]' : 'grid-cols-1 @min-[36rem]/pagination:grid-cols-[minmax(0,1fr)_auto]'"
    >
      <span ref="totalLabel" class="hidden min-w-0 truncate text-cp-sm font-emphasis text-cp-text-secondary @min-[36rem]/pagination:block">
        {{ t('ui.total', { count: pagination.total }) }}
      </span>
      <div ref="sizeControl" class="w-28 shrink-0" :class="showPageSize ? undefined : 'pointer-events-none invisible fixed'">
        <BaseSelect
          v-if="showPageSize"
          v-model="pageSizeModel"
          :aria-label="t('ui.pageSize')"
          :options="pageSizeOptions"
          :disabled="loading"
          :size="componentSize"
          class="w-full"
        />
      </div>

      <nav
        ref="pager"
        :aria-label="t('ui.pagination')"
        class="flex shrink-0 items-center justify-self-end gap-2"
      >
        <BaseIconButton
          variant="secondary"
          :size="componentSize"
          :disabled="loading || currentPage <= 1"
          :label="t('ui.previous')"
          @click="goToPage(currentPage - 1)"
        >
          <ChevronLeft class="size-4" />
        </BaseIconButton>

        <div
          v-for="(items, variant) in [[currentPage], adjacentPagerItems, compactPagerItems, pagerItems]"
          :key="variant"
          class="shrink-0"
          :class="variant === activePagerVariant ? undefined : 'pointer-events-none invisible fixed size-0 overflow-hidden'"
          :inert="variant !== activePagerVariant || undefined"
        >
          <!-- 隐藏方案保留实际尺寸供测量，外层隔离溢出与交互 -->
          <div ref="pagerGroup" class="flex w-max items-center gap-2">
            <component
              :is="variant === activePagerVariant ? TransitionGroup : 'div'"
              v-bind="variant === activePagerVariant ? { name: 'cp-pagination', leaveActiveClass: 'hidden' } : { class: 'contents' }"
            >
              <span v-for="item in items" :key="item" class="flex">
                <BaseIconButton
                  v-if="typeof item !== 'number'"
                  :size="componentSize"
                  :disabled="loading"
                  :class="loading ? undefined : 'group/jump'"
                  :label="t(item === 'prev' ? 'ui.previousPages' : 'ui.nextPages', { count: PAGE_JUMP })"
                  @click="goToPage(currentPage + (item === 'prev' ? -PAGE_JUMP : PAGE_JUMP))"
                >
                  <Ellipsis aria-hidden="true" class="group-hover/jump:hidden group-focus-visible/jump:hidden" />
                  <component :is="item === 'prev' ? ChevronsLeft : ChevronsRight" aria-hidden="true" class="hidden group-hover/jump:block group-focus-visible/jump:block" />
                </BaseIconButton>
                <button
                  v-else
                  type="button"
                  :class="paginationPageClass(item)"
                  :disabled="loading || item === currentPage"
                  :aria-current="item === currentPage ? 'page' : undefined"
                  @click="goToPage(item)"
                >
                  {{ item }}
                </button>
              </span>
            </component>
          </div>
        </div>

        <BaseIconButton
          variant="secondary"
          :size="componentSize"
          :disabled="loading || currentPage >= totalPages"
          :label="t('ui.next')"
          @click="goToPage(currentPage + 1)"
        >
          <ChevronRight class="size-4" />
        </BaseIconButton>
      </nav>
    </div>
  </footer>
</template>

<style scoped>
.cp-pagination-move {
  transition: transform var(--cp-motion-fast) var(--cp-ease-standard);
}

/* 首页跟随上一页按钮一起定位，避免省略号收起时两者重叠 */
.cp-pagination-move:first-child {
  transition-duration: 0s;
}

.cp-pagination-enter-active {
  transition: opacity var(--cp-motion-fast) var(--cp-ease-standard);
}

@media (prefers-reduced-motion: no-preference) {
  .cp-pagination-enter-from {
    opacity: 0;
  }
}
</style>
