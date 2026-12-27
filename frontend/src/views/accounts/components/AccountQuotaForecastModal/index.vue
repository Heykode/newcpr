<script setup lang="ts">
import type { AccountForecastCache } from '../../composables/useAccountForecastCache'
import type { AccountRow } from '../../constants'
import type { Account } from '@/api'
import { ChartNoAxesCombined, Info, RefreshCw } from '@lucide/vue'
import { useIntervalFn, useNow } from '@vueuse/core'
import { computed, ref, toRef, useId, useTemplateRef, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import { useRefreshSpin } from '@/composables/useRefreshSpin'
import { t } from '@/i18n'
import { accountIdentityLabel } from '@/utils/accountIdentity'
import { useAccountQuotaForecast } from '../../composables/useAccountQuotaForecast'
import AccountPlanBadge from '../AccountPlanBadge.vue'
import ForecastCapacity from './ForecastCapacity.vue'
import ForecastSkeleton from './Skeleton.vue'

const props = defineProps<{ account: AccountRow, cache?: AccountForecastCache }>()
const emit = defineEmits<{ accountUpdated: [account: Account] }>()
const accountLabel = computed(() => accountIdentityLabel(props.account))
const accountEmail = computed(() => props.account.email?.trim())
const open = defineModel<boolean>({ default: false })
const period = ref('weekly')
const explanationOpen = ref(false)
const explanationId = useId()
const { report, loading, refreshing, error, load, refresh } = useAccountQuotaForecast(
  toRef(() => props.account.id),
  open,
  account => emit('accountUpdated', account),
  props.cache,
  () => props.account.capabilities?.quotaRefresh === true,
)
const spinning = useRefreshSpin(refreshing, useTemplateRef('refreshIcon'))
const { now, pause, resume } = useNow({ scheduler: callback => useIntervalFn(callback, 30_000), controls: true })
watch(now, () => {
  if (open.value && !loading.value && !refreshing.value)
    void load()
})
const options = computed(() => report.value?.forecasts.map(item => ({
  label: item.extrapolated ? `${item.targetDays}天折算` : item.source?.label ?? (item.period === 'weekly' ? '周额度' : '月额度'),
  value: item.period,
})) ?? [
  { label: '周额度', value: 'weekly' },
  { label: '月额度', value: 'monthly' },
])
const forecast = computed(() => report.value?.forecasts.find(item => item.period === period.value))
const unavailableReason = computed(() => {
  if (forecast.value?.source && new Date(forecast.value.source.resetAt) <= now.value)
    return '额度窗口已过期，请刷新账号额度后重试。'
  return forecast.value?.unavailableReason ?? null
})

watch(open, (value) => {
  explanationOpen.value = false
  if (value) {
    period.value = 'weekly'
    resume()
  }
  else {
    pause()
  }
}, { immediate: true })

function handleExplanationKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && explanationOpen.value) {
    // 先关闭说明浮层，避免同一次按键也关闭其所属弹窗。
    event.preventDefault()
    event.stopPropagation()
    explanationOpen.value = false
  }
}
</script>

