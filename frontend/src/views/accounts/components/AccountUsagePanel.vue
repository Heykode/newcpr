<script setup lang="ts">
import type { AccountRow } from '../constants'
import { ChartNoAxesCombined, Sigma } from '@lucide/vue'

import { computed } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import { defineTableColumns } from '@/components/base/BaseTable/columns'
import BaseTable from '@/components/base/BaseTable/index.vue'
import { t } from '@/i18n'
import { modelSuccessRateTextClass } from '../constants'

const props = defineProps<{
  account: AccountRow
}>()

const emit = defineEmits<{
  forecastRequested: [account: AccountRow]
}>()

type AccountModelUsage = AccountRow['usage']['models'][number]

const totalBilling = computed(() => props.account.usage.costs.find(cost => cost.currency.toUpperCase() === 'USD'))
const totalBillingDisplay = computed(() => totalBilling.value?.estimatedAmountDisplay ?? '—')
const hasUsageSummary = computed(() => (props.account.usage.totalTokens ?? 0) > 0 || totalBilling.value !== undefined)
const cumulativeCosts = computed(() => props.account.cumulativeCosts ?? [])

const modelUsageColumns = defineTableColumns<AccountModelUsage>([
  { key: 'model', label: '模型', kind: 'text', size: 'lg' },
  { key: 'requestCountDisplay', label: '调用', kind: 'numeric', size: 'xs' },
  { key: 'successRateDisplay', label: '成功率', kind: 'numeric', size: 'sm' },
  { key: 'inputTokensDisplay', label: '输入', kind: 'numeric', size: 'xs' },
  { key: 'outputTokensDisplay', label: '输出', kind: 'numeric', size: 'xs' },
  { key: 'cachedTokensDisplay', label: '缓存', kind: 'numeric', size: 'xs' },
  { key: 'totalTokensDisplay', label: '总计', kind: 'numeric', size: 'xs' },
  { key: 'billingAmountUsdDisplay', label: '计费', kind: 'numeric', size: 'sm' },
  { key: 'lastUsedAtDisplay', label: '最近请求', kind: 'datetime', size: 'sm' },
])
</script>

