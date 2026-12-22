import type { CSSProperties, Ref } from 'vue'
import { clamp } from 'es-toolkit'
import { watch } from 'vue'

export const viewportPadding = 8
export const supportsAnchorPosition = typeof CSS !== 'undefined' && CSS.supports('top', 'anchor(bottom)')

export function fitFloatingPanel(
  anchor: DOMRect,
  anchorName: string,
  panel: { left: number, top: number, width: number, height: number },
) {
  const left = clamp(panel.left, viewportPadding, Math.max(viewportPadding, window.innerWidth - panel.width - viewportPadding))
  const top = clamp(panel.top, viewportPadding, Math.max(viewportPadding, window.innerHeight - panel.height - viewportPadding))
  // 将翻转和边界修正保留为锚点偏移；锚点卸载时沿用最后一次测量的位置。
  const style: CSSProperties = {
    positionAnchor: supportsAnchorPosition ? anchorName : undefined,
    left: supportsAnchorPosition ? `calc(anchor(left, ${anchor.left}px) + ${left - anchor.left}px)` : `${left}px`,
    top: supportsAnchorPosition ? `calc(anchor(top, ${anchor.top}px) + ${top - anchor.top}px)` : `${top}px`,
    maxWidth: `calc(100vw - ${viewportPadding * 2}px)`,
  }
  return { left, top, style }
}

// 同一视口共用一组监听和尺寸观察器。只有同时展示的浮层需要各自登记位置更新。
const active = new Map<() => void, Element[]>()
let observer: ResizeObserver | undefined

function updateViewport() {
  for (const update of active.keys())
    update()
}

function updateElements(entries: ResizeObserverEntry[]) {
  for (const [update, elements] of active) {
    if (entries.some(entry => elements.includes(entry.target)))
      update()
  }
}

export function useFloatingPositionUpdates(
  open: Ref<boolean>,
  anchor: Ref<HTMLElement | null>,
  panel: Ref<HTMLElement | null>,
  update: () => void,
  ...extra: Ref<HTMLElement | null>[]
) {
  watch(() => open.value && panel.value
    ? [
        panel.value,
        anchor.value,
        ...extra.map(element => element.value),
      ]
    : null, (targets, _, onCleanup) => {
    if (!targets || typeof window === 'undefined')
      return
    if (!active.size) {
      window.addEventListener('resize', updateViewport)
      window.addEventListener('scroll', updateViewport, { capture: true, passive: true })
      if (typeof ResizeObserver !== 'undefined')
        observer ??= new ResizeObserver(updateElements)
    }
    const elements = targets.filter(element => element !== null)
    active.set(update, elements)
    for (const element of elements)
      observer?.observe(element)

    onCleanup(() => {
      active.delete(update)
      if (!active.size) {
        window.removeEventListener('resize', updateViewport)
        window.removeEventListener('scroll', updateViewport, true)
        observer?.disconnect()
        return
      }
      // 同一锚点可能同时挂着提示和操作面板。
      const remaining = new Set([
        ...active.values(),
      ].flat())
      for (const element of elements) {
        if (!remaining.has(element))
          observer?.unobserve(element)
      }
    })
  }, { immediate: true, flush: 'post' })
}
