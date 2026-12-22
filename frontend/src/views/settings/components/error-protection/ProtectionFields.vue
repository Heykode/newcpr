<script setup lang="ts">
import type { ProtectionDraft, SessionProtectionDraft } from './form'
import type { ProtectionRule } from '@/api/modules/settings/protection'
import { Activity, CircleAlert, Plus, Snowflake, Timer } from '@lucide/vue'
import { computed, shallowRef, useId, useTemplateRef, watch } from 'vue'
import ZButton from '@/components/base/BaseButton.vue'
import ZFormItem from '@/components/base/BaseForm/FormItem.vue'
import ZForm from '@/components/base/BaseForm/index.vue'
import ZIconButton from '@/components/base/BaseIconButton.vue'
import ZInput from '@/components/base/BaseInput.vue'

import ZPopover from '@/components/base/BasePopover.vue'

import ZSwitch from '@/components/base/BaseSwitch.vue'
import { t } from '@/i18n'
import { settingsLimits } from '../../constants'
import { createProtectionCondition, protectionLimits } from './form'
import ProtectionRuleRow from './ProtectionRuleRow.vue'

const props = defineProps<{ disabled: boolean, scope: 'accountErrorProtection' | 'sessionErrorProtection' }>()

const policy = defineModel<ProtectionDraft | SessionProtectionDraft>({ required: true })
const rulesItem = useTemplateRef<InstanceType<typeof ZFormItem>>('rulesItem')
const showErrors = computed(() => Boolean(rulesItem.value?.validateState))
watch(() => policy.value.rules, () => rulesItem.value?.clearValidate())
const expandedId = shallowRef<string | null>(null)
const rulesError = computed(() => showErrors.value && policy.value.enabled && !policy.value.rules.length
  ? t('settings.errorProtection.validation.required')
  : '')
const helpId = useId()

function update(patch: Partial<Pick<ProtectionDraft, 'rules' | 'enabled' | 'threshold' | 'durationSeconds' | 'windowSeconds'>>) {
  if (!props.disabled) {
    policy.value = {
      ...policy.value,
      ...patch,
    }
  }
}

function numericModel(key: 'threshold' | 'windowSeconds' | 'durationSeconds') {
  return computed({
    get: () => policy.value[key] === null
      ? ''
      : String(policy.value[key]),
    set: (value: string) => update({
      [key]: value.trim() && Number.isFinite(Number(value))
        ? Number(value)
        : null,
    }),
  })
}

const threshold = numericModel('threshold')
const windowSeconds = numericModel('windowSeconds')
const durationSeconds = numericModel('durationSeconds')

function addRule() {
  const rule: ProtectionRule = {
    id: Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join(''),
    name: '',
    conditions: [
      createProtectionCondition(),
    ],
  }
  update({
    rules: [...policy.value.rules, rule],
  })
  expandedId.value = rule.id
}

function updateRule(rule: ProtectionRule) {
  update({
    rules: policy.value.rules.map(previous => previous.id === rule.id
      ? rule
      : previous),
  })
}

function removeRule(id: string) {
  update({
    rules: policy.value.rules.filter(rule => rule.id !== id),
  })
  if (expandedId.value === id)
    expandedId.value = null
}
</script>

