import type { Ref } from 'vue'
import { useConfirmDialog, useEventListener } from '@vueuse/core'
import { onScopeDispose, shallowRef, watch } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate } from 'vue-router'
import { useAuthStore } from '@/stores/modules/auth'

export function useSettingsLeaveGuard(hasChanges: Readonly<Ref<boolean>>) {
  const auth = useAuthStore()
  const showLeaveConfirm = shallowRef(false)
  const { reveal, confirm, cancel } = useConfirmDialog(showLeaveConfirm)
  let discardChanges = false
  let pending: Promise<boolean> | undefined
  function mayLeave() {
    if (!auth.isAuthenticated || !hasChanges.value)
      return true
    pending ??= reveal().then(result => !result.isCanceled).finally(() => {
      pending = undefined
    })
    return pending
  }
  onBeforeRouteLeave(mayLeave)
  watch(() => auth.isAuthenticated, (authenticated) => {
    if (!authenticated && pending)
      confirm()
  }, { flush: 'sync' })
  // 本地设置分区复用路由组件；切分区也可能卸载尚未保存的备份表单。
  onBeforeRouteUpdate((to, from) => to.path === from.path ? true : mayLeave())
  function confirmLeave() {
    discardChanges = true
    showLeaveConfirm.value = false
  }
  function finishLeave() {
    if (showLeaveConfirm.value)
      return
    if (discardChanges)
      confirm()
    else
      cancel()
    discardChanges = false
  }
  useEventListener(window, 'beforeunload', (event: BeforeUnloadEvent) => {
    if (auth.isAuthenticated && hasChanges.value) {
      event.preventDefault()
      event.returnValue = ''
    }
  })
  onScopeDispose(cancel)
  return { showLeaveConfirm, confirmLeave, finishLeave }
}
