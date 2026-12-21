<script setup lang="ts">
import type { getApiKeys } from '@/api'

type ApiKeyRow = Awaited<ReturnType<typeof getApiKeys>>['items'][number]

defineProps<{
  apiKey: ApiKeyRow
}>()
</script>

<template>
  <div class="flex min-w-0 flex-col gap-0.5">
    <span data-overflow-tooltip class="truncate text-cp font-bold text-cp-text">
      {{ apiKey.name }}
    </span>
    <span v-if="apiKey.label" data-overflow-tooltip class="truncate text-cp-sm font-emphasis text-cp-text-tertiary">
      {{ apiKey.label }}
    </span>
  </div>
</template>
