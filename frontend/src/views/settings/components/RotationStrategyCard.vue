<script setup lang="ts">
import type { rotationOptions } from '../constants'
import type { QuotaResetConfig, SmartSchedulingConfig } from '@/api/modules/settings'
import type { FormRule } from '@/components/base/BaseForm/types'
import { RotateCcw } from '@lucide/vue'
import { computed } from 'vue'
import { defaultSmartScheduling } from '@/api/modules/settings'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCard from '@/components/base/BaseCard.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import { t } from '@/i18n'
import { settingsLimits, validSetting } from '../constants'
import ResetWindowWeightsFields from './ResetWindowWeightsFields.vue'

type RotationOption = (typeof rotationOptions)[number]
type RotationStrategy = RotationOption['value']

defineProps<{
  options: readonly RotationOption[]
  disabled?: boolean
  quotaResetDefaults: QuotaResetConfig
}>()

const model = defineModel<RotationStrategy | ''>({ required: true })
const smart = defineModel<SmartSchedulingConfig>('smartScheduling', { required: true })
const quota = defineModel<QuotaResetConfig>('quotaResetWindowWeights', { required: true })
const multipleWindows = computed(() => {
  const { fiveHour, weekly, monthly } = quota.value
  return [fiveHour, weekly, monthly].filter(value => value > 0).length > 1
})
const toleranceRule = computed<FormRule>(() => ({
  validator: (_rule, value: number) => validSetting(value, settingsLimits.quotaResetToleranceMinutes),
  message: t('settings.resetPriority.invalidTolerance'),
}))
const weightRule = computed<FormRule>(() => ({ validator: (_rule, value: number) => Number.isFinite(value) && value >= 0 && value <= 10 && Math.round(value * 10) / 10 === value, message: t('settings.scheduling.enterValueFromToUpToOne') }))
const weights = [
  { key: 'loadWeight', label: '负载权重', help: 'loadHelp' },
  { key: 'quotaWeight', label: '剩余额度权重', help: 'quotaHelp' },
  { key: 'healthWeight', label: '健康权重', help: 'healthHelp' },
  { key: 'latencyWeight', label: '首输出延迟权重', help: 'latencyHelp' },
  { key: 'resetWeight', label: '额度重置权重', help: 'resetHelp' },
  { key: 'queueWeight', label: '排队压力权重', help: 'queueHelp' },
] as const
function setWeight(key: typeof weights[number]['key'], value: string) {
  smart.value = { ...smart.value, [key]: value.trim() === '' ? Number.NaN : Number(value) }
}
</script>

