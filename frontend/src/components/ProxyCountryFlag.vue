<script setup lang="ts">
import { computed } from 'vue'
import { countryFlagUrl } from '@/utils/countryFlag'
import { countryName, proxyExitLocation } from '@/utils/proxyLocation'

const props = defineProps<{ proxy: Parameters<typeof proxyExitLocation>[0] }>()
const country = computed(() => proxyExitLocation(props.proxy)?.country)
const flag = computed(() => country.value && countryFlagUrl(country.value))
</script>

<template>
  <img v-if="country && flag" :src="flag" :alt="countryName(country)" class="size-4.5 shrink-0" loading="lazy" decoding="async">
</template>
