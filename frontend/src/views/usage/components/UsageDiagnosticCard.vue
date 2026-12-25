<script setup lang="ts">
import type { getUsageRecordInsightsDiagnostics } from '@/api'
import { ChevronLeft, ChevronRight, CornerDownRight } from '@lucide/vue'
import { computed } from 'vue'
import BaseCard from '@/components/base/BaseCard.vue'

import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { defineTableColumns } from '@/components/base/BaseTable/columns'
import BaseTable from '@/components/base/BaseTable/index.vue'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import TextDetail from '@/components/TextDetail.vue'
import { t } from '@/i18n'
import { formatLocalizedCompactNumber as formatCompactNumber } from '@/utils/number'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import { formatDuration, formatPercent, formatUsd } from '../utils/format'

import { usageAccountDisplay } from '../utils/records'

type Diagnostics = Awaited<ReturnType<typeof getUsageRecordInsightsDiagnostics>>

const props = withDefaults(
  defineProps<{
    diagnostics: Diagnostics
    loading?: boolean
    error?: string
  }>(),
  {
    loading: false,
    error: '',
  },
)

defineEmits<{ pageChange: [page: number] }>()
const dimension = defineModel('dimension', { type: String, required: true })

const dimensionOptions = computed(() => [
  { label: t('usage.fields.model'), value: 'model' },
  { label: `Key × ${t('usage.fields.model')}`, value: 'keyModel' },
  { label: t('usage.filters.account'), value: 'account' },
  { label: t('usage.diagnostics.key'), value: 'apiKey' },
  { label: t('usage.fields.platformType'), value: 'provider' },
  { label: t('usage.diagnostics.transport'), value: 'transport' },
  { label: t('usage.filters.error'), value: 'failureClass' },
])

const resultDimension = computed(() => props.diagnostics.dimension || dimension.value)

const diagnosticColumns = computed(() => defineTableColumns<DiagnosticDisplayItem>([
  {
    key: 'nameDisplay',
    label: '维度',
    kind: 'custom',
    size: 'xl',
    grow: 1,
  },
  ...(['model', 'account'].includes(resultDimension.value)
    ? defineTableColumns<DiagnosticDisplayItem>([
        { key: 'providers', label: '平台', kind: 'custom', align: 'center', minWidth: resultDimension.value === 'model' ? 72 : 48 },
      ])
    : []),
  ...(resultDimension.value === 'account'
    ? defineTableColumns<DiagnosticDisplayItem>([
        { key: 'accountPlanType', label: '套餐', kind: 'status', minWidth: 80 },
      ])
    : []),
  {
    key: 'requestCount',
    label: '请求',
    kind: 'numeric',
    minWidth: 72,
  },
  ...(resultDimension.value === 'keyModel'
    ? []
    : [{
        key: 'impactScore',
        label: '风险分',
        kind: 'numeric' as const,
        size: 'sm' as const,
      }]),
  {
    key: 'errorCount',
    label: t('usage.health.errors'),
    kind: 'numeric',
    minWidth: 56,
  },
  { key: 'firstTokenP95Ms', label: '性能', kind: 'numeric', minWidth: 132 },
  {
    key: 'estimatedCost',
    label: '费用',
    kind: 'numeric',
    minWidth: 80,
  },
  ...(resultDimension.value === 'keyModel'
    ? [{ key: 'totalTokens' as const, label: 'Token', kind: 'numeric' as const, size: 'sm' as const }]
    : []),
]))

const resultDimensionLabel = computed(
  () => dimensionOptions.value.find(option => option.value === resultDimension.value)?.label ?? t('usage.diagnostics.dimensions'),
)

const sortedItems = computed(() => resultDimension.value === 'keyModel'
  ? props.diagnostics.items
  : [...props.diagnostics.items].sort(
      (left, right) => right.impactScore - left.impactScore || right.requestCount - left.requestCount,
    ),
)

type DiagnosticDisplayItem = Diagnostics['items'][number] & {
  nameDisplay: ReturnType<typeof diagnosticNameDisplay>
}

const displayItems = computed<DiagnosticDisplayItem[]>(() =>
  sortedItems.value.map(item => ({
    ...item,
    nameDisplay: diagnosticNameDisplay(item),
  })),
)
const hasData = computed(() => !props.loading && displayItems.value.length > 0)

