<script setup lang="ts">
import type { CSSProperties } from 'vue'
import type { PopoverPlacement } from './BasePopover/types'
import { onClickOutside, useEventListener, whenever } from '@vueuse/core'
import { clamp } from 'es-toolkit'
import { computed, nextTick, onBeforeUnmount, ref, shallowRef, useAttrs, useId, watch } from 'vue'
import { fitFloatingPanel, supportsAnchorPosition, useFloatingPositionUpdates } from './controls/floating-position'
import { useEscapeLayer } from './controls/keyboard'
import { activateOverlay, deactivateOverlay, useOverlayOwner } from './controls/overlay-owner'

type PopoverTrigger = 'click' | 'hover' | 'hover-click'
type PopoverSide = 'top' | 'right' | 'bottom' | 'left'
type PopoverArrowSurfaceClass = string | Partial<Record<PopoverSide, string>>

interface PopoverPoint {
  left: number
  top: number
}

interface PopoverPosition {
  placement: PopoverPlacement
  point: PopoverPoint
}

defineOptions({
  inheritAttrs: false,
})

const props = withDefaults(
  defineProps<{
    teleported?: boolean
    placement?: PopoverPlacement
    trigger?: PopoverTrigger
    offset?: number
    showArrow?: boolean
    disabled?: boolean
    /** 包含 hover 的触发方式打开弹窗的延迟（毫秒）；click 触发不生效。 */
    hoverDelay?: number
    hoverCloseDelay?: number
    enterable?: boolean
    role?: 'tooltip' | 'dialog'
    anchorElement?: HTMLElement | null
    hoverElement?: HTMLElement | null
    animatePosition?: boolean
    transition?: string
    /** 箭头贴合不同内容边缘时使用的表面类；字符串表示所有边缘共用。 */
    arrowSurfaceClass?: PopoverArrowSurfaceClass
  }>(),
  {
    teleported: true,
    placement: 'bottom-end',
    enterable: true,
    role: undefined,
    trigger: 'click',
    offset: 6,
    showArrow: true,
    disabled: false,
    hoverDelay: 400,
    hoverCloseDelay: 90,
    anchorElement: null,
    hoverElement: null,
    animatePosition: false,
    transition: 'cp-fade',
  },
)

const emit = defineEmits<{ closed: [] }>()
const panelId = `cp-popover-${useId()}`
let previouslyFocused: HTMLElement | null = null
const open = defineModel<boolean>({ default: false })
const owner = useOverlayOwner(closePopover)
const attrs = useAttrs()

const rootRef = ref<HTMLElement | null>(null)
const popoverRef = ref<HTMLElement | null>(null)
const leavingStyle = new WeakMap<HTMLElement, string>()
const popoverStyle = ref<CSSProperties>({})
const popoverArrowStyle = ref<CSSProperties>({})
const popoverPlacement = shallowRef<PopoverPlacement>(props.placement)
const hoverCloseTimer = shallowRef<number>()
const hoverOpenTimer = shallowRef<number>()
const referenceElement = computed(() => props.anchorElement ?? rootRef.value)
const anchorName = `--cp-popover-${useId()}`
watch(referenceElement, (element, _, onCleanup) => {
  if (!supportsAnchorPosition || !element)
    return
  const previous = element.style.getPropertyValue('anchor-name')
  element.style.setProperty('anchor-name', previous && previous !== 'none' ? `${previous}, ${anchorName}` : anchorName)
  onCleanup(() => {
    const names = element.style.getPropertyValue('anchor-name').split(',').map(name => name.trim()).filter(name => name !== anchorName)
    if (names.length)
      element.style.setProperty('anchor-name', names.join(', '))
    else element.style.removeProperty('anchor-name')
  })
})
const tooltipScrollTarget = computed(() => props.role === 'tooltip' && (open.value || hoverOpenTimer.value !== undefined) && typeof window !== 'undefined' ? window : null)
const viewportTarget = computed(() => (open.value && typeof window !== 'undefined' ? window : null))

const popoverClasses = computed(() => [
  'fixed z-50 overflow-visible rounded-cp-lg border-0 bg-cp-bg-elevated text-left text-cp-text shadow-cp-popover',
  props.animatePosition
    ? 'transition-[left,top] duration-cp-base ease-cp-enter'
    : undefined,
])
const popoverArrowSurfaceClass = computed(() => {
  if (typeof props.arrowSurfaceClass === 'string')
    return props.arrowSurfaceClass

  return props.arrowSurfaceClass?.[popoverArrowEdge(popoverPlacement.value)] ?? 'bg-inherit'
})

