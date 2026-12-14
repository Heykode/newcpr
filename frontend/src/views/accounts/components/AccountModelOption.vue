<script setup lang="ts">
import type { DaybreakTier } from '@/api'
import { computed, shallowRef, useTemplateRef } from 'vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import DaybreakFlags from '@/components/daybreak-flags/index.vue'
import { t } from '@/i18n'

const props = defineProps<{
  label: string
  daybreak?: DaybreakTier[]
  disabled?: boolean
}>()

const selected = defineModel<boolean>({ required: true })
const labelText = useTemplateRef<HTMLSpanElement>('labelText')
const accessibleLabel = computed(() => [
  props.label,
  ...(props.daybreak ?? []).map(tier => t(`accounts.daybreak.${tier}`)),
].join(', '))
const open = shallowRef(false)

function updateOpen(nextOpen: boolean) {
  const text = labelText.value
  open.value = nextOpen && Boolean(text && (text.scrollWidth > text.clientWidth || props.daybreak?.length))
}

function dismissTooltip(event: KeyboardEvent, close: () => void) {
  if (!open.value)
    return
  event.preventDefault()
  event.stopPropagation()
  close()
}
</script>

<template>
  <BasePopover :model-value="open" class="min-w-0 flex-1" trigger="hover" placement="top" @update:model-value="updateOpen">
    <template #trigger="{ close }">
      <!-- 点击 label 会转发第二次 click 到原生 input，按单次 change 打开触屏提示。 -->
      <BaseCheckbox v-model="selected" class="min-h-11 min-w-0 flex-1 px-3 py-2.5" show-label :label="accessibleLabel" :disabled="disabled" @change="updateOpen(true)" @keydown.esc="dismissTooltip($event, close)">
        <template #label>
          <span class="flex min-w-0 items-center gap-1.5">
            <span ref="labelText" class="truncate">{{ label }}</span>
            <DaybreakFlags v-if="daybreak?.length" :tiers="daybreak" />
          </span>
        </template>
      </BaseCheckbox>
    </template>
    <div class="max-w-[min(24rem,calc(100vw-2rem))] px-3 py-2 text-cp-sm wrap-anywhere">
      {{ accessibleLabel }}
    </div>
  </BasePopover>
</template>
