<script setup lang="ts">
import type { DaybreakTier } from '@/api'
import { Flag } from '@lucide/vue'
import { t } from '@/i18n'

defineProps<{
  tiers: DaybreakTier[]
  explain?: boolean
}>()
</script>

<template>
  <span :class="explain ? 'grid gap-1 text-cp-sm leading-5 text-cp-text' : 'inline-flex shrink-0 items-center gap-0.5'">
    <span v-for="tier in tiers" :key="tier" class="inline-flex items-center gap-1.5">
      <Flag class="size-3 shrink-0 fill-current" :class="tier === 'blue' ? 'text-cp-blue-on-container' : 'text-cp-red-on-container'" aria-hidden="true" />
      <span :class="{ 'sr-only': !explain }">{{ tier === 'blue' ? t('accounts.daybreak.blue') : t('accounts.daybreak.red') }}</span>
    </span>
  </span>
</template>
