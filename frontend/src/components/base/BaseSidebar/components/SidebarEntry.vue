<script setup lang="ts">
import type { SidebarItem } from '../types'
import { ChevronDown } from '@lucide/vue'
import { computed, nextTick, useTemplateRef } from 'vue'
import Popover from '../../BasePopover.vue'

const props = withDefaults(defineProps<{
  item: SidebarItem
  active: boolean
  collapsed: boolean
  nested?: boolean
  expandable?: boolean
  expanded?: boolean
  controls?: string
  disabled?: boolean
}>(), {
  nested: false,
  expandable: false,
  expanded: false,
  disabled: false,
})

const emit = defineEmits<{
  activate: []
  select: [index: string]
}>()
const flyout = computed(() => props.collapsed && props.expandable && !props.item.disabled)
const label = computed(() => props.collapsed && props.item.children?.length === 1 ? props.item.children[0]?.label : props.item.label)
const trigger = useTemplateRef<HTMLButtonElement>('trigger')
const group = useTemplateRef<HTMLElement>('group')

function choices() {
  return Array.from(group.value?.querySelectorAll<HTMLButtonElement>('button:enabled') ?? [])
}

async function enterGroup(event: KeyboardEvent, open: boolean, toggle: () => void) {
  if (!flyout.value || !['Enter', ' ', 'ArrowDown', 'ArrowUp', 'ArrowRight'].includes(event.key))
    return
  event.preventDefault()
  if (!open)
    toggle()
  await nextTick()
  choices().at(event.key === 'ArrowUp' ? -1 : 0)?.focus({ preventScroll: true })
}

function navigate(event: KeyboardEvent, close: () => void) {
  if (['Escape', 'ArrowLeft', 'Tab'].includes(event.key)) {
    if (event.key !== 'Tab') {
      event.preventDefault()
      event.stopPropagation()
    }
    // Teleport 面板不在导航的 Tab 顺序中，先回到父项再让浏览器继续。
    trigger.value?.focus({ preventScroll: true })
    close()
    return
  }
  const items = choices()
  if (!items.length)
    return
  const current = items.indexOf(event.currentTarget as HTMLButtonElement)
  let index: number
  switch (event.key) {
    case 'Home':
      index = 0
      break
    case 'End':
      index = items.length - 1
      break
    case 'ArrowDown':
      index = (current + 1) % items.length
      break
    case 'ArrowUp':
      index = current <= 0 ? items.length - 1 : current - 1
      break
    default: return
  }
  event.preventDefault()
  items[index]?.focus()
}
</script>

<template>
  <Popover
    :trigger="flyout ? 'hover-click' : 'hover'" placement="right" :role="flyout ? 'dialog' : 'tooltip'"
    :hover-delay="flyout ? 300 : 800" :hover-close-delay="flyout ? 300 : 200"
    :disabled="!collapsed" :enterable="flyout" class="relative z-10 w-full"
  >
    <template #trigger="{ close, open, id, toggle }">
      <button
        ref="trigger"
        type="button"
        class="relative inline-flex w-full cursor-pointer items-center rounded-cp border-0 bg-transparent transition-colors duration-200 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-cp-control-outline disabled:cursor-not-allowed disabled:text-cp-text-disabled motion-reduce:transition-none"
        :class="[
          nested ? 'h-10 gap-2 px-3 text-left text-cp-sm' : 'h-10 text-cp leading-[1.15]',
          collapsed ? 'justify-center' : nested ? '' : 'gap-2.5 px-3',
          active ? 'font-semibold text-cp-primary-text motion-safe:hover:delay-(--cp-motion-slow)' : 'font-normal text-cp-text-secondary enabled:hover:bg-cp-menu-item-hover-bg enabled:hover:text-cp-text',
        ]"
        :disabled="disabled || item.disabled"
        :aria-label="collapsed ? label : undefined"
        :aria-current="active && !expandable ? 'page' : undefined"
        :aria-expanded="flyout ? open : expandable && !collapsed ? expanded : undefined"
        :aria-controls="flyout && open ? id : expandable && !collapsed ? controls : undefined"
        @keydown="enterGroup($event, open, toggle)"
        @click="if (!flyout) { close(); emit('activate') }"
      >
        <component :is="item.icon" v-if="item.icon" class="shrink-0" :size="nested ? 16 : 18" />
        <span
          data-sidebar-label
          class="min-w-0 overflow-hidden whitespace-nowrap text-left motion-reduce:transition-none"
          :class="[
            collapsed ? 'pointer-events-none w-0' : 'flex-1 truncate',
            nested ? undefined : 'transition-[opacity,transform] duration-200',
          ]"
          :aria-hidden="collapsed || undefined"
        >
          {{ item.label }}
        </span>
        <ChevronDown
          v-if="expandable && !collapsed"
          class="size-4 shrink-0 transition-transform duration-200 motion-reduce:transition-none"
          :class="expanded ? undefined : '-rotate-90'"
        />
      </button>
    </template>
    <template #default="{ close }">
      <div v-if="flyout" ref="group" class="grid min-w-36 gap-1 p-1" role="group" :aria-label="item.label">
        <button
          v-for="child in item.children" :key="child.index" type="button" :disabled="child.disabled"
          class="flex items-center gap-2 rounded-cp px-3 py-2 text-left text-cp-sm whitespace-nowrap enabled:hover:bg-cp-menu-item-hover-bg disabled:text-cp-text-disabled"
          @keydown="navigate($event, close)"
          @click="close(); emit('select', child.index)"
        >
          <component :is="child.icon" v-if="child.icon" :size="16" />
          {{ child.label }}
        </button>
      </div>
      <span v-else class="block px-3 py-2 text-cp-sm whitespace-nowrap">{{ label }}</span>
    </template>
  </Popover>
</template>
