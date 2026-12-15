<script setup lang="ts">
import type { ReplayDiagnosis, ReplaySample } from '@/api'
import { ChevronDown, History } from '@lucide/vue'
import { computed } from 'vue'
import { t } from '@/i18n'
import { formatInteger } from '@/utils/number'
import { attemptOutcomeText, fieldLabelClass } from '../utils/detail'
import { formatPercent } from '../utils/format'

const props = defineProps<{ replay: ReplayDiagnosis }>()
const uncached = computed(() => props.replay.first?.uncachedInputTokens)
const difference = computed(() => {
  const previous = props.replay.before?.uncachedInputTokens
  if (previous == null || uncached.value == null)
    return null
  return uncached.value - previous
})

function replayReason(reason: string | null) {
  switch (reason) {
    case 'quota_exhausted': return t('usage.replay.reasons.quota_exhausted')
    case 'pool_unavailable': return t('usage.replay.reasons.pool_unavailable')
    case 'fresh_connection_required': return t('usage.replay.reasons.fresh_connection_required')
    case 'connection_busy': return t('usage.replay.reasons.connection_busy')
    case 'latest_response_mismatch': return t('usage.replay.reasons.latest_response_mismatch')
    case 'reused_connection_lost': return t('usage.replay.reasons.reused_connection_lost')
    case 'upstream_rejected': return t('usage.replay.reasons.upstream_rejected')
    case 'transport_payload_too_large': return t('usage.replay.reasons.transport_payload_too_large')
    case 'scope_unavailable': return t('usage.replay.reasons.scope_unavailable')
    case 'history_unavailable': return t('usage.replay.reasons.history_unavailable')
    default: return reason || '—'
  }
}

const historyText = computed(() => {
  const history = props.replay.history
  if (!history)
    return t('usage.replay.unavailable')
  return {
    equal: t('usage.replay.equal'),
    instructions: t('usage.replay.instructions'),
    tools: t('usage.replay.tools'),
    message: t('usage.replay.message'),
    tool_result: t('usage.replay.tool_result'),
    input: t('usage.replay.input'),
  }[history]
})

const accountText = computed(() => {
  if (props.replay.accountChanged == null)
    return t('usage.replay.unavailable')
  return props.replay.accountChanged
    ? t('usage.replay.switched')
    : t('usage.replay.unchanged')
})
const cacheKeyText = computed(() => {
  if (props.replay.cacheKeyEqual == null)
    return t('usage.replay.unavailable')
  return props.replay.cacheKeyEqual
    ? t('usage.replay.equal')
    : t('usage.replay.different')
})

const facts = computed(() => [
  {
    label: t('usage.replay.reason'),
    value: replayReason(props.replay.reason),
  },
  {
    label: t('usage.replay.account'),
    value: accountText.value,
  },
  {
    label: t('usage.replay.cacheKey'),
    value: cacheKeyText.value,
  },
  {
    label: t('usage.replay.history'),
    value: historyText.value,
  },
])

function tokens(value?: number | null) {
  return value == null
    ? '—'
    : formatInteger(value)
}

function usageRow(label: string, sample: ReplaySample | null) {
  const total = sample?.inputTokens
  const cached = sample?.cachedInputTokens
  const share = total && cached != null && cached <= total
    ? cached / total
    : null
  return { label, sample, share }
}

const rows = computed(() => [
  usageRow(t('usage.replay.before'), props.replay.before),
  usageRow(t('usage.replay.first'), props.replay.first),
  usageRow(t('usage.replay.next'), props.replay.next),
])
</script>