function updatePopoverPosition() {
  const anchorElement = props.anchorElement ?? rootRef.value
  if (!open.value || !anchorElement)
    return

  const viewportPadding = 8
  const triggerRect = anchorElement.getBoundingClientRect()
  const panelRect = popoverRef.value?.getBoundingClientRect()
  const panelWidth = panelRect?.width ?? 0
  const panelHeight = panelRect?.height ?? 0
  const position = choosePopoverPosition({
    placement: props.placement,
    triggerRect,
    panelWidth,
    panelHeight,
    offset: props.offset,
    showArrow: props.showArrow,
    viewportPadding,
  })
  popoverPlacement.value = position.placement
  const { left, top, style } = fitFloatingPanel(triggerRect, anchorName, { ...position.point, width: panelWidth, height: panelHeight })
  popoverStyle.value = style
  popoverArrowStyle.value = popoverArrowPosition({
    placement: position.placement,
    triggerRect,
    panelWidth,
    panelHeight,
    left,
    top,
  })
}

function popoverArrowEdge(placement: PopoverPlacement): PopoverSide {
  const placementSide = placement.split('-')[0] as PopoverSide
  const oppositeSide: Record<PopoverSide, PopoverSide> = {
    top: 'bottom',
    right: 'left',
    bottom: 'top',
    left: 'right',
  }

  return oppositeSide[placementSide]
}

function choosePopoverPosition(options: {
  placement: PopoverPlacement
  triggerRect: DOMRect
  panelWidth: number
  panelHeight: number
  offset: number
  showArrow: boolean
  viewportPadding: number
}): PopoverPosition {
  const placements = placementCandidates(options.placement)

  for (const placement of placements) {
    const point = popoverPoint(placement, options)
    if (isPointInViewport(point, options)) {
      return { placement, point }
    }
  }

  return {
    placement: options.placement,
    point: popoverPoint(options.placement, options),
  }
}

function placementCandidates(placement: PopoverPlacement): PopoverPlacement[] {
  const all: PopoverPlacement[] = [
    'bottom-end',
    'bottom-start',
    'bottom',
    'top-end',
    'top-start',
    'top',
    'right',
    'left',
  ]
  const opposite: Record<PopoverPlacement, PopoverPlacement> = {
    'top': 'bottom',
    'top-start': 'bottom-start',
    'top-end': 'bottom-end',
    'right': 'left',
    'bottom': 'top',
    'bottom-start': 'top-start',
    'bottom-end': 'top-end',
    'left': 'right',
  }

  return [
    placement,
    opposite[placement],
    ...all.filter(item => item !== placement && item !== opposite[placement]),
  ]
}

function popoverPoint(
  placement: PopoverPlacement,
  options: {
    triggerRect: DOMRect
    panelWidth: number
    panelHeight: number
    offset: number
    showArrow: boolean
  },
): PopoverPoint {
  const { triggerRect, panelWidth, panelHeight, offset } = options
  const centerLeft = triggerRect.left + triggerRect.width / 2 - panelWidth / 2
  const centerTop = triggerRect.top + triggerRect.height / 2 - panelHeight / 2

  const points: Record<PopoverPlacement, PopoverPoint> = {
    'top': { left: centerLeft, top: triggerRect.top - panelHeight - offset },
    'top-start': { left: triggerRect.left, top: triggerRect.top - panelHeight - offset },
    'top-end': {
      left: triggerRect.right - panelWidth,
      top: triggerRect.top - panelHeight - offset,
    },
    'right': { left: triggerRect.right + offset, top: centerTop },
    'bottom': { left: centerLeft, top: triggerRect.bottom + offset },
    'bottom-start': { left: triggerRect.left, top: triggerRect.bottom + offset },
    'bottom-end': { left: triggerRect.right - panelWidth, top: triggerRect.bottom + offset },
    'left': { left: triggerRect.left - panelWidth - offset, top: centerTop },
  }

  const point = points[placement]
  if (options.showArrow && placement.includes('-')) {
    // 箭头先对齐触发元素，再检查面板能否完整放入视口。
    const triggerCenter = triggerRect.left + triggerRect.width / 2
    point.left = triggerCenter - fitArrowCenter(triggerCenter - point.left, panelWidth)
  }
  return point
}

