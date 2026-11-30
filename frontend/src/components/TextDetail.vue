<script setup lang="ts">
import BasePopover from './base/BasePopover.vue'

defineProps<{ text?: string | null }>()
</script>

<template>
  <BasePopover v-if="text" trigger="hover-click" placement="top-start" role="tooltip" class="max-w-full">
    <template #trigger>
      <span tabindex="0" class="min-w-0 max-w-full" :aria-label="text"><slot /></span>
    </template>
    <div class="max-w-[min(24rem,calc(100vw-2rem))] whitespace-pre-wrap px-3 py-2 text-cp-sm leading-relaxed wrap-anywhere">
      {{ text }}
    </div>
  </BasePopover>
  <slot v-else />
</template>
