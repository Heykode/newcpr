<script setup lang="ts">
import { ref, watch } from 'vue'
import BaseInput from '@/components/base/BaseInput.vue'
import { t } from '@/i18n'

const props = defineProps<{ label: string, nextDay?: boolean, disabled?: boolean, displayTime?: string }>()
const time = defineModel<string>({ required: true })
const draft = ref('')
function resetDraft() {
  draft.value = props.displayTime ?? time.value
}
watch([time, () => props.displayTime, () => props.disabled], resetDraft, { immediate: true })

function updateTime(value: string) {
  if (props.disabled)
    return
  // 允许键盘分段输入，临时空值不写入班次，失焦时恢复最近一次有效时间。
  draft.value = value
  if (/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(value))
    time.value = value
}
</script>

<template>
  <fieldset class="m-0 min-w-0 border-0 p-0">
    <legend class="mb-1.5 p-0 text-cp-sm font-semibold">
      {{ props.label }}<span v-if="nextDay" class="ml-1 text-cp-xs text-cp-primary">{{ t('accounts.schedule.nextDay') }}</span>
    </legend>
    <BaseInput
      type="time" step="60" size="sm" class="w-full tabular-nums" :model-value="draft"
      :disabled="disabled" :aria-label="label" @update:model-value="updateTime" @blur="resetDraft"
    />
  </fieldset>
</template>