function isPointInViewport(
  point: PopoverPoint,
  options: {
    panelWidth: number
    panelHeight: number
    viewportPadding: number
  },
) {
  const { panelWidth, panelHeight, viewportPadding } = options

  return (
    point.left >= viewportPadding
    && point.top >= viewportPadding
    && point.left + panelWidth <= window.innerWidth - viewportPadding
    && point.top + panelHeight <= window.innerHeight - viewportPadding
  )
}

const arrowHalf = 4

function fitArrowCenter(center: number, edgeLength: number) {
  const inset = Math.min(12 + arrowHalf, edgeLength / 2)
  return clamp(center, inset, edgeLength - inset)
}

function popoverArrowPosition(options: {
  placement: PopoverPlacement
  triggerRect: DOMRect
  panelWidth: number
  panelHeight: number
  left: number
  top: number
}): CSSProperties {
  const { placement, triggerRect, panelWidth, panelHeight, left, top } = options
  const side = placement.split('-')[0]
  const centerX = triggerRect.left + triggerRect.width / 2 - left
  const centerY = triggerRect.top + triggerRect.height / 2 - top

  if (side === 'top' || side === 'bottom') {
    const arrowLeft = fitArrowCenter(centerX, panelWidth) - arrowHalf

    return {
      left: `${arrowLeft}px`,
      top: side === 'bottom' ? `${-arrowHalf}px` : `${panelHeight - arrowHalf}px`,
    }
  }

  const arrowTop = fitArrowCenter(centerY, panelHeight) - arrowHalf

  return {
    left: side === 'right' ? `${-arrowHalf}px` : `${panelWidth - arrowHalf}px`,
    top: `${arrowTop}px`,
  }
}

defineExpose({
  focus: () => (props.anchorElement ?? rootRef.value?.querySelector<HTMLElement>('button, [tabindex]'))?.focus(),
  updatePosition: updatePopoverPosition,
  close: closePopover,
})

async function openPopover() {
  if (props.disabled || open.value || owner?.value === false)
    return

  clearHoverOpenTimer()
  clearHoverCloseTimer()
  open.value = true
  await nextTick()
  updatePopoverPosition()
}

function closePopover() {
  clearHoverOpenTimer()
  clearHoverCloseTimer()
  open.value = false
}

function afterLeave() {
  if (!open.value)
    emit('closed')
}

function togglePopover() {
  if (!supportsClickTrigger()) {
    return
  }

  if (open.value) {
    closePopover()
    return
  }

  void openPopover()
}

function supportsClickTrigger() {
  return props.trigger === 'click' || props.trigger === 'hover-click'
}

function supportsHoverTrigger() {
  return props.trigger === 'hover' || props.trigger === 'hover-click'
}

function clearHoverCloseTimer() {
  if (hoverCloseTimer.value === undefined) {
    return
  }

  window.clearTimeout(hoverCloseTimer.value)
  hoverCloseTimer.value = undefined
}

function clearHoverOpenTimer() {
  if (hoverOpenTimer.value === undefined) {
    return
  }

  window.clearTimeout(hoverOpenTimer.value)
  hoverOpenTimer.value = undefined
}

function handleHoverEnter() {
  if (!supportsHoverTrigger()) {
    return
  }

  clearHoverCloseTimer()
  if (open.value)
    return
  // 延迟打开：鼠标稳定悬停一小段时间再展示，避免扫过表格时弹窗频繁闪烁。
  if (hoverOpenTimer.value === undefined) {
    hoverOpenTimer.value = window.setTimeout(() => {
      hoverOpenTimer.value = undefined
      void openPopover()
    }, props.hoverDelay)
  }
}

function handleHoverLeave() {
  if (!supportsHoverTrigger()) {
    return
  }

  clearHoverOpenTimer()
  clearHoverCloseTimer()
  hoverCloseTimer.value = window.setTimeout(closePopover, props.hoverCloseDelay)
}

watch(() => props.disabled, (disabled) => {
  if (disabled)
    closePopover()
})

whenever(open, async () => {
  await nextTick()
  updatePopoverPosition()
})
watch(
  [() => props.placement, () => props.offset, () => props.showArrow, referenceElement],
  async () => {
    if (!open.value)
      return
    await nextTick()
    updatePopoverPosition()
  },
)

