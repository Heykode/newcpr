<script setup lang="ts">
import { computed } from 'vue'
import FormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import { t } from '@/i18n'
import { MAX_QUALITY_INTERVAL_SECONDS, MIN_QUALITY_INTERVAL_SECONDS } from './schedule'

const interval = defineModel<number | null | undefined>({ default: null })
const seconds = computed({
  get: () => interval.value == null ? '' : String(interval.value),
  set: (value: string) => { interval.value = value.trim() === '' ? null : Number.isFinite(Number(value)) ? Number(value) : 0 },
})
</script>

<template>
  <div class="grid min-w-0 gap-2">
    <FormItem label="异常后的检测频率">
      <BaseInput v-model="seconds" type="number" aria-label="异常后的检测频率" inputmode="numeric" :min="MIN_QUALITY_INTERVAL_SECONDS" :max="MAX_QUALITY_INTERVAL_SECONDS" :step="1" placeholder="留空则沿用正常频率">
        <template #suffix>
          {{ t('settings.autoDisable.seconds') }}
        </template>
      </BaseInput>
    </FormItem>
    <p class="text-xs text-cp-text-secondary">
      检测结果未恢复正常或账号额度仍耗尽时使用此频率；两者都正常后恢复正常频率。
    </p>
  </div>
</template>
