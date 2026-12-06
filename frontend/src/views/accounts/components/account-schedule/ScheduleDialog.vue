<script setup lang="ts">
import { computed, useTemplateRef } from 'vue'
import BaseModal from '@/components/base/BaseModal/index.vue'

const props = withDefaults(defineProps<{
  title: string
  description?: string
  width?: string
  beforeClose?: () => boolean | Promise<boolean>
  closeOnPressEscape?: boolean
}>(), { closeOnPressEscape: true })
const emit = defineEmits<{ close: [] }>()
const open = defineModel<boolean>({ required: true })
const modal = useTemplateRef('modal')
let closing = false
async function close() {
  if (closing)
    return
  closing = true
  try {
    if (!props.beforeClose || await props.beforeClose()) {
      open.value = false
      emit('close')
    }
  }
  finally { closing = false }
}
const visible = computed({
  get: () => open.value,
  set: (value: boolean) => {
    if (!value)
      void close()
  },
})
defineExpose({ focus: () => modal.value?.focus() })
</script>

<template>
  <BaseModal ref="modal" v-model="visible" :title="title" :description="description" :size="width === '84rem' ? 'xl' : 'md'" :body-scrollable="width !== '84rem'" :close-on-escape="closeOnPressEscape" :max-width="width" draggable>
    <div v-if="$slots.description" class="mb-3">
      <slot name="description" />
    </div>
    <slot />
    <template v-if="$slots.footer" #footer>
      <slot name="footer" />
    </template>
  </BaseModal>
</template>