<template>
  <details class="group min-w-0 rounded-cp-card bg-cp-fill-quaternary text-cp-sm text-cp-text">
    <summary class="grid cursor-pointer list-none gap-4 rounded-cp-card p-4 hover:bg-cp-fill-quaternary focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-cp-primary [&::-webkit-details-marker]:hidden">
      <span class="flex flex-wrap items-center justify-between gap-2">
        <span class="flex items-center gap-2 font-heavy">
          <History :size="16" class="hidden shrink-0 text-cp-primary-text sm:inline" aria-hidden="true" />
          {{ t('usage.replay.title') }}
        </span>
        <span class="ml-auto flex items-center gap-1 font-emphasis text-cp-primary-text">
          {{ t('usage.replay.compare') }}
          <ChevronDown :size="15" class="group-open:rotate-180" aria-hidden="true" />
        </span>
      </span>
      <span class="grid min-w-0 grid-cols-2 gap-4 wrap-anywhere sm:grid-cols-4 lg:grid-cols-6">
        <span class="col-span-full flex min-w-0 flex-col gap-1.5 lg:col-span-2">
          <span :class="fieldLabelClass">{{ t('usage.replay.firstUncached') }}</span>
          <span v-if="uncached != null" class="flex flex-wrap items-center gap-x-2 gap-y-1.5 tabular-nums">
            <strong class="text-cp leading-snug font-heavy">{{ formatInteger(uncached) }} {{ t('usage.replay.unit') }}</strong>
            <span
              v-if="difference != null"
              class="rounded-cp-sm px-1.5 py-0.5 text-cp-xs font-emphasis"
              :class="difference > 0 ? 'bg-cp-warning-container text-cp-warning-on-container' : 'bg-cp-fill-secondary text-cp-text-secondary'"
            >
              {{ t('usage.replay.delta', { change: (difference > 0 ? '+' : '') + formatInteger(difference) }) }}
            </span>
          </span>
          <span v-else class="font-emphasis">{{ t('usage.replay.noUsage') }}</span>
        </span>
        <span v-for="fact in facts" :key="fact.label" class="flex min-w-0 flex-col gap-1.5">
          <span :class="fieldLabelClass">{{ fact.label }}</span>
          <span class="leading-snug font-bold">{{ fact.value }}</span>
        </span>
      </span>
    </summary>
    <div class="overflow-x-auto px-2 pb-2">
      <table class="w-full text-right text-cp-xs tabular-nums sm:text-cp-sm" :aria-label="t('usage.replay.compare')">
        <thead class="text-cp-text-secondary">
          <tr>
            <th scope="col" class="py-1.5 pl-2 text-left">
              {{ t('usage.replay.stage') }}
            </th>
            <th scope="col">
              {{ t('usage.replay.total') }}
            </th>
            <th scope="col">
              {{ t('usage.replay.cached') }}
            </th>
            <th scope="col" class="pr-2">
              {{ t('usage.replay.uncached') }}
            </th>
            <th scope="col" class="hidden w-1/4 pr-2 sm:table-cell">
              {{ t('usage.replay.share') }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="({ label, sample, share }, index) in rows"
            :key="label"
            :class="index === 1 ? 'bg-cp-bg-container font-bold' : 'text-cp-text-secondary'"
          >
            <th scope="row" class="rounded-l-cp py-2.5 pl-2 text-left font-emphasis">
              {{ label }}
              <span v-if="sample && sample.logicalOutcome !== 'succeeded'" class="text-cp-xs">
                ({{ attemptOutcomeText(sample.logicalOutcome) }})
              </span>
            </th>
            <td>{{ tokens(sample?.inputTokens) }}</td>
            <td>
              {{ tokens(sample?.cachedInputTokens) }}
              <span v-if="share != null" class="block text-cp-xs font-normal text-cp-text-secondary sm:hidden">
                <span class="sr-only">{{ t('usage.replay.share') }}</span>
                {{ formatPercent(share) }}
              </span>
            </td>
            <td class="rounded-r-cp pr-2 sm:rounded-none">
              {{ tokens(sample?.uncachedInputTokens) }}
            </td>
            <td class="hidden rounded-r-cp pr-2 pl-6 sm:table-cell">
              <span class="flex items-center justify-end gap-2">
                <span v-if="share != null" aria-hidden="true" class="h-1.5 flex-1 overflow-hidden rounded-full bg-cp-fill-secondary">
                  <span class="block h-full rounded-full bg-cp-primary" :style="{ width: `${share * 100}%` }" />
                </span>
                <span class="min-w-13">{{ formatPercent(share) }}</span>
              </span>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </details>
</template>
