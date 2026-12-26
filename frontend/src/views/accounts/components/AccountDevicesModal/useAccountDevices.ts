import type { Ref } from 'vue'
import type { AccountDevices, DeviceSignOut } from '@/api'
import { shallowRef, watch } from 'vue'
import { getAccountDevices, signOutAccountDevices } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useRequestState } from '@/composables/useRequestState'
import { t } from '@/i18n'

const staleDeviceListCodes = new Set([
  'cpr_voided_early',
  'account_changed',
  'request_unconfirmed',
  'sign_out_unconfirmed',
])

export function useAccountDevices(accountId: Ref<string>, open: Ref<boolean>) {
  const devices = shallowRef<AccountDevices | null>(null)
  const request = useRequestState()
  const action = useRequestState()
  const confirmAll = shallowRef(false)

  async function load() {
    if (!open.value || request.loading.value)
      return
    action.error.value = ''
    const version = request.start()
    try {
      const result = await getAccountDevices({ accountId: accountId.value }, { signal: request.signal, silent: true })
      if (request.isCurrent(version))
        devices.value = result
    }
    catch (cause) {
      request.fail(version, cause)
      if (request.isCurrent(version))
        devices.value = null
    }
    finally {
      request.finish(version)
    }
  }

  async function signOut(operation: DeviceSignOut) {
    if (!open.value || !devices.value || action.loading.value || request.loading.value)
      return
    const version = action.start()
    confirmAll.value = false
    try {
      const result = await signOutAccountDevices({ accountId: accountId.value, version: devices.value.version, ...operation }, { signal: action.signal, silent: true })
      if (!action.isCurrent(version))
        return
      if (result.problem) {
        if (staleDeviceListCodes.has(result.problem.code)) {
          action.error.value = result.problem.message.trim() || t('accounts.devices.requestUnconfirmed', { message: '' }).trim()
          devices.value = null
          return
        }
        toast.warning(result.problem.message)
      }
      else if (result.allRequested) {
        toast.success(t('accounts.devices.allRequested'))
        open.value = false
        return
      }
      else {
        toast.success(t('accounts.devices.completed', { count: result.completed }))
      }
      await load()
    }
    catch (cause) {
      action.fail(version, cause)
      if (action.isCurrent(version) && action.error.value) {
        action.error.value = t('accounts.devices.requestUnconfirmed', { message: action.error.value })
        devices.value = null
      }
    }
    finally {
      action.finish(version)
    }
  }

  watch([open, accountId], ([isOpen]) => {
    request.invalidate({ resetLoading: isOpen })
    action.invalidate({ resetLoading: isOpen })
    confirmAll.value = false
    if (!isOpen)
      return
    devices.value = null
    void load()
  }, { immediate: true })

  return {
    devices,
    loading: request.loading,
    queryError: request.error,
    actionError: action.error,
    busy: action.loading,
    confirmAll,
    load,
    signOut,
  }
}
