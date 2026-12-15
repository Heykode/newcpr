import type { ShallowRef } from 'vue'

import { useResizeObserver } from '@vueuse/core'
import { onBeforeUnmount, shallowRef } from 'vue'

const DRAG_GUTTER = 8
const interactiveSelector = 'button, a, input, select, textarea, [role="button"], [data-modal-drag-ignore]'

interface DragSession {
  pointerId: number
  startX: number
  startY: number
  originX: number
  originY: number
  maxX: number
  maxY: number
}

function clamp(value: number, limit: number) {
  return Math.min(limit, Math.max(-limit, value))
}

function getDragLimits(panel: HTMLElement) {
  // 面板居中，左右和上下各能移动剩余空间的一半，预留边距后仍需能放回中心。
  const overlay = panel.parentElement!
  return {
    maxX: Math.max(0, (overlay.clientWidth - panel.offsetWidth) / 2 - DRAG_GUTTER),
    maxY: Math.max(0, (overlay.clientHeight - panel.offsetHeight) / 2 - DRAG_GUTTER),
  }
}

export function useModalDrag(
  target: Readonly<ShallowRef<HTMLElement | null>>,
  enabled: () => boolean,
) {
  const isDragging = shallowRef(false)
  const offset = { x: 0, y: 0 }
  let session: DragSession | null = null

  function applyPosition() {
    if (!target.value)
      return

    // 使用相对定位保留普通绘制，避免变换合成层在表格单元格之间产生像素缝。
    target.value.style.left = offset.x === 0 ? '' : `${offset.x}px`
    target.value.style.top = offset.y === 0 ? '' : `${offset.y}px`
  }

  function removeDragListeners() {
    document.removeEventListener('pointermove', handlePointerMove)
    document.removeEventListener('pointerup', endDrag)
    document.removeEventListener('pointercancel', endDrag)
    window.removeEventListener('blur', handleWindowBlur)
  }

  function endDrag(event?: PointerEvent) {
    if (event && session && event.pointerId !== session.pointerId)
      return

    session = null
    isDragging.value = false
    removeDragListeners()
  }

  function handlePointerMove(event: PointerEvent) {
    if (!session || event.pointerId !== session.pointerId)
      return
    if (!enabled()) {
      endDrag()
      return
    }

    event.preventDefault()
    offset.x = clamp(session.originX + event.clientX - session.startX, session.maxX)
    offset.y = clamp(session.originY + event.clientY - session.startY, session.maxY)
    applyPosition()
  }

  function handlePointerDown(event: PointerEvent) {
    if (!enabled() || !event.isPrimary || event.button !== 0)
      return

    const eventTarget = event.target
    if (eventTarget instanceof Element && eventTarget.closest(interactiveSelector))
      return

    const element = target.value
    if (!element)
      return

    session = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      originX: offset.x,
      originY: offset.y,
      ...getDragLimits(element),
    }
    isDragging.value = true
    event.preventDefault()

    document.addEventListener('pointermove', handlePointerMove, { passive: false })
    document.addEventListener('pointerup', endDrag)
    document.addEventListener('pointercancel', endDrag)
    window.addEventListener('blur', handleWindowBlur)
  }

  function handleWindowBlur() {
    endDrag()
  }

  function resetPosition() {
    endDrag()
    offset.x = 0
    offset.y = 0
    applyPosition()
  }

  // 正文切换和遮罩可用区域变化都可能让原有拖动偏移越界。
  useResizeObserver(() => [target.value, target.value?.parentElement], () => {
    const panel = target.value
    if (!panel || (!session && !offset.x && !offset.y))
      return

    endDrag()
    const { maxX, maxY } = getDragLimits(panel)
    offset.x = clamp(offset.x, maxX)
    offset.y = clamp(offset.y, maxY)
    applyPosition()
  })
  onBeforeUnmount(() => endDrag())

  return {
    cancelDrag: endDrag,
    handlePointerDown,
    isDragging,
    resetPosition,
  }
}
