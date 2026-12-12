<script setup lang="ts">
import { useTemplateRef } from 'vue'
import BasePopover from '@/components/base/BasePopover.vue'

defineOptions({ inheritAttrs: false })
defineProps<{ label: string, disabled?: boolean }>()

const popover = useTemplateRef('popover')
</script>

<template>
  <span v-if="disabled" v-bind="$attrs"><slot /></span>
  <BasePopover
    v-else
    ref="popover"
    :trigger="$slots.trigger ? 'hover' : 'hover-click'"
    placement="top"
    role="tooltip"
    :hover-delay="500"
    class="shrink-0 items-center"
    @click.capture="$slots.trigger && popover?.close()"
  >
    <template #trigger="{ open }">
      <slot name="trigger" :label="label">
        <button
          type="button"
          class="inline-flex cursor-help items-center justify-center focus-visible:outline-2 focus-visible:outline-cp-control-outline"
          v-bind="$attrs"
          :aria-label="label"
          :aria-expanded="open"
        >
          <slot />
        </button>
      </slot>
    </template>
    <div class="max-w-64 px-2.5 py-1.5 text-cp-xs font-medium text-cp-text">
      {{ label }}
    </div>
  </BasePopover>
</template>
