<script setup lang="ts">
import { RefreshCw } from '@lucide/vue'
import { useTemplateRef } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import IconHintPopover from '@/components/IconHintPopover.vue'
import { useRefreshSpin } from '@/composables/useRefreshSpin'

const props = defineProps<{
  label: string
  disabled?: boolean
  refreshing: boolean
}>()
const emit = defineEmits<{ refresh: [] }>()
const spinning = useRefreshSpin(() => props.refreshing, useTemplateRef('refreshIcon'))
</script>

<template>
  <IconHintPopover :label="label">
    <template #trigger>
      <BaseIconButton :label="label" :loading="spinning" :disabled="disabled" @click="emit('refresh')">
        <template #loading>
          <span ref="refreshIcon" class="inline-flex motion-safe:animate-spin">
            <RefreshCw class="size-4.5" aria-hidden="true" />
          </span>
        </template>
        <RefreshCw class="size-4.5" aria-hidden="true" />
      </BaseIconButton>
    </template>
  </IconHintPopover>
</template>
