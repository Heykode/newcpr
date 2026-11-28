<script setup lang="ts">
import type { ApiKey } from '@/api'
import { computed } from 'vue'
import BasePopover from '@/components/base/BasePopover.vue'
import { t } from '@/i18n'
import { formatDateTime } from '@/utils/date'

const props = defineProps<{ apiKey: Pick<ApiKey, 'enabled'> & Partial<Pick<ApiKey, 'validity' | 'validityStatus'>> }>()
const badge = computed(() => {
  if (!props.apiKey.enabled)
    return { label: t('common.status.disabled'), active: false }
  if (props.apiKey.validityStatus === 'scheduled')
    return { label: t('keys.validity.scheduled'), active: false }
  if (props.apiKey.validityStatus === 'expired')
    return { label: t('keys.validity.expired'), active: false }
  return { label: t(props.apiKey.validity?.expiresAt ? 'keys.validity.timeLimited' : 'keys.validity.noExpiry'), active: true }
})
const badgeClass = computed(() => [
  'inline-flex h-6 min-w-14 items-center justify-center rounded-full border-0 px-2 text-cp-sm leading-none font-bold',
  badge.value.active ? 'bg-cp-success-container text-cp-success-on-container' : 'bg-cp-fill-quaternary text-cp-text-secondary',
])
</script>

<template>
  <span v-if="!apiKey.validity?.expiresAt" :class="badgeClass">{{ badge.label }}</span>
  <BasePopover v-else trigger="hover-click" placement="top" :hover-delay="240">
    <template #trigger>
      <button type="button" :class="badgeClass" :aria-label="t('keys.validity.viewPeriod', { status: badge.label })">
        {{ badge.label }}
      </button>
    </template>
    <section role="dialog" :aria-label="t('keys.validity.label')" class="grid max-w-[calc(100vw-1rem)] gap-2 px-3 py-2.5 text-cp-sm">
      <strong>{{ t('keys.validity.label') }}</strong>
      <div>{{ t('keys.validity.startsAt') }}: {{ apiKey.validity.startsAt ? formatDateTime(apiKey.validity.startsAt) : '—' }}</div>
      <div>{{ t('keys.validity.expiresAt') }}: {{ formatDateTime(apiKey.validity.expiresAt) }}</div>
    </section>
  </BasePopover>
</template>
