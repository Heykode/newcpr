<script setup lang="ts">
import type { dashboardSnapshotView, MetricTone } from '../composables/useDashboard'
import { CircleCheck, RefreshCw, ShieldAlert, TriangleAlert } from '@lucide/vue'
import { computed } from 'vue'
import BaseCard from '@/components/base/BaseCard.vue'

import BaseEmpty from '@/components/base/BaseEmpty.vue'
import { t } from '@/i18n'
import { formatCompactNumber } from '@/utils/number'
import { formatRelativeTime } from '@/utils/relative-time'
import AccountUsageWindow from '@/views/accounts/components/AccountUsageWindow/index.vue'
import { metricToneIconClasses, metricToneValueClasses } from '../constants'
import DashboardAccountIdentity from './DashboardAccountIdentity.vue'

type DashboardSnapshot = ReturnType<typeof dashboardSnapshotView>

const props = defineProps<{
  accounts: DashboardSnapshot['accountUsage']
  pool?: DashboardSnapshot['poolSummary']
  capacity?: DashboardSnapshot['capacityInfo']
  rotationStrategy?: string | null
}>()

const scheduleStats = computed(() => {
  const cap = props.capacity
  const display = (value: number | null | undefined) => value === null || value === undefined
    ? '—'
    : formatCompactNumber(value)
  return [
    { label: '默认并发', value: display(cap?.maxConcurrentPerAccount) },
    { label: '总槽位', value: display(cap?.totalSlots) },
    { label: '空闲槽位', value: display(cap?.availableSlots) },
  ]
})

const usedProgressStyle = computed(() => {
  const capacity = props.capacity
  if (!capacity?.totalSlots || capacity.totalSlots < 0 || capacity.usedSlots == null)
    return { width: '0' }

  const ratio = capacity.usedSlots / capacity.totalSlots
  if (!Number.isFinite(ratio) || ratio <= 0)
    return { width: '0' }

  return { width: `${Math.min(1, ratio) * 100}%`, minWidth: '3px' }
})

const usedRatio = computed(() => {
  const cap = props.capacity
  if (!cap || cap.totalSlots === null || cap.totalSlots === undefined)
    return '— / —'
  if (cap.usedSlots === null || cap.usedSlots === undefined)
    return `— / ${formatCompactNumber(cap.totalSlots)}`
  return `${formatCompactNumber(cap.usedSlots)} / ${formatCompactNumber(cap.totalSlots)}`
})

const strategyLabel = computed(() => {
  const s = props.rotationStrategy
  if (!s)
    return '—'
  const map: Record<string, string> = {
    smart: '智能调度（推荐）',
    quota_reset_priority: '额度重置优先',
    round_robin: '轮询',
    sticky: '智能粘性调度',
  }
  return map[s] || s
})

function toneIconClass(tone: string) {
  return metricToneIconClasses[tone as MetricTone]
}

function toneValueClass(tone: string) {
  return metricToneValueClasses[tone as MetricTone]
}

const accountStatusCounts = computed(() => {
  const p = props.pool
  if (!p)
    return null
  const normal = p.normal ?? 0
  const quotaPaused = p.quotaPaused ?? 0
  const quotaExhausted = p.quotaExhausted ?? 0
  const rateLimited = p.rateLimited ?? 0
  const disabled = p.disabled ?? 0
  const error = p.error ?? 0
  return {
    total: p.total,
    normal,
    quotaPaused,
    quotaExhausted,
    rateLimited,
    disabled,
    error,
    unavailable: p.unavailable,
  }
})