const externalHover = computed(() => props.hoverElement)
function isPanelEvent(event: Event) {
  return event.composedPath().some(target => target instanceof HTMLElement && target.id === panelId)
}
onClickOutside(rootRef, (event) => {
  if (!isPanelEvent(event))
    closePopover()
}, { ignore: [popoverRef, externalHover] })
useEventListener(externalHover, ['mouseenter', 'focusin'], clearHoverCloseTimer)
useEventListener(externalHover, ['mouseleave', 'focusout'], handleHoverLeave)
useEventListener(rootRef, 'click', (event) => {
  if (isPanelEvent(event))
    return
  event.stopPropagation()
  togglePopover()
})
useEventListener(rootRef, 'mouseenter', handleHoverEnter)
useEventListener(rootRef, 'focusin', (event) => {
  if (!open.value && event.target === previouslyFocused)
    return
  if (event.target instanceof Element && event.target.matches(':focus-visible'))
    handleHoverEnter()
})
useEventListener(rootRef, ['mouseleave', 'focusout'], handleHoverLeave)
useEventListener(popoverRef, ['mouseenter', 'focusin'], (event) => {
  if (props.enterable || event.type === 'focusin')
    handleHoverEnter()
  else
    handleHoverLeave()
})
useEventListener(popoverRef, ['mouseleave', 'focusout'], handleHoverLeave)
useEventListener(tooltipScrollTarget, 'scroll', (event) => {
  const reference = referenceElement.value
  if (reference && event.target instanceof Node && event.target.contains(reference))
    closePopover()
}, { capture: true, passive: true })

const handleEscape = useEscapeLayer(() => open.value, closePopover)
useEventListener(viewportTarget, 'keydown', handleEscape)
useFloatingPositionUpdates(open, referenceElement, popoverRef, updatePopoverPosition)
watch(open, (visible, previous) => {
  if (visible && typeof document !== 'undefined')
    previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null
  else if (previous)
    restoreFocus()
}, { immediate: true })
function restoreFocus() {
  if (popoverRef.value?.contains(document.activeElement) && previouslyFocused?.isConnected)
    previouslyFocused.focus({ preventScroll: true })
  previouslyFocused = null
}

function freezeLeavePosition(element: Element) {
  deactivateOverlay(element)
  if (!(element instanceof HTMLElement))
    return
  const rect = element.getBoundingClientRect()
  leavingStyle.set(element, element.style.cssText)
  // 退场时外部锚点可能被清空或移除，冻结实际坐标后只做透明度过渡
  Object.assign(element.style, {
    positionAnchor: 'none',
    positionVisibility: 'always',
    left: `${rect.left}px`,
    top: `${rect.top}px`,
    translate: 'none',
    transform: 'none',
    transitionProperty: 'opacity',
  })
}
function restorePosition(element: Element) {
  activateOverlay(element)
  if (!(element instanceof HTMLElement))
    return
  const style = leavingStyle.get(element)
  if (style !== undefined) {
    element.style.cssText = style
    leavingStyle.delete(element)
  }
}

onBeforeUnmount(() => {
  restoreFocus()
  clearHoverOpenTimer()
  clearHoverCloseTimer()
})
</script>

<template>
  <div ref="rootRef" class="cp-popover relative inline-flex overflow-visible" v-bind="attrs">
    <slot :id="panelId" name="trigger" :open="open" :close="closePopover" :toggle="togglePopover" />

    <Teleport to="body" :disabled="!teleported">
      <Transition
        :name="transition"
        @before-enter="restorePosition"
        @before-leave="freezeLeavePosition"
        @after-leave="afterLeave"
        @leave-cancelled="restorePosition"
      >
        <div
          v-if="open"
          :id="panelId"
          ref="popoverRef"
          :role="role"
          :data-cp-placement="popoverPlacement"
          :class="popoverClasses"
          :style="popoverStyle"
        >
          <span
            v-if="showArrow" class="pointer-events-none absolute size-2 rotate-45"
            :class="[
              popoverArrowSurfaceClass,
              props.animatePosition
                ? 'transition-[left,top] duration-cp-base ease-cp-enter'
                : undefined,
            ]"
            :style="popoverArrowStyle"
          />
          <slot :open="open" :close="closePopover" :toggle="togglePopover" />
        </div>
      </Transition>
    </Teleport>
  </div>
</template>
