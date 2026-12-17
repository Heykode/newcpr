<script setup lang="ts">
import type { IconPickerEmits, IconPickerProps } from './types'
import { ChevronDown, Search, Shapes, X } from '@lucide/vue'
import { useElementSize, useEventListener } from '@vueuse/core'
import { computed, nextTick, provide, shallowRef, useAttrs, useTemplateRef, watch } from 'vue'
import Empty from '../BaseEmpty.vue'
import { useFormDisabled } from '../BaseForm/composables/useFormDisabled'
import { useFormField } from '../BaseForm/composables/useFormField'
import { formFieldKey } from '../BaseForm/context'
import Input from '../BaseInput.vue'
import Popover from '../BasePopover.vue'
import { clearButtonClass } from '../controls/clear-button'
import { getInputClasses } from '../controls/input-styles'
import { isComposingKey } from '../controls/keyboard'
import { useLocale } from '../controls/locale'
import { useComponentSize } from '../controls/size'
import IconPickerGlyph from './components/IconPickerGlyph.vue'
import IconPickerGrid from './components/IconPickerGrid.vue'

defineOptions({ inheritAttrs: false })
const props = withDefaults(defineProps<IconPickerProps>(), { validateEvent: true, clearable: false, disabled: undefined })
const emit = defineEmits<IconPickerEmits>()
const model = defineModel<string>()
const attrs = useAttrs()
const locale = useLocale()
const disabled = useFormDisabled(props)
const size = useComponentSize(() => props.size)
const { controlId, invalid, describedBy, ariaRequired, rootAttrs, controlAttrs, validate } = useFormField(attrs, () => props.validateEvent)
// 搜索与选项是字段内部操作，不另行注册表单控件
provide(formFieldKey, null)
const open = shallowRef(false)
const query = shallowRef('')
const trigger = useTemplateRef<HTMLButtonElement>('trigger')
const { width: triggerWidth } = useElementSize(trigger)
const panel = useTemplateRef<HTMLElement>('panel')
const search = useTemplateRef<InstanceType<typeof Input>>('search')
const grid = useTemplateRef<InstanceType<typeof IconPickerGrid>>('grid')
let openingEdge: 'first' | 'last' | undefined
const selected = computed(() => props.options.find(option => option.value === model.value))
const canClear = computed(() => props.clearable && model.value !== undefined && !disabled.value)
const label = computed(() => selected.value?.label ?? model.value ?? props.placeholder ?? locale.value.iconPicker.placeholder)
const controlLabel = computed(() => typeof attrs['aria-label'] === 'string' ? attrs['aria-label'] : locale.value.iconPicker.label)
const results = computed(() => {
  const term = query.value.trim().toLocaleLowerCase()
  if (term)
    return props.options.filter(option => `${option.label} ${option.value}`.toLocaleLowerCase().includes(term))
  // 已选项置顶，打开时无需加载它之前的全部异步图标
  return selected.value ? [selected.value, ...props.options.filter(option => option !== selected.value)] : props.options
})
const focus = () => trigger.value?.focus({ preventScroll: true })
function close() {
  open.value = false
}
function show(edge?: 'first' | 'last') {
  if (disabled.value)
    return
  openingEdge = edge
  open.value = true
}
function select(value?: string) {
  if (disabled.value)
    return
  model.value = value
  emit('change', value)
  void validate('change')
  close()
  focus()
}
function clear() {
  if (disabled.value)
    return
  select()
  emit('clear')
}
function blur(event: FocusEvent) {
  if (event.relatedTarget === trigger.value || panel.value?.contains(event.relatedTarget as Node | null))
    return
  emit('blur', event)
  void validate('blur')
}
function dismiss(event: KeyboardEvent) {
  if (!open.value || isComposingKey(event))
    return
  if (event.key === 'Escape' || event.key === 'Tab') {
    event.stopPropagation()
    if (event.key === 'Escape')
      event.preventDefault()
    // 先回到字段再让浏览器执行 Tab，跨 Teleport 仍按表单顺序离开
    close()
    focus()
  }
}
function triggerKeydown(event: KeyboardEvent) {
  if (isComposingKey(event))
    return
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    show(event.key === 'ArrowUp' ? 'last' : 'first')
  }
  else {
    dismiss(event)
  }
}
function searchKeydown(event: KeyboardEvent) {
  if (isComposingKey(event))
    return
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    void grid.value?.focus(event.key === 'ArrowUp' ? 'last' : 'first')
  }
  else if (event.key === 'Enter') {
    event.preventDefault()
    const first = results.value.find(option => !option.disabled)
    if (first)
      select(first.value)
  }
}
useEventListener(panel, 'keydown', dismiss)
useEventListener(panel, 'focusout', blur)
watch(open, async (visible) => {
  emit('visibleChange', visible)
  query.value = ''
  if (!visible)
    return
  await nextTick()
  if (!open.value)
    return
  if (openingEdge)
    void grid.value?.focus(openingEdge)
  else search.value?.focus()
})
watch(disabled, (value) => {
  if (value)
    close()
})
defineExpose({ focus, blur: () => trigger.value?.blur(), open: () => show(), close, clear })
</script>