function diagnosticNameDisplay(item: Diagnostics['items'][number]) {
  const { name, key } = item
  if (resultDimension.value === 'account') {
    const display = usageAccountDisplay({ accountName: name, accountEmail: item.accountEmail ?? null, accountId: key })
    return { ...display, full: display.secondary ? `${display.primary} (${display.secondary})` : display.primary }
  }
  const raw = name.trim() || '未知'
  const full
    = resultDimension.value === 'transport' ? ({ websocket: 'WS', http_sse: 'SSE' }[raw] ?? raw) : raw
  if (resultDimension.value === 'keyModel') {
    try {
      const pair: unknown = JSON.parse(key)
      if (Array.isArray(pair) && pair.length === 2 && pair.every(value => typeof value === 'string')) {
        const model = pair[1] as string
        const suffix = ` → ${model}`
        return {
          primary: full.endsWith(suffix) ? full.slice(0, -suffix.length) : full,
          secondary: model,
          full,
        }
      }
    }
    catch {}
  }
  if (!['model', 'account', 'keyModel'].includes(resultDimension.value)) {
    return { primary: full, secondary: '', full }
  }

  const [primary, secondary = ''] = full.split(/\s+(?:→|->)\s+/, 2)
  return {
    primary: primary || full,
    secondary,
    full,
  }
}
</script>

