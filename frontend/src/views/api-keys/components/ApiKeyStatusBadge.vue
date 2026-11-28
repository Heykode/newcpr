<script setup lang="ts">
import type { ApiKey } from '@/api'
import { computed } from 'vue'
import BasePopover from '@/components/base/BasePopover.vue'
import { formatDateTime } from '@/utils/date'

const props = defineProps<{ apiKey: Pick<ApiKey, 'enabled'> & Partial<Pick<ApiKey, 'validity' | 'validityStatus'>> }>()
const badge = computed(() => {
  if (!props.apiKey.enabled)
    return { label: '已禁用', active: false }
  if (props.apiKey.validityStatus === 'scheduled')
    return { label: '未生效', active: false }
  if (props.apiKey.validityStatus === 'expired')
    return { label: '已过期', active: false }
  return { label: props.apiKey.validity?.expiresAt ? '限时有效' : '长期有效', active: true }
})
</script>

<template>
  <BasePopover trigger="hover-click" placement="top" :disabled="!apiKey.validity?.expiresAt" :hover-delay="240">
    <template #trigger>
      <button type="button" class="inline-flex h-6 min-w-14 items-center justify-center rounded-full border-0 px-2 text-cp-sm leading-none font-bold" :class="badge.active ? 'bg-cp-success-container text-cp-success-on-container' : 'bg-cp-fill-quaternary text-cp-text-secondary'" :aria-label="`${badge.label}，查看有效期`">
        {{ badge.label }}
      </button>
    </template>
    <section role="dialog" aria-label="有效期" class="grid max-w-[calc(100vw-1rem)] gap-2 px-3 py-2.5 text-cp-sm">
      <strong>有效期</strong>
      <div>生效时间：{{ apiKey.validity?.startsAt ? formatDateTime(apiKey.validity.startsAt) : '—' }}</div>
      <div>到期时间：{{ apiKey.validity?.expiresAt ? formatDateTime(apiKey.validity.expiresAt) : '—' }}</div>
    </section>
  </BasePopover>
</template>
