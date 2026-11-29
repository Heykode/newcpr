<script setup lang="ts">
import type { IconPickerOption } from '../types'
import { Check } from '@lucide/vue'
import { computed, nextTick, shallowRef, useTemplateRef, watch } from 'vue'
import Popover from '../../BasePopover.vue'
import Scrollbar from '../../BaseScrollbar.vue'
import { isComposingKey } from '../../controls/keyboard'

const props = defineProps<{ options: readonly IconPickerOption[], value?: string, label: string }>()
const emit = defineEmits<{ select: [value: string] }>()
const grid = useTemplateRef<HTMLElement>('grid')
const scrollbar = useTemplateRef<InstanceType<typeof Scrollbar>>('scrollbar')
const columns = 6
const pageSize = 48
const limit = shallowRef(pageSize)
const active = shallowRef<string>()
const rows = computed(() => Array.from(
  { length: Math.ceil(Math.min(limit.value, props.options.length) / columns) },
  (_, index) => props.options.slice(index * columns, (index + 1) * columns),
))
watch(() => props.options, () => {
  limit.value = pageSize
  active.value = props.options.find(option => !option.disabled && option.value === props.value)?.value
    ?? props.options.find(option => !option.disabled)?.value
  void scrollbar.value?.scrollToTop()
}, { immediate: true })

function buttons() {
  return Array.from(grid.value?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])
}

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
    limit.value = Math.min(limit.value + pageSize, props.options.length)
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
  else if (event.key === 'ArrowDown' && buttons().slice(-columns).includes(origin) && props.options.slice(limit.value).some(option => !option.disabled)) {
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
    <div ref="grid" role="grid" tabindex="-1" :aria-label="label" :aria-rowcount="Math.ceil(options.length / columns)" :aria-colcount="columns" class="grid gap-1 p-1.5" @keydown="keydown">
      <div v-for="(row, index) in rows" :key="row[0]!.value" role="row" :aria-rowindex="index + 1" class="grid grid-cols-6 gap-1">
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
                <component :is="option.icon" class="size-5" aria-hidden="true" />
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
