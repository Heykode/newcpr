<script setup lang="ts">
import type { UsageAccountIdentity } from '../utils/records'
import { computed } from 'vue'
import { usageAccountDisplay } from '../utils/records'

const props = defineProps<{ record: UsageAccountIdentity }>()
const display = computed(() => usageAccountDisplay(props.record))
</script>

<template>
  <span class="block max-w-full truncate text-cp-sm leading-none font-bold text-cp-text">
    {{ display.primary }}
  </span>
  <span v-if="display.secondary" class="mt-1 block max-w-full truncate font-mono text-cp-xs text-cp-text-secondary">
    {{ display.secondary }}
  </span>
</template>
