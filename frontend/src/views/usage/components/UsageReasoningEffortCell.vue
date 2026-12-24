<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import { Bot, SquareDashedBottomCode } from '@lucide/vue'
import { computed } from 'vue'
import IconHintPopover from '@/components/IconHintPopover.vue'

import { t } from '@/i18n'
import { usageIsReview, usageIsSubagent, usageReasoningEffort } from '../utils/records'

const props = defineProps<{
  record: UsageDisplayRecord
}>()
const effort = computed(() => usageReasoningEffort(props.record))
</script>

<template>
  <span
    v-if="effort || usageIsSubagent(record) || usageIsReview(record)"
    class="inline-flex items-center gap-1 whitespace-nowrap text-cp-sm font-bold text-cp-text"
  >
    <span v-if="effort">{{ effort }}</span>
    <IconHintPopover
      v-if="usageIsSubagent(record)"
      class="inline-flex shrink-0 text-cp-purple-text"

      :label="t('usage.reasoning.subagentRequest')"
    >
      <Bot class="size-3.5" stroke-width="2.2" aria-hidden="true" />
    </IconHintPopover>
    <IconHintPopover
      v-if="usageIsReview(record)"
      class="inline-flex shrink-0 text-cp-purple-text"

      :label="t('usage.reasoning.reviewSubagentRequest')"
    >
      <SquareDashedBottomCode class="size-3.25" stroke-width="2.2" aria-hidden="true" />
    </IconHintPopover>
  </span>
  <span v-else class="text-cp-sm text-cp-text-tertiary">&mdash;</span>
</template>
