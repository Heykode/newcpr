<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import { Coins, Zap } from '@lucide/vue'

import { computed } from 'vue'
import IconHintPopover from '@/components/IconHintPopover.vue'
import { t } from '@/i18n'
import { usageBilling, usageBillingText } from '../utils/records'
import UsageDetailPopover from './UsageDetailPopover.vue'

const props = defineProps<{
  record: UsageDisplayRecord
}>()

const billing = computed(() => usageBilling(props.record))
const speedMode = computed(() => {
  const tier = props.record.serviceTier ?? billing.value?.serviceTierDisplay.toLowerCase()
  if (tier === 'fast' || tier === 'priority')
    return 'Fast'
  if (tier === 'ultrafast')
    return 'Ultrafast'
  return null
})
const speedModeLabel = computed(() => t('usage.billing.speedMode', { mode: speedMode.value }))
const billingItems = computed(() => {
  const value = billing.value
  if (!value)
    return []

  return [
    { label: '服务档位', value: value.serviceTierDisplay, tone: 'info' },
    { label: '倍率', value: value.multiplierDisplay, tone: 'info' },
    { label: '总费用', value: value.totalAmountDisplay, tone: 'success' },
    { label: '标准费用', value: value.standardAmountDisplay, tone: 'default' },
  ]
})

const amountItems = computed(() => {
  const value = billing.value
  if (!value)
    return []

  return [
    { label: value.image ? '文本输入费用' : '输入费用', value: value.inputAmountDisplay, accent: false },
    ...(value.image
      ? [
          { label: '图片输入费用', value: value.image.inputAmountDisplay, accent: false },
          { label: '图片缓存费用', value: value.image.cacheReadAmountDisplay, accent: false },
          { label: '图片输入单价', value: value.image.inputPriceDisplay, accent: true },
          { label: '图片缓存单价', value: value.image.cacheReadPriceDisplay, accent: true },
        ]
      : []),
    { label: value.image ? '图片输出费用' : '输出费用', value: value.outputAmountDisplay, accent: false },
    { label: value.image ? '文本输入单价' : '输入单价', value: value.inputPriceDisplay, accent: true },
    { label: value.image ? '图片输出单价' : '输出单价', value: value.outputPriceDisplay, accent: true },
    { label: value.image ? '文本缓存读取费用' : '缓存读取费用', value: value.cacheReadAmountDisplay, accent: false },
    { label: '缓存写入费用', value: value.cacheWriteAmountDisplay, accent: false },
    { label: '缓存写入单价', value: value.cacheWritePriceDisplay, accent: true },
  ]
})

function itemValueClass(tone?: string, accent?: boolean) {
  if (tone === 'success')
    return 'text-cp-success-text'
  if (tone === 'info' || accent)
    return 'text-cp-info-text'
  return 'text-cp-text'
}
</script>

<template>
  <div class="flex items-center justify-end gap-1.5">
    <span class="font-mono text-cp font-heavy tabular-nums text-cp-green-text">
      {{ usageBillingText(record) }}
    </span>

    <div v-if="billing || speedMode || record.quotaCreditsUsed" class="flex shrink-0 items-center gap-1">
      <IconHintPopover v-if="record.quotaCreditsUsed" :label="t('usage.billing.quotaCreditsUsed')" class="size-4 rounded-full text-cp-orange-text">
        <Coins class="size-3.5" stroke-width="2.2" aria-hidden="true" />
      </IconHintPopover>
      <IconHintPopover
        v-if="speedMode"
        class="inline-flex h-4 items-center rounded-full bg-cp-warning-container px-0.5 text-cp-warning-on-container"

        :label="speedModeLabel"
      >
        <Zap class="size-3" stroke-width="2.2" aria-hidden="true" />
        <Zap v-if="speedMode === 'Ultrafast'" class="size-3" stroke-width="2.2" aria-hidden="true" />
      </IconHintPopover>
      <UsageDetailPopover
        v-if="billing"
        :title="billing.longContextBillingApplied ? '长上下文计费明细' : '计费明细'"
        :trigger-label="billing.longContextBillingApplied ? '查看长上下文计费明细' : '查看费用明细'"
        :tone="billing.longContextBillingApplied ? 'warning' : 'primary'"
      >
        <div class="grid gap-1.5 text-cp-text-secondary">
          <div v-for="item in amountItems" :key="item.label" class="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-4">
            <span class="whitespace-nowrap">{{ item.label }}</span>
            <span class="justify-self-end whitespace-nowrap font-mono font-heavy" :class="itemValueClass(undefined, item.accent)">
              {{ item.value }}
            </span>
          </div>
        </div>
        <div class="mt-1 grid gap-1.5 rounded-cp bg-cp-fill-tertiary p-2 text-cp-text-secondary">
          <div v-for="item in billingItems" :key="item.label" class="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-4">
            <span class="whitespace-nowrap">{{ item.label }}</span>
            <span class="justify-self-end whitespace-nowrap font-mono font-heavy" :class="itemValueClass(item.tone)">
              {{ item.value }}
            </span>
          </div>
        </div>
      </UsageDetailPopover>
    </div>
  </div>
</template>
