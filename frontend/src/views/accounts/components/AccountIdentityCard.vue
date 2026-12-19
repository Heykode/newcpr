<script setup lang="ts">
import type { AccountRow } from '../constants'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import AccountIdentityCell from './AccountIdentityCell.vue'
import AccountPlanBadge from './AccountPlanBadge.vue'

defineProps<{ account: AccountRow }>()
</script>

<template>
  <div class="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-3 rounded-cp bg-cp-fill-quaternary px-4 py-3.5">
    <AccountIdentityCell class="flex-[1_1_12rem]" :account="account" size="lg" />
    <div class="flex max-w-full items-center gap-2 sm:gap-3">
      <AccountPlanBadge
        :authentication-kind="account.authenticationKind"
        :plan-type="account.planType"
        :plan-type-display="account.planTypeDisplay"
        size="sm"
        wrap
      />
      <ProviderIconGroup
        class="shrink-0"
        :platform-icon="account.platformIcon"
        :provider="account.provider"
        :authentication-kind="account.authenticationKind"
      />
      <slot />
    </div>
  </div>
</template>