<template>
  <Popover v-bind="rootAttrs" v-model="open" class="cp-icon-picker w-full" placement="bottom-start" transition="cp-slide-fade" :show-arrow="false" :disabled="disabled">
    <template #trigger="{ id }">
      <div class="group/icon-picker relative flex w-full items-center gap-2" :class="getInputClasses(size, disabled, invalid, { open })">
        <button
          :id="controlId" ref="trigger" v-bind="controlAttrs" type="button" :disabled="disabled"
          class="absolute inset-0 size-full cursor-pointer rounded-cp border-0 bg-transparent p-0 text-inherit outline-none disabled:cursor-not-allowed"
          :aria-expanded="open" :aria-controls="open ? id : undefined" aria-haspopup="dialog"
          :aria-describedby="describedBy" :aria-invalid="invalid || undefined" :aria-required="ariaRequired"
          @click="openingEdge = undefined" @keydown="triggerKeydown" @focus="emit('focus', $event)" @blur="blur"
        >
          <span class="sr-only">{{ label }}</span>
        </button>
        <IconPickerGlyph :icon="selected?.icon ?? Shapes" :class="disabled ? 'text-cp-text-disabled' : 'text-cp-text-secondary'" />
        <span class="pointer-events-none min-w-0 flex-1 truncate text-left" :class="[selected && 'font-semibold', !selected && !disabled && 'text-cp-text-quaternary']" aria-hidden="true">{{ label }}</span>
        <span class="pointer-events-none relative inline-grid size-(--field-row) shrink-0 place-items-center">
          <ChevronDown class="size-4 text-(--field-affix) transition-transform motion-reduce:transition-none" :class="[open && 'rotate-180', canClear && !open && 'group-hover/icon-picker:opacity-0 group-focus-within/icon-picker:opacity-0']" aria-hidden="true" />
          <button v-if="canClear && !open" type="button" :aria-label="clearLabel ?? locale.iconPicker.clear" :class="clearButtonClass" class="pointer-events-none absolute inset-0 opacity-0 group-hover/icon-picker:pointer-events-auto group-hover/icon-picker:opacity-100 group-focus-within/icon-picker:pointer-events-auto group-focus-within/icon-picker:opacity-100" @mousedown.prevent @click.stop="clear">
            <X :size="14" aria-hidden="true" />
          </button>
        </span>
      </div>
    </template>
    <div ref="panel" role="dialog" :aria-label="controlLabel" :style="{ width: `${triggerWidth}px` }" class="flex max-h-[calc(100dvh-2rem)] max-w-[calc(100vw-2rem)] flex-col">
      <div class="shrink-0 p-2 pb-1">
        <Input ref="search" v-model="query" size="sm" :aria-label="locale.iconPicker.search" :placeholder="locale.iconPicker.search" :validate-event="false" autocomplete="off" @keydown="searchKeydown">
          <template #prefix>
            <Search class="size-3.5" aria-hidden="true" />
          </template>
        </Input>
      </div>
      <IconPickerGrid v-if="results.length" ref="grid" :options="results" :value="model" :label="controlLabel" @select="select" />
      <Empty v-else :title="query ? locale.select.noMatches : locale.select.empty" size="sm" surface="none" role="status" />
    </div>
  </Popover>
</template>
