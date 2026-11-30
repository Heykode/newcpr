<script setup lang="ts">
import { CircleAlert } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import BaseIconButton from './base/BaseIconButton.vue'
import BasePopover from './base/BasePopover.vue'

defineProps<{ label: string, content?: string }>()

const canHover = useMediaQuery('(hover: hover)')
</script>

<template>
  <BasePopover class="h-4 items-center" :trigger="canHover ? 'hover-click' : 'click'" placement="top-start" :hover-delay="240">
    <template #trigger="{ open }">
      <BaseIconButton variant="link" size="sm" :label="label" :aria-expanded="open" aria-haspopup="dialog" class="size-6!">
        <CircleAlert class="size-3" aria-hidden="true" />
      </BaseIconButton>
    </template>
    <section role="dialog" :aria-label="label" class="max-w-72 whitespace-pre-line px-3 py-2 text-cp-sm leading-relaxed text-cp-text-secondary">
      <slot>{{ content }}</slot>
    </section>
  </BasePopover>
</template>