const statusRows = computed(() => {
  const p = props.pool
  const counts = accountStatusCounts.value
  if (!p || !counts) {
    return [
      { label: t('common.status.healthy'), description: t('dashboard.accountPool.empty'), value: '—', tone: 'success', icon: CircleCheck },
      { label: t('dashboard.accountPool.quotaLimited'), description: t('dashboard.accountPool.empty'), value: '—', tone: 'warning', icon: TriangleAlert },
      { label: t('dashboard.accountPool.rateLimited'), description: t('dashboard.accountPool.empty'), value: '—', tone: 'normal', icon: RefreshCw },
      { label: t('dashboard.accountPool.pending'), description: t('dashboard.accountPool.issueCountsEmpty'), value: '—', tone: 'danger', icon: ShieldAlert },
    ]
  }

  return [
    {
      label: t('common.status.healthy'),
      description: t('dashboard.accountPool.availableDescription'),
      value: String(counts.normal),
      tone: 'success',
      icon: CircleCheck,
    },
    {
      label: t('dashboard.accountPool.quotaLimited'),
      description: t('dashboard.accountPool.limitedQuotaDescription'),
      value: String(counts.quotaPaused + counts.quotaExhausted),
      tone: 'warning',
      icon: TriangleAlert,
    },
    {
      label: t('dashboard.accountPool.rateLimited'),
      description: t('dashboard.accountPool.limitedDescription'),
      value: String(counts.rateLimited),
      tone: 'normal',
      icon: RefreshCw,
    },
    {
      label: t('dashboard.accountPool.pending'),
      description: t('dashboard.accountPool.issueCounts', { disabled: counts.disabled, error: counts.error }),
      value: String(counts.disabled + counts.error),
      tone: 'danger',
      icon: ShieldAlert,
    },
  ]
})

const normalRate = computed(() => {
  const p = props.pool
  if (!p || p.total === 0)
    return '—'
  return `${((p.normal / p.total) * 100).toFixed(1)}%`
})

const statusBars = computed(() => {
  const counts = accountStatusCounts.value
  const total = counts?.total || 1
  return [
    { key: 'normal', pct: ((counts?.normal ?? 0) / total) * 100, cls: 'bg-cp-success' },
    { key: 'quotaPaused', pct: ((counts?.quotaPaused ?? 0) / total) * 100, cls: 'bg-cp-warning' },
    { key: 'quotaExhausted', pct: ((counts?.quotaExhausted ?? 0) / total) * 100, cls: 'bg-cp-warning' },
    { key: 'rateLimited', pct: ((counts?.rateLimited ?? 0) / total) * 100, cls: 'bg-cp-warning' },
    { key: 'pending', pct: (((counts?.disabled ?? 0) + (counts?.error ?? 0)) / total) * 100, cls: 'bg-cp-error' },
  ]
})
</script>

