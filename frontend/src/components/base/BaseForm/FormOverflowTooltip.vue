<script setup lang="ts">
import { useEventListener, useTimeoutFn } from '@vueuse/core'
import { shallowRef, watch } from 'vue'
import BasePopover from '../BasePopover.vue'

const props = defineProps<{ target: HTMLElement, content: string }>()
const open = shallowRef(false)
// 触屏点击 label 会继续激活控件，等原生转发完成后再展示提示。
const { start, stop } = useTimeoutFn(() => {
  open.value = true
}, 0, { immediate: false })
let touch = false
useEventListener(() => props.target, 'pointerdown', (event) => {
  touch = event.pointerType === 'touch'
})
useEventListener(() => props.target, 'click', () => {
  if (touch) {
    if (!open.value && props.target.closest('label')?.control)
      start()
    else
      open.value = !open.value
  }
  touch = false
})
watch(() => props.target, () => {
  stop()
  touch = false
  open.value = false
})
</script>

<template>
  <BasePopover
    v-model="open" role="tooltip" trigger="hover" placement="top" :hover-delay="500"
    class="absolute" :anchor-element="target" :hover-element="target"
  >
    <div class="max-w-72 px-2.5 py-1.5 text-cp-xs wrap-anywhere">
      {{ content }}
    </div>
  </BasePopover>
</template>
