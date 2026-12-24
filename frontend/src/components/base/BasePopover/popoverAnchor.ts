interface AnchorState {
  original: string
  priority: string
  existing: string
  layers: Set<string>
}

const anchors = new WeakMap<HTMLElement, AnchorState>()

// 多个浮层可以引用同一外部元素，最后一个离开时才恢复原来的内联样式。
export function registerPopoverAnchor(element: HTMLElement, name: string) {
  let state = anchors.get(element)
  if (!state) {
    const existing = getComputedStyle(element).getPropertyValue('anchor-name').trim()
    state = {
      original: element.style.getPropertyValue('anchor-name'),
      priority: element.style.getPropertyPriority('anchor-name'),
      existing: existing === 'none'
        ? ''
        : existing,
      layers: new Set(),
    }
    anchors.set(element, state)
  }
  const { original, priority, existing, layers } = state
  function apply() {
    const value = layers.size
      ? [existing, ...layers].filter(Boolean).join(', ')
      : original
    element.style.setProperty('anchor-name', value, priority)
  }
  layers.add(name)
  apply()
  return () => {
    layers.delete(name)
    if (!layers.size)
      anchors.delete(element)
    apply()
  }
}