<template>
  <BaseCard as="article" class="w-full @min-[68rem]/dashboard:min-h-112.5">
    <div
      class="grid @min-[68rem]/dashboard:grid-cols-[minmax(0,0.9fr)_minmax(0,1.28fr)_minmax(280px,0.9fr)] @min-[68rem]/dashboard:gap-7"
    >
      <section class="min-w-0 w-full pb-6 @min-[68rem]/dashboard:h-100.5 @min-[68rem]/dashboard:pb-0">
        <h2 class="m-0 text-xl leading-[1.15] font-heavy text-cp-text">
          {{ t('dashboard.scheduling.title') }}
        </h2>
        <p class="mt-1.75 mb-0 text-cp leading-[1.15] font-semibold text-cp-text-secondary">
          {{ t('dashboard.scheduling.description') }}
        </p>

        <div class="mt-6.75 grid gap-4 @min-[68rem]/dashboard:h-82.5 @min-[68rem]/dashboard:grid-rows-[122px_90px_minmax(0,1fr)]">
          <div class="grid h-30.5 content-between rounded-cp-lg bg-cp-fill-alter/70 p-4 @min-[68rem]/dashboard:h-auto">
            <span class="block h-3.5 text-xs leading-[1.15] font-emphasis text-cp-text-secondary">{{ t('dashboard.scheduling.occupiedSlots') }}</span>
            <div>
              <div class="h-8.5">
                <strong
                  class="font-mono text-[32px] leading-[1.05] font-heavy tabular-nums text-cp-text"
                >
                  {{ usedRatio }}
                </strong>
              </div>
              <div class="cp-progress-track mt-4 h-2.5 w-full rounded-full bg-cp-progress-remaining" aria-hidden="true">
                <i
                  class="block h-full rounded-full bg-cp-success motion-safe:transition-[width] motion-safe:duration-400 motion-safe:ease-out"
                  :style="usedProgressStyle"
                />
              </div>
            </div>
          </div>

          <div
            class="grid h-22.5 grid-cols-3 gap-4 rounded-cp-lg bg-cp-fill-alter/70 p-4 @min-[68rem]/dashboard:h-auto"
          >
            <div v-for="stat in scheduleStats" :key="stat.label" class="grid content-between">
              <span class="text-xs leading-[1.15] font-emphasis text-cp-text-secondary">{{ stat.label }}</span>
              <strong
                class="block font-mono text-[21px] leading-[1.1] font-heavy tabular-nums text-cp-text"
              >
                {{ stat.value }}
              </strong>
            </div>
          </div>

          <div class="grid h-20.5 content-between rounded-cp-lg bg-cp-fill-alter/70 p-4 @min-[68rem]/dashboard:h-auto">
            <span class="text-xs leading-[1.15] font-emphasis text-cp-text-secondary">{{ t('dashboard.scheduling.strategy') }}</span>
            <strong class="block text-[17px] leading-[1.15] font-emphasis text-cp-text">
              {{ strategyLabel }}
            </strong>
          </div>
        </div>
      </section>

      <section class="@container min-w-0 w-full">
        <h2 class="m-0 text-xl leading-[1.15] font-heavy text-cp-text">
          {{ t('dashboard.activeAccounts.title') }}
        </h2>
        <p class="mt-1.75 mb-0 text-cp leading-[1.15] font-semibold text-cp-text-secondary">
          {{ t('dashboard.activeAccounts.sortByRecent') }}
        </p>

        <div
          class="mt-5 flex w-full flex-col gap-2 overflow-hidden @min-[68rem]/dashboard:mt-6.75 @min-[68rem]/dashboard:gap-2.5 @min-[68rem]/dashboard:@lg:h-82.5"
        >
          <BaseEmpty
            v-if="accounts.length === 0"
            :title="t('dashboard.activeAccounts.empty')"
            surface="inset"
            class="min-h-40 place-content-center @min-[68rem]/dashboard:min-h-82.5"
          />
          <TransitionGroup v-else name="account-usage" tag="div" class="relative flex w-full flex-col gap-2 @min-[68rem]/dashboard:gap-2.5">
            <article
              v-for="account in accounts"
              :key="account.id"
              class="grid w-full shrink-0 grid-cols-1 gap-3 rounded-xl bg-cp-fill-alter/70 px-3.5 py-3.5 transition-colors @min-[68rem]/dashboard:@lg:h-18.75 @min-[68rem]/dashboard:@lg:grid-cols-[minmax(0,1.32fr)_minmax(64px,0.4fr)_minmax(66px,0.42fr)_minmax(96px,0.7fr)] @min-[68rem]/dashboard:@lg:items-center @min-[68rem]/dashboard:@lg:gap-3 @min-[68rem]/dashboard:@lg:px-4 @min-[68rem]/dashboard:@lg:py-0"
            >
              <DashboardAccountIdentity
                :account="account"
                class="min-w-0 @min-[68rem]/dashboard:@lg:pr-4"
              />

              <span
                class="grid min-w-0 grid-cols-[minmax(0,0.82fr)_minmax(0,0.64fr)_minmax(104px,1fr)] items-start gap-3 @min-[68rem]/dashboard:@lg:contents"
              >
                <span class="grid min-w-0 gap-1">
                  <span class="text-cp-xs leading-none font-bold text-cp-text-quaternary">
                    {{ account.metric === 'requests' ? t('dashboard.metrics.requestCount') : t('dashboard.activeAccounts.todayTokens') }}
                  </span>
                  <strong
                    class="font-mono text-sm leading-[1.15] font-heavy tabular-nums text-cp-text"
                  >
                    {{ account.metricValueRaw == null ? '—' : formatCompactNumber(account.metricValueRaw) }}
                  </strong>
                </span>

                <span class="grid min-w-0 gap-1">
                  <span class="text-cp-xs leading-none font-bold text-cp-text-quaternary">{{ t('dashboard.activeAccounts.recent') }}</span>
                  <span
                    class="min-w-0 truncate text-xs leading-[1.15] font-bold text-cp-text-secondary"
                  >
                    {{ formatRelativeTime(account.lastUsedRelative, '—') }}
                  </span>
                </span>

                <AccountUsageWindow
                  v-if="account.usageWindow"
                  :window="account.usageWindow"
                  :show-local-value="false"
                  variant="metric"
                />
              </span>
            </article>
          </TransitionGroup>
        </div>
      </section>

      <section class="min-w-0 w-full pt-6 @min-[68rem]/dashboard:h-100.5 @min-[68rem]/dashboard:pt-0">
        <header class="flex h-12.5 items-start justify-between">
          <div>
            <h2 class="m-0 text-xl leading-[1.15] font-heavy text-cp-text">
              {{ t('dashboard.accountPool.title') }}
            </h2>
            <p class="mt-1 mb-0 text-cp leading-[1.15] font-emphasis text-cp-text-secondary">
              {{ t('dashboard.accountPool.description') }}
            </p>
          </div>
          <div class="grid justify-items-end">
            <strong
              class="font-mono text-2xl leading-[1.05] font-heavy tabular-nums text-cp-success-text"
            >
              {{ normalRate }}
            </strong>
            <span class="mt-0.5 text-xs leading-[1.15] font-bold text-cp-text-secondary">{{ t('dashboard.accountPool.healthyRate') }}</span>
          </div>
        </header>

        <div class="mt-5.5 h-10.5 w-full">
          <div class="flex h-4 items-center justify-between">
            <span class="text-xs leading-[1.15] font-emphasis text-cp-text-secondary">{{ t('dashboard.accountPool.distribution') }}</span>
            <span class="text-xs leading-[1.15] font-emphasis text-cp-error-text">{{ t('dashboard.accountPool.unavailableCount', { value: accountStatusCounts?.unavailable ?? '—' }) }}</span>
          </div>
          <div class="mt-2.5 flex h-3 w-full overflow-hidden rounded-full bg-cp-fill-tertiary">
            <i
              v-for="bar in statusBars"
              :key="bar.key"
              class="h-3 shrink-0 motion-safe:transition-[flex-basis] motion-safe:duration-400 motion-safe:ease-out"
              :class="bar.cls"
              :style="{ flexBasis: `${bar.pct}%` }"
            />
          </div>
        </div>

        <div class="mt-6.5 grid h-65.5 w-full gap-2.5">
          <div
            v-for="row in statusRows"
            :key="row.label"
            class="grid h-14.5 grid-cols-[28px_14px_minmax(0,1fr)_76px] items-center rounded-cp-lg bg-cp-fill-alter/70 px-3.5"
          >
            <span
              class="inline-flex size-7 items-center justify-center rounded-cp"
              :class="toneIconClass(row.tone)"
            >
              <component :is="row.icon" :size="16" />
            </span>
            <span class="col-start-3 grid gap-1">
              <strong class="text-sm leading-[1.15] font-emphasis text-cp-text">
                {{ row.label }}
              </strong>
              <span class="text-xs leading-[1.15] font-emphasis text-cp-text-secondary">{{ row.description }}</span>
            </span>
            <strong
              class="col-start-4 text-right font-mono text-[17px] leading-[1.15] font-heavy tabular-nums"
              :class="toneValueClass(row.tone)"
            >
              {{ row.value }}
            </strong>
          </div>
        </div>
      </section>
    </div>
  </BaseCard>
</template>

<style scoped>
@media (prefers-reduced-motion: no-preference) {
  .account-usage-move,
  .account-usage-enter-active,
  .account-usage-leave-active {
    transition:
      transform 420ms cubic-bezier(0.22, 1, 0.36, 1),
      opacity 180ms ease;
  }

  .account-usage-enter-from,
  .account-usage-leave-to {
    opacity: 0;
    transform: translateY(12px);
  }

  .account-usage-leave-active {
    position: absolute;
  }
}
</style>
