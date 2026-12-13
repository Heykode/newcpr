<script setup lang="ts">
import { shallowRef } from 'vue'
import BasePopover from '@/components/base/BasePopover.vue'

defineProps<{ label: string, inOption?: boolean, disabled?: boolean }>()
const anchor = shallowRef<HTMLElement>()

function show(event: PointerEvent) {
  if (event.pointerType !== 'touch')
    anchor.value = event.currentTarget as HTMLElement
}
</script>

<template>
  <span class="inline-flex shrink-0">
    <!-- 下拉项本身是按钮，提示层在旁边挂载，数字和延迟的点击仍交给选项。 -->
    <template v-if="inOption">
      <span class="inline-flex items-center" @pointerenter="show" @pointerleave="anchor = undefined">
        <span class="sr-only">{{ label }}</span>
        <span aria-hidden="true" class="inline-flex"><slot /></span>
      </span>
      <BasePopover
        v-if="anchor" :anchor-element="anchor" :model-value="true" :enterable="false"
        class="absolute!" role="tooltip" placement="top-end" @update:model-value="!$event && (anchor = undefined)"
      >
        <slot name="tip" />
      </BasePopover>
    </template>
    <BasePopover v-else class="pointer-events-auto" trigger="hover-click" :disabled="disabled" role="tooltip" placement="top-end">
      <template #trigger="{ id, open }">
        <button
          type="button" :aria-label="label" :aria-expanded="open" :aria-controls="open ? id : undefined" :disabled="disabled"
          class="inline-flex cursor-help items-center rounded-cp-sm border-0 bg-transparent p-0 focus-visible:outline-2 focus-visible:outline-cp-control-outline disabled:cursor-not-allowed"
        >
          <slot />
        </button>
      </template>
      <slot name="tip" />
    </BasePopover>
  </span>
</template>
