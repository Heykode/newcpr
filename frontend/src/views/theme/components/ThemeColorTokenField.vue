<script setup lang="ts">
import { useI18n } from 'vue-i18n'
import BaseColorPicker from '@/components/base/BaseColorPicker/index.vue'
import ThemeTokenLabel from './ThemeTokenLabel.vue'

withDefaults(defineProps<{
  label: string
  token: string
  value: string
  description?: string
  presets?: readonly string[]
  overridden?: boolean
  allowAlpha?: boolean
}>(), {
  description: undefined,
  presets: () => [],
  overridden: false,
  allowAlpha: false,
})

const emit = defineEmits<{
  change: [value: string]
  reset: []
}>()
const { t } = useI18n({ useScope: 'global' })
</script>

<template>
  <div class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-2 rounded-cp-lg bg-cp-fill-quaternary px-3 py-3">
    <ThemeTokenLabel :label="label" :token="token" :description="description" :overridden="overridden" @reset="emit('reset')" />

    <div class="flex items-center gap-1.5 rounded-cp bg-cp-bg-container p-1 shadow-cp-tertiary">
      <BaseColorPicker
        :model-value="value"
        :presets="presets"
        :allow-alpha="allowAlpha"
        :label="t('appearance.color.edit', { label })"
        @confirm="($event !== value || token === 'colorBgBase') && emit('change', $event)"
      />
      <span class="min-w-17 font-mono text-[10px] tabular-nums text-cp-text-secondary">{{ value }}</span>
    </div>
  </div>
</template>
