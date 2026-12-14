<script setup lang="ts">
import type { ToastMessage } from './toast'

import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from '@lucide/vue'
import { useElementHover, useFocusWithin } from '@vueuse/core'
import { useTemplateRef, watch } from 'vue'
import BaseIconButton from '../BaseIconButton.vue'
import { toast } from './toast'

const props = defineProps<{ message: ToastMessage }>()
const root = useTemplateRef<HTMLElement>('root')
const hovered = useElementHover(root)
const { focused } = useFocusWithin(root)
watch(hovered, held => held ? toast.pause(props.message.id, 'pointer') : toast.resume(props.message.id, 'pointer'))
watch(focused, held => held ? toast.pause(props.message.id, 'focus') : toast.resume(props.message.id, 'focus'))

const iconMap = {
  success: CheckCircle2,
  error: AlertCircle,
  warning: AlertTriangle,
  info: Info,
}

const titleMap = {
  success: '成功',
  error: '失败',
  warning: '警告',
  info: '信息',
}

const colorClasses = {
  success: {
    iconBg: 'bg-cp-success-container',
    icon: 'text-cp-success',
  },
  error: {
    iconBg: 'bg-cp-error-container',
    icon: 'text-cp-error',
  },
  warning: {
    iconBg: 'bg-cp-warning-container',
    icon: 'text-cp-warning',
  },
  info: {
    iconBg: 'bg-cp-info-container',
    icon: 'text-cp-info',
  },
}
</script>

<template>
  <article
    ref="root"
    class="pointer-events-auto flex min-h-16 w-90 max-w-[calc(100vw-1.5rem)] items-center gap-3 rounded-cp-notification bg-cp-bg-elevated px-3.5 py-3 shadow-cp"
    :role="message.type === 'error' ? 'alert' : 'status'"
    aria-atomic="true"
  >
    <div
      class="flex size-8.5 shrink-0 items-center justify-center rounded-cp"
      :class="colorClasses[message.type].iconBg"
    >
      <component
        :is="iconMap[message.type]"
        :size="18"
        :class="colorClasses[message.type].icon"
      />
    </div>

    <div class="flex min-w-0 flex-1 flex-col gap-1">
      <p class="m-0 wrap-anywhere text-cp leading-[1.15] font-bold text-cp-text">
        {{ message.title ?? titleMap[message.type] }}
      </p>
      <p
        class="m-0 max-h-48 overflow-auto whitespace-pre-wrap wrap-anywhere text-xs leading-snug font-semibold text-cp-text-secondary"
      >
        {{ message.message }}
      </p>
    </div>

    <BaseIconButton
      size="sm"
      variant="ghost"
      :label="`关闭${message.title ?? titleMap[message.type]}通知`"
      @click="toast.remove(message.id)"
    >
      <X :size="16" class="text-cp-text-quaternary" />
    </BaseIconButton>
  </article>
</template>
