<script lang="ts">
import type { OutboundProxyRecord } from '@/api/modules/proxies'
import { computed } from 'vue'
import { countryName, proxyExitLocation } from '@/utils/proxyLocation'

const flags = import.meta.glob<string>('/node_modules/circle-flags/flags/??.svg', { eager: true, import: 'default', query: '?url&no-inline' })
</script>

<script setup lang="ts">
const props = defineProps<{ proxy: OutboundProxyRecord }>()
const country = computed(() => proxyExitLocation(props.proxy)?.country)
const flag = computed(() => country.value && /^[A-Z]{2}$/u.test(country.value)
  ? flags[`/node_modules/circle-flags/flags/${country.value.toLowerCase()}.svg`]
  : undefined)
</script>

<template>
  <img v-if="country && flag" :src="flag" :alt="countryName(country)" class="size-4.5 shrink-0" loading="lazy" decoding="async">
</template>
