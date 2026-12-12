import { watch } from 'vue'

export function isComposingKey(event: KeyboardEvent) {
  // 部分输入法在确认候选词时已结束 composition，只保留 229 键码
  return event.isComposing || event.keyCode === 229
}

const escapeLayers: Array<(event: KeyboardEvent) => void> = []

export function useEscapeLayer(isOpen: () => boolean, dismiss: () => void | false) {
  function handleEscape(event: KeyboardEvent) {
    if (event.key !== 'Escape' || event.defaultPrevented || isComposingKey(event))
      return
    // 触发器和 Teleport 面板可能位于不同的事件路径，只允许最后打开的一层响应。
    if (escapeLayers.at(-1) === handleEscape && dismiss() !== false) {
      event.preventDefault()
      event.stopPropagation()
    }
  }

  watch(isOpen, (visible, _, onCleanup) => {
    if (!visible || typeof window === 'undefined')
      return
    escapeLayers.push(handleEscape)
    onCleanup(() => {
      const index = escapeLayers.indexOf(handleEscape)
      if (index >= 0)
        escapeLayers.splice(index, 1)
    })
  }, { immediate: true, flush: 'sync' })
  return handleEscape
}
