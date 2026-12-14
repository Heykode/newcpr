<script setup lang="ts">
import type { ProxyOption } from './AccountProxyOption.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import AccountProxyOption from './AccountProxyOption.vue'

defineProps<{ options: ProxyOption[], disabled: boolean }>()
const value = defineModel<string>({ required: true })
</script>

<template>
  <BaseSelect v-model="value" :options="options" :disabled="disabled">
    <template #selection="{ option }">
      <AccountProxyOption :option="option" :disabled="disabled" />
    </template>
    <template #option="{ option }">
      <AccountProxyOption :option="option" in-option />
    </template>
  </BaseSelect>
</template>