<template>
  <section class="grid gap-4 rounded-lg bg-cp-bg-container p-4 shadow-cp-tertiary xl:min-h-0 xl:grid-cols-[0.52fr_1.48fr]">
    <div class="xl:flex xl:min-h-0 xl:flex-col">
      <div class="mb-3 flex shrink-0 items-baseline justify-between gap-3">
        <h3 class="m-0 text-cp-lg font-heavy text-cp-text">
          Tokens 结构
        </h3>
        <span class="text-cp-xs font-emphasis text-cp-text-quaternary">{{ account.usage.windowLabelDisplay }}</span>
      </div>
      <div class="grid gap-2 xl:min-h-0 xl:flex-1 xl:grid-rows-5">
        <div class="flex items-center justify-between rounded-lg bg-cp-green-container px-3 py-2">
          <span class="text-cp-sm font-bold text-cp-green-on-container">{{ t('accounts.usage.input') }}</span>
          <strong class="font-mono text-cp text-cp-text" :class="{ invisible: (account.usage.inputTokens ?? 0) <= 0 }">
            {{ account.usage.inputTokensDisplay }}
          </strong>
        </div>
        <div class="flex items-center justify-between rounded-lg bg-cp-orange-container px-3 py-2">
          <span class="text-cp-sm font-bold text-cp-orange-on-container">{{ t('accounts.usage.output') }}</span>
          <strong class="font-mono text-cp text-cp-text" :class="{ invisible: (account.usage.outputTokens ?? 0) <= 0 }">
            {{ account.usage.outputTokensDisplay }}
          </strong>
        </div>
        <div class="flex items-center justify-between rounded-lg bg-cp-cyan-container px-3 py-2">
          <span class="text-cp-sm font-bold text-cp-cyan-on-container">{{ t('accounts.usage.cache') }}</span>
          <strong class="font-mono text-cp text-cp-text" :class="{ invisible: (account.usage.cachedTokens ?? 0) <= 0 }">
            {{ account.usage.cachedTokensDisplay }}
          </strong>
        </div>
        <div class="flex items-center justify-between rounded-lg bg-cp-blue-container px-3 py-2">
          <span class="text-cp-sm font-bold text-cp-blue-on-container">{{ t('accounts.usage.reasoning') }}</span>
          <strong class="font-mono text-cp text-cp-text" :class="{ invisible: (account.usage.reasoningTokens ?? 0) <= 0 }">
            {{ account.usage.reasoningTokensDisplay }}
          </strong>
        </div>
        <div class="flex items-center justify-between rounded-lg bg-cp-blue-container px-3 py-2">
          <span class="text-cp-sm font-bold text-cp-blue-on-container">读取</span>
          <strong class="font-mono text-cp text-cp-text" :class="{ invisible: (account.usage.readTokens ?? 0) <= 0 }">
            {{ account.usage.readTokensDisplay }}
          </strong>
        </div>
      </div>
    </div>

    <div class="min-w-0 pt-4 xl:flex xl:min-h-0 xl:flex-col xl:pt-0 xl:pl-4">
      <div class="mb-3 flex shrink-0 flex-wrap items-center gap-x-4 gap-y-2">
        <div class="flex shrink-0 items-center gap-1">
          <h3 class="m-0 text-cp-lg font-heavy text-cp-text">
            模型使用排行
          </h3>
          <BaseIconButton
            v-if="account.capabilities?.quotaForecast"
            :label="t('accounts.quota.forecastWeeklyMonthlyQuota')"
            size="sm"
            aria-haspopup="dialog"
            @click="emit('forecastRequested', account)"
          >
            <ChartNoAxesCombined class="size-3.5" :stroke-width="1.75" />
          </BaseIconButton>
        </div>

        <div class="ml-auto flex items-baseline gap-4">
          <div v-if="hasUsageSummary" class="flex items-baseline gap-1.5 whitespace-nowrap">
            <Sigma class="size-3.5 self-center text-cp-text-tertiary" :stroke-width="1.75" />
            <span>
              <span class="sr-only">总 Token：</span>
              <span class="font-mono text-cp-sm font-emphasis tabular-nums text-cp-text">
                {{ account.usage.totalTokensDisplay }}
              </span>
            </span>
            <span class="mx-0.5 text-[10px] leading-none font-emphasis text-cp-text-quaternary"> / </span>
            <span>
              <span class="sr-only">{{ t('accounts.usage.totalCharges') }}</span>
              <span class="font-mono text-cp-sm font-heavy tabular-nums text-cp-green-text">
                {{ totalBillingDisplay }}
              </span>
            </span>
          </div>
          <span class="whitespace-nowrap text-cp-xs font-emphasis text-cp-text-quaternary">{{ account.usage.windowLabelDisplay }}</span>
        </div>
      </div>

      <div class="h-56 min-w-0 xl:h-auto xl:min-h-0 xl:flex-1 xl:basis-0">
        <BaseTable
          :columns="modelUsageColumns"
          :rows="account.usage.models"
          row-key="model"
          density="compact"
          :empty-text="t('accounts.usage.noModelUsageYet')"
        >
          <template #successRateDisplay="{ row }">
            <span :class="modelSuccessRateTextClass(row.successRate)">
              {{ row.successRateDisplay }}
            </span>
          </template>
        </BaseTable>
      </div>
    </div>

    <dl class="m-0 grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-baseline gap-x-4 border-t border-cp-border-secondary pt-3 xl:col-span-2">
      <dt class="text-cp-sm font-heavy text-cp-text">
        累计消费
      </dt>
      <dd class="m-0 min-w-0 text-right">
        <ul v-if="cumulativeCosts.length > 0" class="m-0 grid min-w-0 list-none gap-1 p-0">
          <li
            v-for="cost in cumulativeCosts"
            :key="cost.currency"
            class="min-w-0 break-all font-mono text-cp-sm font-heavy tabular-nums text-cp-text"
          >
            {{ cost.estimatedAmountDisplay }}
          </li>
        </ul>
        <span v-else class="text-cp-sm font-emphasis text-cp-text-quaternary">
          暂无统计
        </span>
      </dd>
    </dl>
  </section>
</template>
