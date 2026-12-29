import type { Ref } from 'vue'
import type { AccountProfileStatisticsResponse, AccountSubscription } from '@/api'
import { computed, shallowRef, watch } from 'vue'

import { getAccountPersonalInfo, getAccountSubscription } from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useRequestState } from '@/composables/useRequestState'
import { t } from '@/i18n'

export function useAccountPersonalInfo(accountId: Ref<string>, open: Ref<boolean>) {
  const profile = shallowRef<AccountProfileStatisticsResponse | null>(null)
  const subscription = shallowRef<AccountSubscription | null>(null)
  const error = shallowRef('')
  const subscriptionError = shallowRef('')
  const request = useRequestState()
  const onlySubscription = shallowRef(false)
  const loading = computed(() => request.loading.value && !onlySubscription.value)
  const loadingSubscription = computed(() => request.loading.value && onlySubscription.value)

  async function load(subscriptionOnly = false, expectedProxyId?: string | null) {
    const targetAccountId = accountId.value
    if (!open.value || !targetAccountId || request.loading.value)
      return

    onlySubscription.value = subscriptionOnly
    const version = request.start()
    subscriptionError.value = ''
    try {
      if (subscriptionOnly) {
        const result = await getAccountSubscription(
          { accountId: targetAccountId, expectedProxyId: expectedProxyId ?? undefined },
          { signal: request.signal, silent: true },
        )
        if (request.isCurrent(version))
          subscription.value = result
        return
      }
      const result = await getAccountPersonalInfo({ accountId: targetAccountId }, { signal: request.signal })
      if (!request.isCurrent(version))
        return
      // 单项失败仍更新其他信息；仅在当前打开周期保留上次可用的统计。
      profile.value = result.profile ?? profile.value
      subscription.value = result.subscription
      error.value = result.profileError || ''
      if (result.profileError || result.profile?.hasStatsError)
        toast.error(result.profileError || t('accounts.profile.statisticsUnavailable'))
    }
    catch (cause) {
      request.fail(version, cause)
      if (!request.isCurrent(version) || !request.error.value)
        return
      if (subscriptionOnly) {
        subscription.value = null
        subscriptionError.value = request.error.value
      }
      else {
        error.value = request.error.value
      }
    }
    finally {
      request.finish(version)
    }
  }

  // 打开或切换账号只请求一次；关闭取消等待，刷新按钮复用同一入口。
  watch([open, accountId], ([isOpen]) => {
    request.invalidate({ resetLoading: isOpen })
    if (!isOpen)
      return
    profile.value = null
    subscription.value = null
    error.value = ''
    subscriptionError.value = ''
    void load()
  }, { immediate: true, flush: 'sync' })

  return {
    profile,
    subscription,
    subscriptionError,
    loadingSubscription,
    loading,
    error,
    load: () => load(),
    loadSubscription: (expectedProxyId?: string | null) => load(true, expectedProxyId),
  }
}
