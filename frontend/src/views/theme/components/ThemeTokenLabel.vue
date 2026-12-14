<script setup lang="ts">
import { RotateCcw } from '@lucide/vue'
import { useI18n } from 'vue-i18n'
import BaseIconButton from '@/components/base/BaseIconButton.vue'

defineProps<{
  label: string
  token: string
  description?: string
  overridden?: boolean
}>()

const emit = defineEmits<{ reset: [] }>()
const { t } = useI18n({ useScope: 'global' })
</script>

<template>
  <div class="flex min-w-0 items-center justify-between gap-1">
    <div class="min-w-0">
      <strong class="block text-cp-sm font-bold wrap-anywhere text-cp-text">{{ label }}</strong>
      <code class="mt-1 block truncate font-mono text-[10px] text-cp-text-quaternary">{{ token }}</code>
      <p v-if="description" class="mt-1.5 mb-0 truncate text-[10px] leading-[1.45] font-emphasis text-cp-text-secondary">
        {{ description }}
      </p>
    </div>
    <BaseIconButton
      :class="{ invisible: !overridden }"
      :disabled="!overridden"
      :label="t('appearance.color.restoreDerivedValue', { label })"
      size="sm"
      variant="ghost"
      @click="emit('reset')"
    >
      <RotateCcw class="size-3.5" />
    </BaseIconButton>
  </div>
</template>
