<script setup lang="ts">
import type { IconPickerOption } from '../types'
import { Check } from '@lucide/vue'
import { useResizeObserver } from '@vueuse/core'
import { computed, nextTick, onMounted, shallowRef, useTemplateRef, watch } from 'vue'
import Popover from '../../BasePopover.vue'
import Scrollbar from '../../BaseScrollbar.vue'
import { isComposingKey } from '../../controls/keyboard'
import IconPickerGlyph from './IconPickerGlyph.vue'

const props = defineProps<{ options: readonly IconPickerOption[], value?: string, label: string }>()
const emit = defineEmits<{ select: [value: string] }>()
const grid = useTemplateRef<HTMLElement>('grid')
const scrollbar = useTemplateRef<InstanceType<typeof Scrollbar>>('scrollbar')
const columns = shallowRef(1)
const pageSize = computed(() => columns.value * 7)
const limit = shallowRef(pageSize.value)
const active = shallowRef<string>()
const rows = computed(() => Array.from(
  { length: Math.ceil(Math.min(limit.value, props.options.length) / columns.value) },
  (_, index) => props.options.slice(index * columns.value, Math.min((index + 1) * columns.value, limit.value)),
))
watch(() => props.options, () => {
  limit.value = pageSize.value
  active.value = props.options.find(option => !option.disabled && option.value === props.value)?.value
    ?? props.options.find(option => !option.disabled)?.value
  void scrollbar.value?.scrollToTop()
}, { immediate: true })

function buttons() {
  return Array.from(grid.value?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])
}

async function syncColumns() {
  const element = grid.value
  if (!element)
    return
  // 由 CSS 按可用宽度排布，语义行和键盘导航沿用浏览器排出的列数
  const count = getComputedStyle(element).gridTemplateColumns.split(' ').length
  if (count === columns.value)
    return
  const focused = document.activeElement
  const value = focused instanceof HTMLButtonElement && element.contains(focused) ? focused.dataset.value : undefined
  columns.value = count
  limit.value = Math.max(limit.value, pageSize.value)
  if (value !== undefined) {
    await nextTick()
    if (!focused?.isConnected)
      focusButton(buttons().find(button => button.dataset.value === value))
  }
}
onMounted(syncColumns)
useResizeObserver(grid, syncColumns)

function focusButton(button?: HTMLButtonElement) {
  if (!button)
    return
  button.focus({ preventScroll: true })
  // 只滚动选项容器，键盘定位不能带动外层表单或弹窗
  const viewport = scrollbar.value?.wrapRef
  if (!viewport)
    return
  const bounds = viewport.getBoundingClientRect()
  const item = button.getBoundingClientRect()
  if (item.top < bounds.top)
    viewport.scrollTop -= bounds.top - item.top
  else if (item.bottom > bounds.bottom)
    viewport.scrollTop += item.bottom - bounds.bottom
}

async function focus(edge: 'first' | 'last' = 'first') {
  const enabled = props.options.filter(option => !option.disabled)
  const option = enabled.find(option => option.value === props.value) ?? enabled.at(edge === 'last' ? -1 : 0)
  if (!option)
    return
  limit.value = Math.max(limit.value, props.options.indexOf(option) + 1)
  await nextTick()
  focusButton(buttons().find(button => button.dataset.value === option.value))
}

function loadMore(direction: string) {
  if (direction === 'bottom')
    limit.value = Math.min(limit.value + pageSize.value, props.options.length)
}

