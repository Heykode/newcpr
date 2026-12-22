<script setup lang="ts" generic="Row extends object">
import type { ResolvedTableColumn } from './columns'
import type { useTableResize } from './useTableResize'
import { computed, useTemplateRef } from 'vue'
import { t } from '@/i18n'
import BasePopover from '../BasePopover.vue'

const props = defineProps<{
  resize: ReturnType<typeof useTableResize<Row>>
  column: ResolvedTableColumn<Row>
  width: number
}>()
const emit = defineEmits<{ reset: [] }>()
const handle = useTemplateRef<HTMLElement>('handle')
const preview = computed(() => props.resize.preview.value?.key === props.column.key
  ? props.resize.preview.value.width
  : undefined)
</script>

<template>
  <span v-if="resize.editing.value" class="text-cp-xs tabular-nums" :class="preview !== undefined && 'text-cp-primary-text'" aria-hidden="true">
    {{ preview ?? width }}<span v-if="width >= 64" class="ms-0.5 font-normal opacity-70">px</span>
  </span>
  <!-- eslint-disable-next-line vue-a11y/no-static-element-interactions -- 可聚焦的纵向分隔符支持键盘调宽与还原 -->
  <span
    ref="handle"
    class="absolute inset-y-0 right-0 z-10 w-2.5 cursor-col-resize touch-none border-r-2 border-transparent outline-none select-none hover:border-cp-primary focus-visible:border-cp-primary"
    role="separator"
    aria-orientation="vertical"
    :aria-label="t('common.table.resize', { column: column.label ?? column.key })"
    :aria-description="t('common.table.rulerHelp')"
    :aria-valuenow="preview ?? width"
    :aria-valuemin="resize.minimumWidth(column)"
    :aria-valuemax="4096"
    tabindex="0"
    @mousedown.stop
    @click.stop
    @pointerdown="resize.start($event, column)"
    @pointermove="resize.move"
    @pointerup="resize.finish"
    @pointercancel="resize.cancel"
    @lostpointercapture="resize.cancel"
    @vue:before-unmount="resize.cancel"
    @dblclick.stop.prevent="emit('reset')"
    @keydown.enter.stop.prevent="emit('reset')"
    @keydown="resize.keydown($event, column)"
  />
  <BasePopover
    v-if="resize.editing.value && preview === undefined"
    :anchor-element="handle" :hover-element="handle" class="absolute" role="tooltip" trigger="hover"
    :enterable="false" placement="top-end" :hover-close-delay="0"
  >
    <template #trigger />
    <div class="max-w-64 px-2.5 py-1.5 text-cp-xs">
      {{ t('common.table.rulerHelp') }}
    </div>
  </BasePopover>
</template>
