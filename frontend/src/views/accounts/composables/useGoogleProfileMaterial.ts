import type { GoogleProfileMaterial } from '@/api/modules/google-profiles'
import { onScopeDispose, ref, shallowRef, watch } from 'vue'
import { getGoogleProfileMaterial, getGoogleProfileTotp, updateGoogleProfile } from '@/api/modules/google-profiles'
import { errorMessage } from '@/utils/async'

export function useGoogleProfileMaterial(id: () => string, active: () => boolean, changed: () => void) {
  const material = ref<GoogleProfileMaterial | null>(null)
  const loading = shallowRef(false)
  const saving = shallowRef(false)
  const failure = shallowRef('')
  const codeFailure = shallowRef('')
  const code = shallowRef('')
  const remaining = shallowRef(0)
  let controller: AbortController | undefined
  let timer: ReturnType<typeof setInterval> | undefined
  let codeExpires = 0
  let codeLoading = false

  function valid(current: AbortController) {
    return current === controller && !current.signal.aborted && active()
  }
  function stop() {
    controller?.abort()
    clearInterval(timer)
    timer = undefined
    codeLoading = false
  }
  function clear() {
    material.value = null
    failure.value = ''
    codeFailure.value = ''
    code.value = ''
    remaining.value = 0
    codeExpires = 0
  }
  async function refreshCode() {
    const current = controller
    if (!current || !valid(current) || codeLoading)
      return
    codeLoading = true
    codeFailure.value = ''
    // Subtract the complete round trip, conservatively expiring early.
    const started = performance.now()
    try {
      const result = await getGoogleProfileTotp(id(), { signal: current.signal, silent: true })
      if (!valid(current))
        return
      // The wire clock is in whole seconds; leave one second for truncation.
      codeExpires = started + (result.expiresAt - result.serverTime) * 1000 - 1000
      remaining.value = Math.max(0, Math.ceil((codeExpires - performance.now()) / 1000))
      code.value = remaining.value > 0 ? result.code : ''
    }
    catch (error) {
      if (valid(current)) {
        code.value = ''
        remaining.value = 0
        codeFailure.value = errorMessage(error, '验证码获取失败')
      }
    }
    finally {
      if (current === controller)
        codeLoading = false
    }
  }
  function tick() {
    remaining.value = Math.max(0, Math.ceil((codeExpires - performance.now()) / 1000))
    if (remaining.value === 0) {
      code.value = ''
      if (!codeFailure.value)
        void refreshCode()
    }
  }
  async function load() {
    stop()
    clear()
    loading.value = false
    saving.value = false
    if (!active() || !id())
      return
    const current = new AbortController()
    controller = current
    loading.value = true
    try {
      const result = await getGoogleProfileMaterial(id(), { signal: current.signal, silent: true })
      if (!valid(current))
        return
      material.value = result
      await refreshCode()
      if (valid(current))
        timer = setInterval(tick, 1000)
    }
    catch (error) {
      if (valid(current))
        failure.value = errorMessage(error, '资料读取失败')
    }
    finally {
      if (valid(current))
        loading.value = false
    }
  }
  async function save() {
    const current = controller
    const value = material.value
    if (!current || !valid(current) || !value || saving.value)
      return
    saving.value = true
    failure.value = ''
    try {
      const { email: _email, ...input } = value
      await updateGoogleProfile(input, { signal: current.signal, silent: true })
      if (!valid(current))
        return
      changed()
      await load()
    }
    catch (error) {
      if (valid(current))
        failure.value = errorMessage(error, '保存失败，请确认资料版本后重试')
    }
    finally {
      if (current === controller)
        saving.value = false
    }
  }
  async function currentCode() {
    const current = controller
    if (!current || !valid(current))
      return ''
    if (performance.now() >= codeExpires) {
      code.value = ''
      remaining.value = 0
      await refreshCode()
    }
    return valid(current) ? code.value : ''
  }
  watch([id, active], ([, visible], previous) => {
    if (!visible) {
      stop()
      return // Visible exit content stays until the owner's afterLeave/unmount.
    }
    if (!previous || !previous[1] || previous[0] !== id())
      void load()
  }, { immediate: true, flush: 'sync' })
  onScopeDispose(() => {
    stop()
    clear()
  })
  return { material, loading, saving, failure, codeFailure, code, remaining, load, save, refreshCode, currentCode }
}
