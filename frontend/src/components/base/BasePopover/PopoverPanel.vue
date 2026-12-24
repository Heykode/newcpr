<script setup lang="ts">
import type { CSSProperties } from 'vue'
import type { PanelState } from './usePopoverPanel'
import { computed, onMounted, shallowRef, useTemplateRef } from 'vue'

const props = defineProps<{ state: PanelState, container?: HTMLElement }>()
const owner = computed(() => props.state.owner)
const open = computed(() => !!owner.value?.open)
const panel = useTemplateRef<HTMLElement>('panel')
const leavePosition = shallowRef<CSSProperties>()

onMounted(() => {
  props.state.connect(panel.value)
})

function prepareEnter() {
  leavePosition.value = undefined
  owner.value?.beforeEnter()
}

function freezeLeavePosition(element: Element) {
  // 锚点可能在退场前消失，保存实际坐标并只做透明度过渡。
  const rect = element.getBoundingClientRect()
  leavePosition.value = {
    positionAnchor: 'none',
    positionVisibility: 'always',
    left: `${rect.left}px`,
    top: `${rect.top}px`,
    translate: 'none',
    transform: 'none',
    transitionProperty: 'opacity',
  }
}

function finishLeave() {
  if (open.value)
    return
  leavePosition.value = undefined
  owner.value?.closed()
}
</script>

<template>
  <Teleport :to="owner ? 'body' : container" :disabled="owner?.options.teleported === false">
    <Transition
      :name="owner?.options.transition"
      appear
      persisted
      @before-enter="prepareEnter"
      @enter="owner?.updatePosition()"
      @before-leave="freezeLeavePosition"
      @after-leave="finishLeave"
    >
      <div
        v-show="open"
        :id="owner?.id"
        ref="panel"
        :inert="!open"
        :role="owner?.options.role"
        :data-cp-placement="owner?.placement"
        class="fixed z-50 overflow-visible rounded-cp-lg border-0 bg-cp-bg-elevated text-left text-cp-text shadow-cp-popover"
        :class="owner?.motion"
        :style="[owner?.style, leavePosition]"
      >
        <span
          v-if="owner?.options.showArrow"
          class="pointer-events-none absolute size-2 rotate-45"
          :class="[owner.arrowSurface, owner.motion]"
          :style="owner.arrowStyle"
        />
        <slot />
      </div>
    </Transition>
  </Teleport>
</template>
