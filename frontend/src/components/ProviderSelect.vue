<script setup lang="ts" generic="Value extends string">
import type { SegmentedOption } from '@/components/base/BaseSegmented.vue'
import type { BuiltinProvider } from '@/providers/catalog'
import { computed } from 'vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { t } from '@/i18n'
import { formatProviderLabel, PROVIDER_IDS, providerIcon } from '@/providers/catalog'

const props = withDefaults(defineProps<{ providers?: readonly Value[], display?: 'icon' | 'label', disabled?: boolean, ariaLabel?: string, leadingOption?: SegmentedOption | SegmentedOption[] }>(), { display: 'label', disabled: false })
const provider = defineModel<Value>({ required: true })
const options = computed(() => [
  ...(Array.isArray(props.leadingOption) ? props.leadingOption : props.leadingOption ? [props.leadingOption] : []),
  ...(props.providers ?? PROVIDER_IDS).map(value => ({ value, label: formatProviderLabel(value), icon: PROVIDER_IDS.includes(value as BuiltinProvider) ? providerIcon(value as BuiltinProvider) : undefined })),
])
function select(value: string) {
  if (options.value.some(option => option.value === value))
    provider.value = value as Value
}
</script>

<template>
  <BaseSegmented :class="{ '[&_svg]:size-3.25': display === 'icon' }" :display="display" :model-value="provider" :options="options" :disabled="disabled" :label="ariaLabel ?? t('common.providers.select')" @update:model-value="select" />
</template>
