<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import { ArrowDown, ArrowUp } from '@lucide/vue'
import { computed } from 'vue'

import { t } from '@/i18n'
import { usageTokenDetails } from '../utils/records'
import UsageCacheIcon from './UsageCacheIcon.vue'
import UsageDetailPopover from './UsageDetailPopover.vue'

const props = defineProps<{
  record: UsageDisplayRecord
}>()

const tokenDetails = computed(() => usageTokenDetails(props.record))
const tokenItems = computed(() => [
  { label: '输入 Token', value: tokenDetails.value.inputTokensDisplay },
  { label: '输出 Token', value: tokenDetails.value.outputTokensDisplay },
  { label: '缓存读取 Token', value: tokenDetails.value.cachedTokensDisplay },
  { label: '缓存写入 Token', value: tokenDetails.value.cacheWriteTokensDisplay },
  { label: '推理 Token', value: tokenDetails.value.reasoningTokensDisplay },
  { label: t('usage.request.totalInput'), value: tokenDetails.value.totalInputTokensDisplay },
  { label: t('usage.page.cacheHitRate'), value: tokenDetails.value.cacheHitRateDisplay },
])
</script>

<template>
  <div class="@container/token flex items-center justify-end">
    <div class="flex flex-col items-end gap-1.5 pe-1.5 font-mono text-cp-sm leading-tight font-bold tabular-nums text-cp-text @max-[152px]/token:pe-0.5">
      <div class="flex items-center gap-2 @max-[152px]/token:gap-1">
        <span class="inline-flex items-center gap-1 text-cp-success-text @max-[152px]/token:gap-0.5">
          <ArrowDown class="size-3" />
          {{ tokenDetails.inputTokensDisplay }}
        </span>
        <span class="inline-flex items-center gap-1 text-cp-info-text @max-[152px]/token:gap-0.5">
          <ArrowUp class="size-3" />
          {{ tokenDetails.outputTokensDisplay }}
        </span>
      </div>
      <div class="flex items-center gap-1" :class="tokenDetails.cacheHitRate ? 'text-cp-warning-text' : 'text-cp-text-tertiary'">
        <UsageCacheIcon :rate="tokenDetails.cacheHitRate" />
        <span :class="{ 'text-cp-text-secondary': tokenDetails.cachedTokens == null }">
          {{ tokenDetails.cachedTokens == null ? '—' : tokenDetails.cachedTokensDisplay }}
        </span>
        <span class="sr-only">{{ t('usage.page.cacheHitRate') }} {{ tokenDetails.cacheHitRateDisplay }}</span>
      </div>
    </div>

    <UsageDetailPopover :title="t('usage.tokens.tokenDetails')" trigger-label="查看 Token 明细">
      <div class="grid gap-1.5 text-cp-text-secondary">
        <div v-for="item in tokenItems" :key="item.label" class="flex justify-between gap-4">
          <span class="whitespace-nowrap">{{ item.label }}</span>
          <span class="whitespace-nowrap font-mono font-heavy text-cp-text">
            {{ item.value }}
          </span>
        </div>
      </div>
      <div class="mt-1 flex justify-between border-t border-cp-split pt-2">
        <span class="whitespace-nowrap text-cp-text-secondary">{{ t('usage.tokens.totalTokens') }}</span>
        <span class="whitespace-nowrap font-mono font-heavy text-cp-info-text">
          {{ tokenDetails.totalTokensDisplay }}
        </span>
      </div>
    </UsageDetailPopover>
  </div>
</template>