<template>
  <BaseModal
    v-model="open"
    :title="t('accounts.quotaForecast.quotaForecast')"
    :description="t('accounts.quotaForecast.periodHelp')"
    size="md"
    tone="info"
  >
    <template #icon>
      <ChartNoAxesCombined class="size-5 text-cp-primary-text" :stroke-width="1.75" />
    </template>

    <div class="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4 rounded-cp-card bg-cp-fill-tertiary/70 p-4 [html[data-theme=light]_&]:bg-cp-fill-quaternary/70">
      <div class="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2.5">
        <div class="flex min-w-0 flex-[1_1_12rem] items-center gap-2">
          <ProviderIconGroup :provider="account.provider" :platform-icon="account.platformIcon" icon-hints size="sm" />
          <BasePopover trigger="hover-click" placement="top-start" role="tooltip" class="min-w-0 flex-1" :hover-delay="240">
            <template #trigger="{ id, open: expanded }">
              <button
                type="button"
                class="min-w-0 max-w-full cursor-help truncate rounded-cp-sm text-left font-bold focus-visible:outline-2 focus-visible:outline-cp-control-outline"
                :aria-describedby="expanded ? id : undefined"
              >
                {{ accountLabel }}
              </button>
            </template>
            <div class="max-w-[min(20rem,calc(100vw-2rem))] px-3 py-2 text-cp-sm text-cp-text select-text wrap-anywhere">
              <strong>{{ accountLabel }}</strong>
              <div v-if="accountEmail && accountEmail !== accountLabel" class="text-cp-text-secondary">
                {{ accountEmail }}
              </div>
            </div>
          </BasePopover>
          <AccountPlanBadge :plan-type="account.planType" :plan-type-display="account.planTypeDisplay" size="sm" class="max-w-1/2 shrink-0" />
        </div>
        <BaseSegmented v-model="period" :label="t('accounts.quotaForecast.forecastPeriod')" :options="options" class="basis-36 grow sm:grow-0" />
      </div>

      <div class="min-w-0" aria-live="polite" :aria-busy="loading || refreshing">
        <ForecastSkeleton v-if="loading || refreshing" />
        <div v-else-if="error && !report" class="grid rounded-cp-card bg-cp-fill-tertiary/70 [html[data-theme=light]_&]:bg-cp-fill-quaternary/70">
          <BaseEmpty :title="t('accounts.quotaForecast.predictionLoadFailed')" description="暂时无法取得预测数据，请重新加载。" surface="none" class="min-h-80 content-center">
            <template #action>
              <BaseButton variant="secondary" @click="load">
                {{ t('accounts.quotaForecast.reload') }}
              </BaseButton>
            </template>
          </BaseEmpty>
        </div>
        <template v-else-if="forecast">
          <div v-if="unavailableReason" class="grid rounded-cp-card bg-cp-fill-tertiary/70 [html[data-theme=light]_&]:bg-cp-fill-quaternary/70">
            <BaseEmpty :title="t('accounts.quotaForecast.unpredictableAtMoment')" :description="unavailableReason" :icon="ChartNoAxesCombined" surface="none" class="min-h-72 content-center" />
          </div>
          <ForecastCapacity v-else :forecast="forecast" />
        </template>
      </div>
    </div>

    <template #footer>
      <div class="mr-auto flex min-w-0 items-center gap-2">
        <BasePopover v-model="explanationOpen" trigger="hover-click" placement="top-start" :hover-delay="240">
          <template #trigger>
            <BaseButton
              variant="link"
              size="sm"
              :aria-expanded="explanationOpen"
              :aria-describedby="explanationOpen ? explanationId : undefined"
              @keydown="handleExplanationKeydown"
            >
              <template #icon>
                <Info class="size-3.5" />
              </template>
              {{ t('accounts.quotaForecast.forecastDescription') }}
            </BaseButton>
          </template>
          <section :id="explanationId" role="tooltip" class="grid w-96 max-w-[calc(100vw-2rem)] gap-3 p-4 text-cp-xs leading-relaxed text-cp-text-secondary">
            <h4 class="m-0 font-heavy text-cp-text">
              {{ t('accounts.quotaForecast.forReferenceOnly') }}
            </h4>
            <p>
              Token 总量为本周期已记录用量加预计剩余，剩余量按本周期内近期用量估算。
            </p>
            <p>
              根据已记录用量估算，漏记或失败请求的消耗可能使结果偏低；结果会随使用的模型和方式变化，并非官方承诺额度。
            </p>
            <p v-if="forecast?.lowSample">
              目前数据还较少，结果可能有较大波动。
            </p>
            <p v-if="forecast?.extrapolated">
              本页预测为折算值，剩余量仍按{{ forecast.source?.label ?? '当前周期' }}计算。
            </p>
            <p>
              剩余量以数据更新时间为准；等价费用不是实际账单或账户余额。
            </p>
          </section>
        </BasePopover>
        <span v-if="forecast?.source?.observedAt" class="hidden text-cp-xs text-cp-text-tertiary sm:block">
          更新于 {{ forecast.source.observedAtDisplay }}
        </span>
      </div>
      <BaseButton variant="secondary" @click="open = false">
        {{ t('common.actions.close') }}
      </BaseButton>
      <BaseButton v-if="account.capabilities?.quotaRefresh" variant="primary" :loading="spinning" :disabled="loading" @click="refresh">
        <template #loading>
          <span ref="refreshIcon" class="inline-flex motion-safe:animate-spin">
            <RefreshCw class="size-3.5" aria-hidden="true" />
          </span>
        </template>
        <template #icon>
          <RefreshCw class="size-3.5" />
        </template>
        {{ t('accounts.quotaForecast.refreshQuota') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
