<script setup lang="ts">
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from '@lucide/vue'
import { useEventListener, useResizeObserver } from '@vueuse/core'
import { nextTick, onBeforeUnmount, onMounted, shallowRef, useId, useTemplateRef, watch } from 'vue'
import { t } from '@/i18n'

import BaseIconButton from '../BaseIconButton.vue'
import BaseScrollbar from '../BaseScrollbar.vue'
import { useEscapeLayer } from '../controls/keyboard'
import { lockBodyScroll, unlockBodyScroll } from './bodyScrollLock'
import { useModalDrag } from './useModalDrag'

type ModalSize = 'sm' | 'md' | 'lg' | 'xl'
type ModalTone = 'neutral' | 'info' | 'warning' | 'danger' | 'success'

const props = withDefaults(
  defineProps<{
    title: string
    description?: string
    size?: ModalSize
    tone?: ModalTone
    bodyScrollable?: boolean
    dismissible?: boolean
    closeOnEscape?: boolean
    maxWidth?: string
    draggable?: boolean
    role?: 'dialog' | 'alertdialog'
  }>(),
  {
    description: undefined,
    size: 'md',
    tone: 'neutral',
    bodyScrollable: true,
    dismissible: true,
    closeOnEscape: true,
    maxWidth: undefined,
    draggable: true,
    role: 'dialog',
  },
)

const emit = defineEmits<{ afterLeave: [] }>()
const open = defineModel<boolean>({ default: false })
const rendered = shallowRef(false)
let entered = false
const panel = useTemplateRef<HTMLElement>('panel')
const titleId = useId()
const descriptionId = useId()
const { cancelDrag, constrainPosition, handlePointerDown, isDragging, resetPosition } = useModalDrag(
  panel,
  () => props.draggable,
)
let previouslyFocused: HTMLElement | null = null
let ownsScrollLock = false

// 内容分段可能在弹窗打开期间改变面板高度；拖拽偏移必须随尺寸重新约束到视口内。
useResizeObserver(panel, () => {
  if (open.value)
    constrainPosition()
})

const focusableSelector = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(',')

const sizeClasses: Record<ModalSize, string> = {
  sm: 'max-w-md',
  md: 'max-w-xl',
  lg: 'max-w-3xl',
  xl: 'max-w-5xl',
}

const iconMap = {
  neutral: Info,
  info: Info,
  warning: AlertTriangle,
  danger: AlertCircle,
  success: CheckCircle2,
}

const toneClasses: Record<ModalTone, { iconBg: string, icon: string }> = {
  neutral: {
    iconBg: 'bg-cp-fill-quaternary',
    icon: 'text-cp-text-secondary',
  },
  info: {
    iconBg: 'bg-cp-info-container',
    icon: 'text-cp-info',
  },
  warning: {
    iconBg: 'bg-cp-warning-container',
    icon: 'text-cp-warning',
  },
  danger: {
    iconBg: 'bg-cp-error-container',
    icon: 'text-cp-error',
  },
  success: {
    iconBg: 'bg-cp-success-container',
    icon: 'text-cp-success',
  },
}

function closeModal() {
  if (!props.dismissible)
    return
  open.value = false
}

function afterLeave() {
  if (open.value || !ownsScrollLock)
    return
  entered = false
  rendered.value = false
  resetPosition()
  releaseScrollLock()
  restorePreviousFocus()
  emit('afterLeave')
}

function focusableElements() {
  return Array.from(panel.value?.querySelectorAll<HTMLElement>(focusableSelector) ?? []).filter(
    element => !element.hidden,
  )
}

const handleEscape = useEscapeLayer(() => open.value, () => {
  if (!props.closeOnEscape || !props.dismissible)
    return false
  closeModal()
})

useEventListener(panel, 'focusout', async (event) => {
  if (event.relatedTarget || !open.value)
    return
  await nextTick()
  if (open.value && document.activeElement === document.body)
    panel.value?.focus({ preventScroll: true })
})

function handleKeydown(event: KeyboardEvent) {
  if (event.defaultPrevented || !open.value)
    return
  if (event.key === 'Escape')
    return handleEscape(event)
  if (event.key !== 'Tab')
    return

  const focusable = focusableElements()
  if (focusable.length === 0) {
    event.preventDefault()
    panel.value?.focus()
    return
  }
  const first = focusable[0]
  const last = focusable[focusable.length - 1]
  if (!panel.value?.contains(document.activeElement)) {
    event.preventDefault()
    if (event.shiftKey)
      last?.focus()
    else first?.focus()
  }
  else if (event.shiftKey && document.activeElement === first) {
    event.preventDefault()
    last?.focus()
  }
  else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault()
    first?.focus()
  }
}

function acquireScrollLock() {
  if (ownsScrollLock)
    return
  ownsScrollLock = true
  lockBodyScroll()
}

function releaseScrollLock() {
  if (!ownsScrollLock)
    return
  ownsScrollLock = false
  unlockBodyScroll()
}

function restorePreviousFocus() {
  if (previouslyFocused?.isConnected && (document.activeElement === document.body || panel.value?.contains(document.activeElement)))
    previouslyFocused.focus({ preventScroll: true })
  previouslyFocused = null
}

onMounted(() => {
  watch(open, async (isOpen) => {
    if (isOpen) {
      if (!ownsScrollLock)
        previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null
      rendered.value = true
      acquireScrollLock()
      await nextTick()
      if (!open.value)
        return
      const first = focusableElements()[0]
      if (first)
        first.focus()
      else panel.value?.focus()
      return
    }
    cancelDrag()
    // No transition runs when opening and closing before the first rendered frame.
    if (!entered)
      afterLeave()
  }, { immediate: true })
})