<template>
  <ZForm class="max-w-6xl sm:grid-cols-2 sm:items-end">
    <ZSwitch
      show-label
      :model-value="policy.enabled"
      :disabled="disabled"
      class="col-span-full justify-self-start"
      :label="scope === 'accountErrorProtection' ? t('settings.errorProtection.enable') : t('settings.errorProtection.enableSession')"
      @update:model-value="update({ enabled: $event })"
    />

    <ZFormItem ref="rulesItem" :prop="`${scope}.rules`" class="col-span-full">
      <section class="grid min-w-0 gap-3" :aria-label="t('settings.errorProtection.rules')">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex min-w-0 items-center gap-1">
            <span class="text-cp-sm font-emphasis text-cp-text-secondary">{{ t('settings.errorProtection.anyRule') }}</span>
            <ZPopover trigger="hover-click" placement="top-start" :hover-delay="240">
              <template #trigger="{ open }">
                <ZIconButton
                  variant="link"
                  size="sm"
                  :label="t('settings.errorProtection.matchingHelpTitle')"
                  :aria-expanded="open"
                  :aria-describedby="open ? helpId : undefined"
                >
                  <CircleAlert class="size-3.5" />
                </ZIconButton>
              </template>
              <div :id="helpId" class="grid max-w-80 gap-2 px-3 py-2 text-cp-sm leading-relaxed text-cp-text-secondary">
                <p>
                  {{ t('settings.errorProtection.matchingHelp') }}
                </p>
                <p>
                  {{ t('settings.errorProtection.missingHelp') }}
                </p>
                <p>
                  {{ scope === 'accountErrorProtection' ? t('settings.errorProtection.limitsHelp') : t('settings.errorProtection.sessionLimitsHelp') }}
                </p>
              </div>
            </ZPopover>
          </div>
          <ZButton size="sm" :disabled="disabled || policy.rules.length >= protectionLimits.rules" @click="addRule">
            <template #icon>
              <Plus class="size-3.5" />
            </template>
            {{ t('settings.errorProtection.addRule') }}
          </ZButton>
        </div>
        <p v-if="!policy.rules.length" class="m-0 rounded-cp bg-cp-fill-quaternary px-4 py-4 text-cp-sm text-cp-text-tertiary">
          {{ t('settings.errorProtection.emptyRules') }}
        </p>
        <div v-else class="grid min-w-0 gap-2">
          <template v-for="(rule, index) in policy.rules" :key="rule.id">
            <span v-if="index > 0" class="pl-4 text-cp-xs font-emphasis text-cp-text-tertiary">{{ t('settings.errorProtection.or') }}</span>
            <ProtectionRuleRow
              :rule="rule"
              :expanded="expandedId === rule.id"
              :show-errors="showErrors"
              :disabled="disabled"
              @toggle="expandedId = expandedId === rule.id ? null : rule.id"
              @remove="removeRule(rule.id)"
              @update="updateRule"
            />
          </template>
        </div>
        <p v-if="rulesError" class="m-0 text-cp-sm text-cp-error-text" role="alert">
          {{ rulesError }}
        </p>
      </section>
    </ZFormItem>

    <ZFormItem
      :prop="`${scope}.threshold`"
      :label="t('settings.errorProtection.failureCountThreshold')"
      :description="t('settings.errorProtection.thresholdHelp')"
    >
      <ZInput
        v-model="threshold"
        :disabled="disabled || !policy.enabled"
        :aria-label="t('settings.errorProtection.failureCountThreshold')"
        type="number"
        v-bind="settingsLimits.threshold"
        step="1"
      >
        <template #prefix>
          <Activity class="size-4" />
        </template>
        <template #suffix>
          <span class="text-cp-sm">{{ t('settings.errorProtection.times') }}</span>
        </template>
      </ZInput>
    </ZFormItem>

    <ZFormItem
      :prop="`${scope}.windowSeconds`"
      :label="t('settings.errorProtection.countValidity')"
      :description="t('settings.errorProtection.windowHelp')"
    >
      <ZInput
        v-model="windowSeconds"
        :disabled="disabled || !policy.enabled"
        :aria-label="t('settings.errorProtection.countValiditySeconds')"
        type="number"
        v-bind="settingsLimits.windowSeconds"
        step="1"
      >
        <template #prefix>
          <Timer class="size-4" />
        </template>
        <template #suffix>
          <span class="text-cp-sm">{{ t('settings.units.seconds') }}</span>
        </template>
      </ZInput>
    </ZFormItem>

    <ZFormItem
      :prop="`${scope}.durationSeconds`"
      :label="t('settings.errorProtection.cooldownTime')"
      :description="scope === 'accountErrorProtection' ? t('settings.errorProtection.cooldownHelp') : t('settings.errorProtection.sessionCooldownHelp')"
    >
      <ZInput
        v-model="durationSeconds"
        :disabled="disabled || !policy.enabled"
        :aria-label="t('settings.errorProtection.cooldownTimeInSeconds')"
        type="number"
        v-bind="settingsLimits.durationSeconds"
        step="1"
      >
        <template #prefix>
          <Snowflake class="size-4" />
        </template>
        <template #suffix>
          <span class="text-cp-sm">{{ t('settings.units.seconds') }}</span>
        </template>
      </ZInput>
    </ZFormItem>
    <slot />
  </ZForm>
</template>
