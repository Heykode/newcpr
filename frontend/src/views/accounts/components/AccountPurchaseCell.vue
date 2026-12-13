<script setup lang="ts">
import type { AccountPurchaseCost } from '@/api/modules/accounts'
import { purchaseCostLabel, purchaseCostTitle, purchaseProfitLabel } from '../utils/purchaseCost'

withDefaults(defineProps<{
  cost?: AccountPurchaseCost | null
  align?: 'center' | 'right'
}>(), {
  align: 'center',
})
</script>

<template>
  <div class="grid min-w-0 gap-0.5 text-cp-xs leading-4 tabular-nums whitespace-normal wrap-anywhere" :class="align === 'right' ? 'text-right' : 'text-center'" :title="purchaseCostTitle(cost)">
    <div><span class="text-cp-text-secondary">成本：</span><span data-account-breakeven>{{ purchaseCostLabel(cost) }}</span></div>
    <div><span class="text-cp-text-secondary">利润：</span><span data-account-profit :class="{ 'text-cp-success-text': cost?.profitCny != null }">{{ purchaseProfitLabel(cost) }}</span></div>
  </div>
</template>
