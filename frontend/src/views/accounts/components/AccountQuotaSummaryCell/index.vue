<script setup lang="ts">
import type { AccountRow } from '../../constants'

import { computed } from 'vue'
import { useUiClock } from '@/composables/useUiClock'
import { t } from '@/i18n'
import { groupedAccountQuotaWindows, visibleSummaryQuotaWindows } from '../../constants'
import AccountQuotaOverdraftStatus from '../AccountQuotaOverdraft/Status.vue'
import AccountQuotaCredits from '../AccountQuotaPanel/Credits.vue'
import AccountUsageWindow from '../AccountUsageWindow/index.vue'
import { quotaWindowTokens } from '../AccountUsageWindow/presenter'
import AccountQuotaSummaryEntry from './Entry.vue'
import { weeklyForecastPresentation } from './forecast'
import { recentlyUsedQuotaEntry, representativeQuotaWindow } from './presenter'

const props = defineProps<{
  account: AccountRow
  comfortable?: boolean
}>()
const emit = defineEmits<{
  forecastRequested: [account: AccountRow]
}>()

const quotaWindows = computed(() => props.account.quota.windows)
const now = useUiClock()
const weeklyForecast = computed(() => weeklyForecastPresentation(props.account.usage, now.value.getTime()))
const visibleQuotaWindows = computed(() => visibleSummaryQuotaWindows(quotaWindows.value))
const summaryEntries = computed(() => groupedAccountQuotaWindows(visibleQuotaWindows.value))
const recentUsageEntry = computed(() => recentlyUsedQuotaEntry(
  summaryEntries.value,
  props.account.usage.models,
))
const tokenDisplay = computed(() => {
  const window = representativeQuotaWindow(recentUsageEntry.value) ?? recentUsageEntry.value?.windows[0]
  if (window) {
    const tokens = quotaWindowTokens(window)
    return tokens && tokens.total > 0 ? tokens.display : null
  }
  const usage = props.account.usage
  return (usage.totalTokens ?? 0) > 0 && usage.windowKind === 'recent_week' ? usage.totalTokensDisplay : null
})
const additionalEntryCount = computed(() => Math.max(summaryEntries.value.length - 1, 0))
const usdCost = computed(() => props.account.usage.costs.find(cost => cost.currency.toUpperCase() === 'USD'))
const accountTypeLabel = computed(() => {
  if (props.account.authenticationKind === 'siwc')
    return 'SIWC'
  if (props.account.authenticationKind === 'oauth')
    return 'OAuth'
  if (props.account.authenticationKind === 'api_key')
    return 'API Key'
  if (props.account.authenticationKind === 'setup_token')
    return 'Setup Token'
  return props.account.authenticationKind || '未知类型'
})
</script>

<template>
  <div class="box-border grid min-h-16.5 w-full min-w-0 content-center gap-1.5 py-1.5">
    <div data-account-usage-header class="flex min-h-3.5 min-w-0 items-baseline justify-between gap-2 leading-none">
      <span
        v-if="tokenDisplay"
        class="flex min-w-0 items-baseline gap-1 font-mono tabular-nums"
      >
        <strong class="truncate text-cp-xs font-heavy text-cp-text">
          {{ tokenDisplay }}
        </strong>
        <span class="shrink-0 text-[9px] font-emphasis text-cp-text-quaternary">
          Tokens
        </span>
      </span>
      <div v-if="$slots.health" data-account-mobile-health class="ml-auto shrink-0 self-center">
        <slot name="health" />
      </div>
      <span class="ml-auto min-w-0 truncate text-[10px] font-emphasis text-cp-text-tertiary">
        {{ accountTypeLabel }}
      </span>
    </div>
    <AccountQuotaOverdraftStatus
      v-if="account.provider === 'openai' && account.quota.overdraft"
      :state="account.quota.overdraft"
    />
    <template v-if="summaryEntries.length > 0">
      <div v-if="recentUsageEntry" class="flex min-w-0 items-end gap-2">
        <div class="flex min-w-0 flex-1">
          <AccountQuotaSummaryEntry
            :comfortable="comfortable"
            :label="recentUsageEntry.label"
            :overdraft="account.quota.overdraft"
            :windows="recentUsageEntry.windows"
          />
        </div>
        <span
          v-if="additionalEntryCount > 0"
          class="grid h-5 min-w-5 shrink-0 place-items-center rounded-cp bg-cp-fill-quaternary px-1.5 font-mono text-[9px] font-heavy tabular-nums text-cp-text-tertiary"
        >
          +{{ additionalEntryCount }}
        </span>
      </div>
    </template>
    <div v-else-if="account.usage.windowKind === 'recent_week' || account.authenticationKind === 'siwc'" class="flex flex-wrap items-baseline justify-between gap-2 text-cp-xs">
      <span class="text-cp-text-secondary">{{ account.authenticationKind === 'siwc' ? t('accounts.quota.cumulative') : account.usage.windowLabelDisplay }}</span>
      <span v-if="(account.usage.totalTokens ?? 0) > 0" class="font-mono tabular-nums">{{ account.usage.totalTokensDisplay }} Tokens</span>
    </div>
    <AccountUsageWindow v-else variant="compact" />
    <div :class="comfortable ? 'flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1' : 'contents'" :data-account-inline-billing="comfortable || undefined">
      <AccountQuotaCredits
        v-if="account.capabilities?.quotaCredits ?? ((account.provider === 'openai' && account.authenticationKind === 'oauth') || account.provider === 'antigravity')"
        :account="account"
        :class="comfortable ? 'max-w-full' : undefined"
        compact
      />
      <div :class="comfortable ? 'contents' : 'flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1'" class="text-[10px] font-emphasis text-cp-text-tertiary">
        <span
          v-if="summaryEntries.length > 0 || account.usage.windowKind === 'recent_week' || account.authenticationKind === 'siwc'"
          class="min-w-0 break-all text-cp-text-quaternary"
          :title="usdCost ? undefined : '暂无统计数据，不代表账号不可用'"
        >
          消费：{{ usdCost?.estimatedAmountDisplay ?? '—' }}
        </span>
        <button
          v-if="account.capabilities?.quotaForecast"
          type="button"
          class="min-w-0 cursor-pointer text-left wrap-anywhere text-cp-primary-text underline decoration-dotted underline-offset-2"
          aria-haspopup="dialog"
          :title="weeklyForecast.title"
          @click.stop="emit('forecastRequested', account)"
        >
          预计周额度：{{ weeklyForecast.amount }}
        </button>
      </div>
    </div>
  </div>
</template>