<template>
  <BaseCard
    as="article"
    :title="t('usage.diagnostics.title')"
    :description="t('usage.diagnostics.groupBy', { resultDimensionLabel })"
    class="@container/diagnostics h-105 min-h-105 max-h-105 min-w-0 w-full lg:h-full lg:min-h-90 lg:max-h-105"
  >
    <template #actions>
      <div class="flex justify-end">
        <BaseSegmented
          v-model="dimension"
          :label="t('usage.diagnostics.diagnosticDimension')"
          :options="dimensionOptions"
          :disabled="loading"
          class="min-w-60 @max-[48rem]/diagnostics:hidden"
        />
        <BaseSelect
          v-model="dimension"
          :aria-label="t('usage.diagnostics.diagnosticDimension')"
          :options="dimensionOptions"
          :disabled="loading"
          class="w-36 max-w-full @min-[48rem]/diagnostics:hidden"
        />
      </div>
    </template>

    <template #body>
      <p v-if="error && hasData" role="alert" class="shrink-0 text-cp-sm text-cp-error-text">
        {{ error }}
      </p>
      <BaseTable
        v-if="hasData"
        :key="resultDimension"
        class="min-h-0 w-full flex-1 xl:contain-[size]"
        :columns="diagnosticColumns"
        :rows="displayItems"
        density="compact"
        column-layout="content"
        row-key="key"
        :empty-text="t('usage.diagnostics.noDiagnosticDataYet')"
      >
        <template #header-nameDisplay>
          {{ resultDimensionLabel }}
        </template>

        <template #nameDisplay="{ row }">
          <ProviderIconGroup
            v-if="resultDimension === 'provider'"
            :provider="row.key === 'unrouted' ? null : row.key"
            show-platform-label
            size="sm"
          />
          <div v-else class="inline-grid max-w-full min-w-0 gap-1">
            <code
              class="block max-w-full whitespace-normal font-mono text-cp-sm leading-snug font-heavy text-cp-text [overflow-wrap:anywhere]"
            >
              {{ row.nameDisplay.primary }}
            </code>
            <span
              v-if="row.nameDisplay.secondary"
              class="flex min-w-0 items-center gap-1.25 text-cp-text-secondary"
            >
              <CornerDownRight
                v-if="resultDimension !== 'account'"
                class="size-3.25 shrink-0 text-cp-blue-text"
                stroke-width="2.4"
              />
              <code class="block min-w-0 whitespace-normal font-mono text-cp-xs font-bold [overflow-wrap:anywhere]">
                {{ row.nameDisplay.secondary }}
              </code>
            </span>
          </div>
        </template>

        <template #providers="{ row }">
          <ProviderIconGroup v-if="resultDimension === 'account'" :provider="row.providers?.[0]" :platform-icon="row.platformIcon" size="sm" />
          <div v-else-if="row.providers?.length" class="flex flex-wrap items-center justify-center gap-1">
            <ProviderIconGroup v-for="provider in row.providers" :key="provider" :provider="provider" size="sm" />
          </div>
          <span v-else>—</span>
        </template>
        <template #accountPlanType="{ row }">
          <AccountPlanBadge :authentication-kind="row.authenticationKind" :plan-type="row.accountPlanType" :plan-type-display="row.accountPlanTypeDisplay || ''" size="sm" />
        </template>
        <template #requestCount="{ row }">
          <span
            class="grid justify-items-end gap-1 font-mono leading-none tabular-nums"
          >
            <strong class="font-bold text-cp-text">
              <TextDetail :text="t('usage.diagnostics.successful', { count: formatCompactNumber(row.successCount) })">{{ formatCompactNumber(row.requestCount) }}</TextDetail>
            </strong>
            <small v-if="resultDimension !== 'keyModel'" class="text-[10px] font-emphasis text-cp-text-quaternary">
              {{ formatPercent(row.requestShare) }}
            </small>
          </span>
        </template>

        <template #impactScore="{ row }">
          <strong
            class="font-mono font-bold tabular-nums"
            :class="row.impactScore > 0.1 ? 'text-cp-error-text' : 'text-cp-text-secondary'"
            title="综合错误、未完成、重试、请求占比与 TTFT 的风险分（0–100）"
          >
            {{ formatCompactNumber(row.impactScore * 100) }}
          </strong>
        </template>

        <template #errorCount="{ row }">
          <strong
            class="font-mono font-bold tabular-nums"
            :class="row.errorCount > 0 ? 'text-cp-error-text' : 'text-cp-text-quaternary'"
            :aria-label="t('usage.diagnostics.errors', { count: formatCompactNumber(row.errorCount) })"
          >
            <TextDetail :text="t('usage.diagnostics.errorRate', { rate: formatPercent(row.errorRate) })">{{ formatCompactNumber(row.errorCount) }}</TextDetail>
          </strong>
        </template>

        <template #firstTokenP95Ms="{ row }">
          <div
            class="grid justify-items-end gap-1 font-mono leading-none whitespace-nowrap tabular-nums"
          >
            <span class="inline-flex items-baseline gap-1.5">
              <small class="text-[10px] font-emphasis text-cp-text-quaternary">TTFT</small>
              <strong class="font-bold text-cp-blue-text">
                {{ formatDuration(row.firstTokenP95Ms) }}
              </strong>
            </span>
            <small class="flex items-center gap-2 text-[10px] font-emphasis text-cp-text-quaternary">
              <span>P95 {{ formatDuration(row.latencyP95Ms) }}</span>
              <span :class="row.retryCount > 0 ? 'text-cp-orange-text' : undefined">
                <TextDetail :text="t('usage.diagnostics.retryRate', { rate: formatPercent(row.retryRate) })">{{ t('usage.diagnostics.retries', { count: formatCompactNumber(row.retryCount) }) }}</TextDetail>
              </span>
            </small>
          </div>
        </template>

        <template #estimatedCost="{ row }">
          <span class="grid min-w-0 grid-cols-[minmax(0,1fr)] justify-items-end gap-1 font-mono font-bold tabular-nums text-cp-green-text" :title="row.costIncomplete ? '部分请求费用未知' : undefined">
            <TextDetail :text="formatUsd(row.estimatedCost)">
              <span data-diagnostic-cost-value class="block max-w-full truncate">{{ formatUsd(row.estimatedCost) }}</span>
            </TextDetail>
            <small v-if="row.costIncomplete" class="text-cp-warning-text">部分</small>
          </span>
        </template>
        <template #totalTokens="{ row }">
          <span class="font-mono tabular-nums">{{ formatCompactNumber(row.totalTokens) }}</span>
        </template>
      </BaseTable>
      <BaseEmpty
        v-else
        size="sm"
        surface="none"
        :title="error || (loading ? '正在加载热点诊断数据' : '暂无诊断数据')"
        description="当前范围没有可诊断的请求记录"
        class="min-h-0 flex-1 place-content-center"
      />
      <nav v-if="dimension === 'keyModel'" aria-label="Key 模型分页" class="flex shrink-0 items-center justify-end gap-2 pt-2">
        <BaseIconButton
          label="上一页"
          size="sm"
          :disabled="loading || diagnostics.dimension !== dimension || diagnostics.currentPage <= 1"
          @click="$emit('pageChange', diagnostics.currentPage - 1)"
        >
          <ChevronLeft class="size-4" />
        </BaseIconButton>
        <span class="min-w-14 text-center text-cp-xs text-cp-text-secondary" aria-live="polite">第 {{ diagnostics.dimension === dimension ? diagnostics.currentPage : 1 }} 页</span>
        <BaseIconButton
          label="下一页"
          size="sm"
          :disabled="loading || diagnostics.dimension !== dimension || !diagnostics.hasMore"
          @click="$emit('pageChange', diagnostics.currentPage + 1)"
        >
          <ChevronRight class="size-4" />
        </BaseIconButton>
      </nav>
    </template>
  </BaseCard>
</template>
