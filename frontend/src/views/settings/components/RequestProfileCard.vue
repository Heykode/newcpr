<script setup lang="ts">
import type { ProviderRequestProfiles } from '@/api'
import type { BuiltinProvider } from '@/providers/catalog'

import ProviderRequestProfilesEditor from '@/components/request-profile/index.vue'

withDefaults(defineProps<{ provider: BuiltinProvider, active?: boolean, disabled?: boolean }>(), {
  active: true,
  disabled: false,
})

const model = defineModel<ProviderRequestProfiles>({ required: true })
</script>

<template>
  <ProviderRequestProfilesEditor
    v-model="model"
    :provider="provider"
    :active="active"
    :disabled="disabled"
  />
</template>
