<script setup lang="ts">
import { GoogleAntigravity, Openai, Xai } from '@boxicons/vue'
import { Check, ChevronDown, LayoutGrid } from '@lucide/vue'
import { computed } from 'vue'
import { t } from '@/i18n'

import { PROVIDER_DISPLAY_NAMES } from '@/utils/providers'
import BaseButton from './base/BaseButton.vue'
import BaseDropdown from './base/BaseDropdown/index.vue'
import BaseMenuItem from './base/BaseMenuItem.vue'
import BaseSegmented from './base/BaseSegmented.vue'

withDefaults(
  defineProps<{
    disabled?: boolean
    compact?: boolean
  }>(),
  {
    disabled: false,
  },
)

const provider = defineModel<string>({ required: true })

const providerOptions = [
  { label: '全部平台', value: '', icon: LayoutGrid },
  { label: PROVIDER_DISPLAY_NAMES.openai, value: 'openai', icon: Openai },
  { label: PROVIDER_DISPLAY_NAMES.xai, value: 'xai', icon: Xai },
  { label: PROVIDER_DISPLAY_NAMES.antigravity, value: 'antigravity', icon: GoogleAntigravity },
]
const current = computed(() => providerOptions.find(option => option.value === provider.value) ?? providerOptions[0]!)
</script>

<template>
  <BaseDropdown v-if="compact" placement="bottom-end" menu-class="grid w-48 gap-1 p-1.5">
    <template #trigger="{ trigger }">
      <BaseButton v-bind="trigger" :disabled="disabled" :aria-label="`${t('common.providers.filter')}：${current.label}`" :title="current.label">
        <component :is="current.icon" class="size-4" aria-hidden="true" />
        <ChevronDown :size="13" aria-hidden="true" />
      </BaseButton>
    </template>
    <BaseMenuItem
      v-for="item in providerOptions"
      :key="item.value"
      :aria-current="provider === item.value"
      :disabled="disabled"
      class="aria-current:bg-cp-primary-container aria-current:text-cp-primary-on-container"
      @click="provider = item.value"
    >
      <template #icon>
        <component :is="item.icon" class="size-4" aria-hidden="true" />
      </template>
      <span class="flex items-center justify-between gap-2">{{ item.label }}<Check v-if="provider === item.value" :size="14" aria-hidden="true" /></span>
    </BaseMenuItem>
  </BaseDropdown>
  <BaseSegmented
    v-else
    v-model="provider"
    :label="t('common.providers.filter')"
    :options="providerOptions"
    :disabled="disabled"
    display="icon"
  />
</template>
