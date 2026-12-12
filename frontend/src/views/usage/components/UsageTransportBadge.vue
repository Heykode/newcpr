<script setup lang="ts">
import { computed } from 'vue'
import { usageTransportType, usageTransportTypeClass } from '../utils/records'

const props = defineProps<{
  transport?: string | null
}>()
const type = computed(() => usageTransportType(props.transport))
</script>

<template>
  <span
    class="inline-flex h-6 min-w-12 items-center justify-center rounded-full px-2 text-cp leading-none font-bold"
    :class="usageTransportTypeClass(type)"
  >
    {{ type }}
  </span>
</template>
