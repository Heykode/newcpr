import type { EffectScope } from 'vue'
import { useScrollLock } from '@vueuse/core'
import { effectScope } from 'vue'

let scrollLockScope: EffectScope | undefined
let lockCount = 0

export function lockBodyScroll() {
  if (typeof document === 'undefined')
    return

  lockCount += 1
  if (lockCount !== 1)
    return

  // 锁由所有打开的弹窗共同持有，不能随第一个弹窗的组件作用域销毁。
  scrollLockScope = effectScope(true)
  scrollLockScope.run(() => {
    const locked = useScrollLock(document.body)
    locked.value = true
  })
}

export function unlockBodyScroll() {
  if (lockCount === 0)
    return

  lockCount -= 1
  if (lockCount === 0) {
    scrollLockScope?.stop()
    scrollLockScope = undefined
  }
}
