<script setup lang="ts">
import type { dashboardSnapshotView } from '../composables/useDashboard'
import { Key, LinkAlt } from '@boxicons/vue'
import { Bot } from '@lucide/vue'
import { computed } from 'vue'

import { accountPlatform } from '@/providers/catalog'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import { stablePresetVisualToneClass } from '@/views/accounts/utils/visualTone'

type DashboardSnapshot = ReturnType<typeof dashboardSnapshotView>
type DashboardAccount = DashboardSnapshot['accountUsage'][number]

const props = defineProps<{
  account: DashboardAccount
}>()

const email = computed(() => props.account.email?.trim() || String(props.account.id))
const displayTitle = computed(() => email.value.split('@')[0] || email.value)
const normalizedAuthenticationKind = computed(() =>
  props.account.authenticationKind?.trim().toLowerCase() || '',
)
const platform = computed(() => accountPlatform(props.account))

const authenticationLabel = computed(() => {
  if (normalizedAuthenticationKind.value === 'siwc')
    return 'SIWC'
  if (normalizedAuthenticationKind.value === 'oauth')
    return 'OAuth'
  if (normalizedAuthenticationKind.value === 'api_key')
    return 'API Key'
  return props.account.authenticationKind?.trim() || '未知认证类型'
})

const avatarToneClass = computed(() =>
  stablePresetVisualToneClass(props.account.id || props.account.email || email.value),
)
</script>

<template>
  <div class="flex min-w-0 items-center gap-3">
    <span class="relative inline-flex size-9 shrink-0">
      <span
        class="inline-flex size-9 items-center justify-center rounded-lg shadow-cp-tertiary"
        :class="avatarToneClass"
      >
        <component :is="platform.icon" v-if="platform.icon" class="size-3.5" />
        <span v-else class="text-cp-xs font-heavy">?</span>
        <span class="sr-only">{{ platform.label }}</span>
      </span>

      <span
        class="absolute -right-1 -bottom-1 inline-flex size-4 items-center justify-center rounded-[5px] bg-cp-bg-container text-cp-text shadow-cp-tertiary"
      >
        <LinkAlt v-if="normalizedAuthenticationKind === 'oauth'" class="size-2.5" />
        <Bot v-else-if="normalizedAuthenticationKind === 'siwc'" class="size-2.5" />
        <Key v-else-if="normalizedAuthenticationKind === 'api_key'" class="size-2.5" />
        <span v-else class="text-[8px] font-heavy text-cp-text-quaternary">?</span>
        <span class="sr-only">{{ authenticationLabel }}</span>
      </span>
    </span>

    <span class="min-w-0 flex-1">
      <span class="flex min-w-0 items-center gap-1.5">
        <strong class="min-w-0 truncate text-cp leading-[1.15] font-heavy text-cp-text">
          {{ displayTitle }}
        </strong>
        <AccountPlanBadge wrap class="max-w-2/3! shrink-0" :authentication-kind="account.authenticationKind" :plan-type="account.planType" :plan-type-display="account.planTypeDisplay" size="xs" />
      </span>
      <span
        class="mt-0.5 block min-w-0 truncate font-mono text-cp-xs font-emphasis text-cp-text-quaternary"
      >
        {{ email }}
      </span>
    </span>
  </div>
</template>