onBeforeUnmount(() => {
  releaseScrollLock()
  restorePreviousFocus()
})
defineExpose({ focus: () => panel.value?.focus() })
</script>

<template>
  <Teleport to="body">
    <Transition name="cp-modal" persisted @before-enter="entered = true" @after-leave="afterLeave">
      <div
        v-if="rendered"
        v-show="open"
        :inert="!open"
        class="fixed inset-0 z-50 grid grid-cols-1 place-items-center overflow-hidden bg-cp-bg-mask p-3 backdrop-filter-(--cp-modal-mask-filter) sm:p-6 [@media(prefers-reduced-transparency:reduce)]:backdrop-filter-none"
        role="presentation"
        @keydown="handleKeydown"
      >
        <button
          type="button"
          tabindex="-1"
          :aria-label="t('ui.closeDialog')"
          class="absolute inset-0 cursor-default border-0 bg-transparent p-0"
          @click="closeModal"
        />
        <section
          ref="panel"
          class="cp-modal-panel relative grid max-h-[calc(100dvh-1.5rem)] w-full min-w-0 overflow-hidden rounded-cp-modal bg-cp-modal-bg shadow-cp-modal sm:max-h-[calc(100dvh-3rem)]"
          :class="[
            sizeClasses[size],
            $slots.default ? 'grid-rows-[auto_minmax(0,1fr)_auto]' : 'grid-rows-[auto_auto]',
            isDragging ? 'cp-modal-panel--dragging' : undefined,
          ]"
          :style="maxWidth ? { maxWidth } : undefined"
          :role="role"
          aria-modal="true"
          :aria-labelledby="titleId"
          :aria-describedby="description ? descriptionId : undefined"
          tabindex="-1"
        >
          <header
            class="cp-modal-header grid shrink-0 gap-3 p-4 pb-0 sm:gap-4 sm:p-6 sm:pb-0"
            :class="[
              tone === 'neutral'
                ? 'grid-cols-[minmax(0,1fr)_28px]'
                : 'grid-cols-[auto_minmax(0,1fr)_28px]',
              description ? 'items-start' : 'items-center',
              draggable ? 'cp-modal-header--draggable' : undefined,
            ]"
            @pointerdown="handlePointerDown"
          >
            <span
              v-if="tone !== 'neutral'"
              class="inline-flex size-11 items-center justify-center rounded-cp"
              :class="$slots.icon ? 'bg-cp-fill-quaternary' : toneClasses[tone].iconBg"
            >
              <slot name="icon">
                <component :is="iconMap[tone]" :size="18" :class="toneClasses[tone].icon" />
              </slot>
            </span>
            <div class="min-w-0">
              <h2 :id="titleId" class="relative top-px m-0 text-lg leading-[1.15] font-heavy text-cp-text">
                {{ title }}
              </h2>
              <p
                v-if="description"
                :id="descriptionId"
                class="mt-1 mb-0 text-cp leading-[1.45] font-semibold text-cp-text-secondary"
              >
                {{ description }}
              </p>
            </div>
            <BaseIconButton
              :label="t('common.actions.close')"
              size="sm"
              variant="ghost"
              :disabled="!dismissible"
              @click="closeModal"
            >
              <X :size="16" />
            </BaseIconButton>
          </header>
          <div v-if="$slots.default" class="min-h-0 overflow-hidden px-3.25 py-3.25 sm:px-5.25 sm:py-5.25" :class="!bodyScrollable && 'flex flex-col'">
            <BaseScrollbar
              v-if="bodyScrollable"
              class="h-full -mr-2 pr-2 sm:-mr-3 sm:pr-3"
            >
              <div class="p-0.75">
                <slot />
              </div>
            </BaseScrollbar>
            <div v-else class="flex min-h-0 flex-col p-0.75">
              <slot />
            </div>
          </div>
          <footer
            v-if="$slots.footer"
            class="flex shrink-0 flex-wrap justify-end gap-2 px-4 pb-4 sm:gap-3 sm:px-6 sm:pb-6"
          >
            <slot name="footer" />
          </footer>
        </section>
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
/* 外层透明度会阻断子元素对页面的背景采样，遮罩直接过渡底色和模糊 */
.cp-modal-enter-active,
.cp-modal-leave-active {
  transition-property: background-color, backdrop-filter;
  transition-duration: var(--cp-motion-base);
  transition-timing-function: var(--cp-ease-enter);
}

.cp-modal-leave-active {
  transition-timing-function: var(--cp-ease-leave);
}

.cp-modal-enter-active .cp-modal-panel,
.cp-modal-leave-active .cp-modal-panel {
  transition-property: opacity, transform;
  transition-duration: inherit;
  transition-timing-function: inherit;
}

.cp-modal-enter-from,
.cp-modal-leave-to {
  background-color: transparent;
  backdrop-filter: none;
}

.cp-modal-enter-from .cp-modal-panel {
  opacity: 0;
  transform: translate3d(0, 8px, 0) scale(0.985);
}

.cp-modal-leave-to .cp-modal-panel {
  opacity: 0;
  transform: translate3d(0, 4px, 0) scale(0.99);
}

.cp-modal-header--draggable {
  cursor: move;
  touch-action: none;
  user-select: none;
}

.cp-modal-panel--dragging .cp-modal-header {
  cursor: grabbing;
}

@media (prefers-reduced-motion: reduce) {
  .cp-modal-enter-active,
  .cp-modal-leave-active,
  .cp-modal-enter-active .cp-modal-panel,
  .cp-modal-leave-active .cp-modal-panel {
    transition: none;
  }
}
</style>
