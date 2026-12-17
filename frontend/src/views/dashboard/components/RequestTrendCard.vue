<script setup lang="ts">
import type { dashboardTrendView, normalizeDashboardTrendKind } from '../composables/useDashboard'
import { toRef } from 'vue'

import BaseCard from '@/components/base/BaseCard.vue'
import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseChart from '@/components/charts/BaseChart.vue'
import { t } from '@/i18n'
import { useRequestTrendChart } from '../composables/useRequestTrendChart'

type TrendKind = ReturnType<typeof normalizeDashboardTrendKind>
type TrendView = ReturnType<typeof dashboardTrendView>

const props = withDefaults(defineProps<{
  points: TrendView['points']
  summary: TrendView['summary']
  loading?: boolean
  error?: string
}>(), {
  loading: false,
  error: '',
})

const emit = defineEmits<{
  trendChange: [kind: TrendKind]
}>()

const activeKind = defineModel<TrendKind>('kind', { required: true })
const {
  tabs,
  pinnedSummaryLabel,
  hasSamples,
  chartOption,
  summaryMarkerStyle,
  handleTrendChange,
  toggleSummarySeries,
  isSummarySeriesActive,
} = useRequestTrendChart({
  points: toRef(props, 'points'),
  summary: toRef(props, 'summary'),
  activeKind,
  onTrendChange: kind => emit('trendChange', kind),
})
</script>

<template>
  <BaseCard as="article" :title="t('dashboard.trends.title')" class="@container/trend min-h-95 w-full">
    <template #actions>
      <BaseSegmented
        v-model="activeKind"
        :label="t('dashboard.trends.metric')"
        :options="tabs"
        class="w-full max-w-61.5 sm:w-61.5"
        @update:model-value="handleTrendChange"
      />
    </template>

    <template #body>
      <div class="grid gap-3.5">
        <div class="grid min-h-[calc(3*var(--cp-font-size-xl)+4.5rem)] min-w-0 gap-1.5 rounded-xl bg-cp-fill-quaternary/45 p-1.5 @min-[32rem]/trend:min-h-[calc(var(--cp-font-size-xl)+10px+2.125rem)] @min-[32rem]/trend:grid-cols-3">
          <button
            v-for="item in props.summary"
            :key="item.label"
            type="button"
            :aria-label="t('dashboard.trends.highlight', { label: item.label })"
            :aria-pressed="pinnedSummaryLabel === item.label"
            class="group grid min-w-0 grid-cols-[8px_minmax(0,1fr)] items-center gap-x-2 rounded-lg border-0 bg-transparent px-2.5 py-2 text-left outline-none focus-visible:ring-2 focus-visible:ring-cp-control-outline"
            @click="toggleSummarySeries(item.label)"
          >
            <i
              class="size-2 rounded-full transition-transform duration-200 ease-out group-hover:scale-125 motion-reduce:transition-none"
              :style="summaryMarkerStyle(item)"
              :class="[
                isSummarySeriesActive(item.label) ? 'scale-125' : undefined,
                {
                  'bg-cp-info': item.tone === 'info',
                  'bg-cp-success': item.tone === 'success',
                  'bg-cp-warning': item.tone === 'warning',
                  'bg-cp-error': item.tone === 'danger',
                  'bg-cp-text-tertiary': item.tone === 'normal',
                },
              ]"
            />
            <span class="flex min-w-0 flex-wrap items-center justify-between gap-1.5 @min-[32rem]/trend:grid">
              <span class="text-[10px] leading-none font-bold text-cp-text-secondary">
                {{ item.label }}
              </span>
              <strong
                class="min-w-0 font-mono text-cp-xl leading-none font-heavy wrap-anywhere tabular-nums text-cp-text"
              >
                {{ item.value }}
              </strong>
            </span>
          </button>
        </div>

        <div class="relative h-55 w-full overflow-hidden">
          <BaseChart v-if="hasSamples" :option="chartOption" :height="220" />
          <BaseEmpty
            v-else-if="!loading"
            surface="none"
            :title="error || t('dashboard.trends.empty')"
            class="h-full place-content-center"
          />
        </div>
      </div>
    </template>
  </BaseCard>
</template>