async function keydown(event: KeyboardEvent) {
  if (isComposingKey(event) || event.altKey || event.metaKey || event.shiftKey || (event.ctrlKey && !['Home', 'End'].includes(event.key)))
    return
  const origin = event.target
  if (!(origin instanceof HTMLButtonElement) || !buttons().includes(origin))
    return
  if (event.key === 'End' && event.ctrlKey) {
    event.preventDefault()
    limit.value = props.options.length
    await nextTick()
  }
  else if (event.key === 'ArrowDown' && buttons().slice(-columns.value).includes(origin) && props.options.slice(limit.value).some(option => !option.disabled)) {
    event.preventDefault()
    loadMore('bottom')
    await nextTick()
  }
  const rect = origin.getBoundingClientRect()
  const candidates = buttons().map(button => ({ button, rect: button.getBoundingClientRect() }))
  let target: HTMLButtonElement | undefined
  if (event.key === 'Home' || event.key === 'End') {
    const row = event.ctrlKey ? candidates : candidates.filter(item => Math.abs(item.rect.top - rect.top) < 1)
    target = row.at(event.key === 'Home' ? 0 : -1)?.button
  }
  else if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) {
    const horizontal = event.key === 'ArrowLeft' || event.key === 'ArrowRight'
    const forward = event.key === 'ArrowRight' || event.key === 'ArrowDown'
    const start = horizontal ? 'left' : 'top'
    const end = horizontal ? 'right' : 'bottom'
    const crossStart = horizontal ? 'top' : 'left'
    const crossEnd = horizontal ? 'bottom' : 'right'
    target = candidates.filter(item => item.button !== origin)
      .map(item => ({
        ...item,
        gap: forward ? item.rect[start] - rect[end] : rect[start] - item.rect[end],
        overlap: item.rect[crossStart] < rect[crossEnd] && item.rect[crossEnd] > rect[crossStart],
        offset: Math.abs(item.rect[crossStart] + item.rect[crossEnd] - rect[crossStart] - rect[crossEnd]) / 2,
      }))
      .filter(item => item.gap >= -1)
      .sort((a, b) => Number(b.overlap) - Number(a.overlap) || (a.gap + 2 * a.offset) - (b.gap + 2 * b.offset))[0]
      ?.button
  }
  if (target) {
    event.preventDefault()
    focusButton(target)
  }
}

defineExpose({ focus })
</script>

<template>
  <Scrollbar ref="scrollbar" max-height="15rem" class="flex min-h-0 flex-col" @end-reached="loadMore">
    <div ref="grid" role="grid" tabindex="-1" :aria-label="label" :aria-rowcount="Math.ceil(options.length / columns)" :aria-colcount="columns" class="grid grid-cols-[repeat(auto-fill,minmax(min(100%,3rem),1fr))] gap-1 p-1.5" @keydown="keydown">
      <div v-for="(row, index) in rows" :key="row[0]!.value" role="row" :aria-rowindex="index + 1" class="col-span-full grid grid-cols-subgrid">
        <div v-for="option in row" :key="option.value" role="gridcell" :aria-selected="value === option.value" class="min-w-0">
          <Popover trigger="hover" placement="top" role="tooltip" :disabled="option.disabled" class="w-full">
            <template #trigger>
              <button
                type="button" :aria-label="option.label" :data-value="option.value" :disabled="option.disabled"
                :tabindex="active === option.value ? 0 : -1"
                class="relative flex size-10 w-full items-center justify-center rounded-cp-sm border-0 outline-none transition-colors motion-reduce:transition-none focus-visible:ring-2 focus-visible:ring-cp-control-outline"
                :class="option.disabled ? 'cursor-not-allowed bg-transparent text-cp-text-disabled' : value === option.value ? 'cursor-pointer bg-cp-control-item-bg-active text-cp-primary-text' : 'cursor-pointer bg-transparent text-cp-text hover:bg-cp-bg-text-hover'"
                @focus="active = option.value" @click="emit('select', option.value)"
              >
                <IconPickerGlyph :icon="option.icon" />
                <Check v-if="value === option.value" class="absolute right-0.5 bottom-0.5 size-2.5" aria-hidden="true" />
              </button>
            </template>
            <span class="block max-w-48 px-2 py-1 text-cp-xs">{{ option.label }}</span>
          </Popover>
        </div>
      </div>
    </div>
  </Scrollbar>
</template>
