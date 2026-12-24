import type { AppContext, CSSProperties } from 'vue'
import type { PopoverPlacement } from './types'
import { computed, getCurrentInstance, h, render, shallowReactive, shallowRef, watch } from 'vue'
import PopoverPanel from './PopoverPanel.vue'

interface PanelOwner {
  id: string
  open: boolean
  options: {
    teleported: boolean
    transition: string
    role?: 'tooltip' | 'dialog'
    showArrow: boolean
  }
  placement: PopoverPlacement
  motion?: string
  style: CSSProperties
  arrowStyle: CSSProperties
  arrowSurface: string
  updatePosition: () => void
  beforeEnter: () => void
  closed: () => void
}

export interface PanelState {
  owner?: PanelOwner
  element: HTMLElement | null
  connect: (element: HTMLElement | null) => void
}

interface SharedPanel {
  container: HTMLElement
  state: PanelState
}

// 每个应用最多保留一个已脱离页面的空面板。重叠退场和嵌套弹层不共用节点。
const idle = new WeakMap<AppContext, SharedPanel>()

function createState(owner?: PanelOwner) {
  const state = shallowReactive<PanelState>({
    owner,
    element: null,
    connect(element) { state.element = element },
  })
  return state
}

function acquire(context: AppContext, owner?: PanelOwner) {
  const cached = idle.get(context)
  if (cached) {
    idle.delete(context)
    return cached
  }
  const container = document.createElement('div')
  const state = createState(owner)
  const vnode = h(PopoverPanel, { state, container })
  vnode.appContext = context
  render(vnode, container)
  return { container, state }
}

export function usePopoverPanel(owner: PanelOwner, needed: () => boolean) {
  const context = getCurrentInstance()!.appContext
  const state = shallowRef<PanelState>()
  const shared = computed(() => typeof document !== 'undefined' && owner.options.teleported)
  watch(() => needed() && (shared.value ? 'shared' : 'local'), (mode, previous, onCleanup) => {
    if (!mode) {
      state.value = undefined
      return
    }
    if (mode === 'local') {
      state.value = createState(owner)
      return
    }
    const panel = acquire(context, previous === undefined ? owner : undefined)
    panel.state.owner = owner
    state.value = panel.state
    onCleanup(() => {
      // 直接卸载时仍可能有未结束的动画，这类实例不可交给下一个触发器。
      if (needed() || idle.has(context)) {
        render(null, panel.container)
        return
      }
      panel.state.owner = undefined
      idle.set(context, panel)
    })
  }, { immediate: true })
  return { state, shared, popoverRef: computed(() => state.value?.element ?? null) }
}
