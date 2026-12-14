<script setup lang="ts">
import { CircleAlert, CircleHelp } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import BaseIconButton from './base/BaseIconButton.vue'
import BasePopover from './base/BasePopover.vue'

defineProps<{ label: string, content?: string, wide?: boolean, compact?: boolean, hoverDelay?: number, icon?: 'alert' | 'question' }>()

const visible = defineModel<boolean>({ default: false })
const canHover = useMediaQuery('(hover: hover)')
</script>

<template>
  <BasePopover v-model="visible" class="h-4 items-center" :trigger="canHover ? 'hover-click' : 'click'" placement="top-start" :hover-delay="hoverDelay ?? 240">
    <template #trigger="{ open }">
      <BaseIconButton variant="link" size="sm" :label="label" :aria-expanded="open" aria-haspopup="dialog" :class="compact ? 'relative size-4! pointer-coarse:after:absolute pointer-coarse:after:-inset-1' : 'size-6!'">
        <component :is="icon === 'question' ? CircleHelp : CircleAlert" class="size-3" aria-hidden="true" />
      </BaseIconButton>
    </template>
    <section role="dialog" :aria-label="label" class="whitespace-pre-line text-cp-sm leading-relaxed text-cp-text-secondary" :class="wide ? 'max-h-[min(32rem,65dvh)] w-104 max-w-[calc(100vw-2rem)] overflow-y-auto overscroll-contain p-4' : 'max-w-72 px-3 py-2'">
      <slot>{{ content }}</slot>
    </section>
  </BasePopover>
</template>
