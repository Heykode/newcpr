<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import { CornerDownRight } from '@lucide/vue'
import { computed } from 'vue'

import IconHintPopover from '@/components/IconHintPopover.vue'
import { t } from '@/i18n'
import { usageModelDisplay } from '../utils/records'

const props = defineProps<{
  record: UsageDisplayRecord
  filterable?: boolean
}>()

const emit = defineEmits<{ filter: [] }>()
const modelDisplay = computed(() => usageModelDisplay(props.record))
</script>

<template>
  <div class="inline-grid max-w-full gap-1">
    <component
      :is="filterable ? 'button' : 'span'"
      :type="filterable ? 'button' : undefined"
      :disabled="filterable && !record.requestedModel"
      :class="{ 'cursor-pointer border-0 bg-transparent p-0 text-left hover:underline': filterable }"
      class="block max-w-full truncate font-mono text-cp-sm leading-none font-heavy text-cp-text"
      @click="filterable && emit('filter')"
    >
      {{ modelDisplay.primary }}
    </component>
    <div
      v-for="route in modelDisplay.routes"
      :key="route.kind"
      class="flex min-w-0 max-w-full items-center gap-1.25 text-cp-text-secondary"
    >
      <IconHintPopover :label="t('usage.status.mappedModel', { secondary: route.model })">
        <CornerDownRight
          class="size-3.25 shrink-0 text-cp-blue-text"

          stroke-width="2.4"
          aria-hidden="true"
        />
      </IconHintPopover>
      <code class="block truncate font-mono text-cp-xs leading-none font-bold">
        {{ route.model }}
      </code>
    </div>
  </div>
</template>
