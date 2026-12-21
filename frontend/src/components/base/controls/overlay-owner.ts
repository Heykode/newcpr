import type { InjectionKey, Ref } from 'vue'
import { inject, provide, watch } from 'vue'

const ownerKey: InjectionKey<Readonly<Ref<boolean>>> = Symbol('overlayOwner')

export function provideOverlayOwner(visible: Readonly<Ref<boolean>>) {
  provide(ownerKey, visible)
}

// Teleport places these panels outside the owner's inert DOM subtree.
export function useOverlayOwner(close: () => void) {
  const owner = inject(ownerKey, null)
  if (owner) {
    watch(owner, (visible) => {
      if (!visible)
        close()
    }, { flush: 'sync' })
  }
  return owner
}

export function deactivateOverlay(element: Element) {
  element.setAttribute('inert', '')
}

export function activateOverlay(element: Element) {
  element.removeAttribute('inert')
}