<template>
  <BaseCard
    :title="t('settings.rotation.title')"
    description="决定每次请求如何调度账号池"
  >
    <div class="grid max-w-6xl gap-3 lg:grid-cols-4">
      <button
        v-for="option in options"
        :key="option.value"
        type="button"
        class="min-h-25 cursor-pointer rounded-cp border-0 px-4 py-3.5 text-left shadow-cp-input outline-none transition-[background-color,box-shadow,color] duration-160 focus-visible:ring-2 focus-visible:ring-cp-control-outline"
        :class="
          model === option.value
            ? 'bg-cp-option-card-selected text-cp-primary-on-container shadow-cp-tertiary'
            : 'bg-cp-option-card text-cp-text hover:bg-cp-option-card-hover hover:shadow-cp-input-hover'
        "
        :aria-pressed="model === option.value"
        :disabled="disabled"
        @click="model = option.value"
      >
        <span class="flex items-center gap-2">
          <span
            class="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-cp-bg-container shadow-[inset_0_0_0_1px_var(--cp-color-border)]"
          >
            <span
              class="size-2 rounded-full transition-opacity duration-150"
              :class="model === option.value ? 'bg-cp-primary opacity-100' : 'opacity-0'"
            />
          </span>
          <span class="text-cp-lg leading-[1.15] font-heavy">{{ option.label }}</span>
        </span>
        <span class="mt-2 block text-cp leading-normal font-emphasis text-cp-text-secondary">
          {{ option.description }}
        </span>
      </button>
    </div>
    <section v-if="model === 'smart' || model === 'sticky'" aria-label="智能调度参数" class="mt-5 border-t border-cp-border pt-4">
      <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
        <h3 class="m-0 text-sm font-medium">
          智能调度参数
        </h3>
        <BaseButton :disabled="disabled" :title="t('appearance.settings.restoreDefault')" @click="smart = defaultSmartScheduling()">
          <template #icon>
            <RotateCcw class="size-4" />
          </template>
          {{ t('appearance.settings.restoreDefault') }}
        </BaseButton>
      </div>
      <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
        <BaseFormItem v-for="weight in weights" :key="weight.key" :label="weight.label" :prop="`requestTuning.smartScheduling.${weight.key}`" :rules="weightRule">
          <template #label-extra>
            <HelpPopover icon="question" :label="t('settings.scheduling.about', { label: weight.label })" :content="t(`settings.scheduling.weights.${weight.help}`)" />
          </template>
          <BaseInput
            :model-value="Number.isFinite(smart[weight.key]) ? String(smart[weight.key]) : ''"
            :aria-label="weight.label"
            type="number"
            min="0"
            max="10"
            step="0.1"
            :disabled="disabled"
            @update:model-value="setWeight(weight.key, $event)"
          />
        </BaseFormItem>
      </div>
      <ResetWindowWeightsFields v-model="smart.resetWindowWeights" prop-prefix="requestTuning.smartScheduling.resetWindowWeights" class="mt-4" :disabled="disabled" :help="t('settings.scheduling.windowHelp')" />
      <BaseSwitch v-model="smart.preferHigherWeight" class="mt-4" :disabled="disabled" label="主动回切高权重账号" show-label />
    </section>
    <section v-if="model === 'quota_reset_priority'" aria-label="额度调度参数" class="mt-5 border-t border-cp-border pt-4">
      <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
        <h3 class="m-0 text-sm font-medium">
          {{ t('settings.rotation.quotaResetPrioritySettings') }}
        </h3>
        <BaseButton :disabled="disabled" @click="quota = { ...quotaResetDefaults }">
          <template #icon>
            <RotateCcw class="size-4" />
          </template>
          {{ t('appearance.settings.restoreDefault') }}
        </BaseButton>
      </div>
      <ResetWindowWeightsFields :model-value="quota" prop-prefix="quotaResetWindowWeights" :disabled="disabled" :help="t('settings.resetPriority.windowHelp')" @update:model-value="quota = { ...quota, ...$event }" />
      <BaseFormItem class="mt-4" prop="quotaResetWindowWeights.toleranceMinutes" :rules="toleranceRule" :label="t('settings.resetPriority.tolerance')">
        <template #label-extra>
          <HelpPopover icon="question" :label="t('settings.resetPriority.tolerance')" :content="t('settings.resetPriority.toleranceHelp')" />
        </template>
        <BaseInput
          class="max-w-72"
          :model-value="Number.isFinite(quota.toleranceMinutes) ? String(quota.toleranceMinutes) : ''"
          :aria-label="t('settings.resetPriority.tolerance')"
          type="number"
          v-bind="settingsLimits.quotaResetToleranceMinutes"
          step="1"
          :disabled="disabled"
          @update:model-value="quota = { ...quota, toleranceMinutes: $event.trim() === '' ? Number.NaN : Number($event) }"
        >
          <template #suffix>
            {{ t('accounts.schedule.minutes') }}
          </template>
        </BaseInput>
        <p v-if="multipleWindows" class="mt-1 text-cp-sm text-cp-text-secondary">
          {{ t('settings.resetPriority.multipleWindows') }}
        </p>
      </BaseFormItem>
    </section>
  </BaseCard>
</template>
