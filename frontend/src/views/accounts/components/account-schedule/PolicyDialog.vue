<script setup lang="ts">
import type { AccountSchedulePolicy, ScheduleSummary } from '@/api'
import { computed, reactive, shallowRef, useId } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseNumberInput from '@/components/base/BaseNumberInput.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import { t } from '@/i18n'
import ScheduleDialog from './ScheduleDialog.vue'

const props = defineProps<{ policy: AccountSchedulePolicy, summary: ScheduleSummary }>()
const emit = defineEmits<{ close: [], apply: [policy: AccountSchedulePolicy] }>()
const sessionsId = useId()
const earlyFinishId = useId()
const sessionHelp = shallowRef(false)
const quotaHelp = shallowRef(false)
const previewHelp = shallowRef(false)
const draft = reactive({ ...props.policy })
const open = computed({
  get: () => true,
  set: (value) => {
    if (!value)
      emit('close')
  },
})
const sessionOptions = computed(() => [
  {
    value: 'rebind',
    label: t('accounts.schedule.rebind'),
  },
  {
    value: 'keep',
    label: t('accounts.schedule.keep'),
  },
])
const cutoffOptions = computed(() => [
  {
    value: 'off',
    label: t('accounts.schedule.cutoffOff'),
  },
  {
    value: 'on',
    label: t('accounts.schedule.cutoffOn'),
  },
])
const available = computed(() => props.policy.enabled ? props.summary.available : props.summary.poolCount)
const nextRequest = computed(() => {
  if (draft.offShiftSession === 'keep')
    return t('accounts.schedule.keep')
  return available.value
    ? t('accounts.schedule.chooseAgain')
    : t('accounts.schedule.noneEligible')
})
</script>

<template>
  <ScheduleDialog v-model="open" draggable :title="t('accounts.schedule.policy')" :description="t('accounts.schedule.policyDescription')" width="32rem" :close-on-press-escape="!sessionHelp && !quotaHelp && !previewHelp">
    <div class="grid gap-5">
      <div class="grid justify-items-start gap-2">
        <div class="flex items-center gap-1 text-cp-sm font-emphasis">
          <span :id="sessionsId">{{ t('accounts.schedule.oldSessions') }}</span>
          <HelpPopover v-model="sessionHelp" :label="t('accounts.schedule.sessionHelp')">
            <p class="m-0">
              {{ t('accounts.schedule.sessionEffect') }}
            </p>
            <p class="mb-0 mt-1">
              {{ t('accounts.schedule.keepUsage') }}
            </p>
          </HelpPopover>
        </div>
        <BaseSegmented v-model="draft.offShiftSession" size="sm" :aria-labelledby="sessionsId" :options="sessionOptions" />
      </div>
      <div class="grid justify-items-start gap-2">
        <div class="flex items-center gap-1 text-cp-sm font-emphasis">
          <span :id="earlyFinishId">{{ t('accounts.schedule.earlyFinish') }}</span>
          <HelpPopover v-model="quotaHelp" :label="t('accounts.schedule.quotaHelp')" :content="t('accounts.schedule.quotaEffect')" />
        </div>
        <div class="flex items-center gap-3">
          <BaseSegmented
            :model-value="draft.earlyFinish ? 'on' : 'off'" :options="cutoffOptions" size="sm"
            :aria-labelledby="earlyFinishId" @update:model-value="draft.earlyFinish = $event === 'on'"
          />
          <BaseNumberInput
            v-model="draft.limitPercent"
            label="%" :aria-label="t('accounts.schedule.threshold')" :disabled="!draft.earlyFinish"
            unit="%" :min="1" :max="100" :step="1" :precision="0" size="sm" class="w-24"
          />
        </div>
      </div>

      <section class="rounded-cp bg-cp-fill-quaternary px-3.5 py-3" :aria-label="t('accounts.schedule.preview')">
        <div class="flex items-center gap-1 text-cp-xs text-cp-text-secondary">
          {{ t('accounts.schedule.available') }}
          <HelpPopover v-if="policy.enabled" v-model="previewHelp" :label="t('accounts.schedule.preview')">
            <p class="m-0">
              {{ t('accounts.schedule.weights') }}
            </p>
            <p v-if="summary.offDuty" class="mb-0 mt-2 wrap-anywhere">
              {{ t('accounts.schedule.example') }} · {{ summary.offDuty }} {{ t('accounts.schedule.offDuty') }}
            </p>
            <p class="mb-0 mt-1">
              {{ summary.offDuty ? `${t('accounts.schedule.nextRequest')} · ${nextRequest}` : t('accounts.schedule.noneOff') }}
            </p>
          </HelpPopover>
        </div>
        <p class="m-0 mt-1 flex items-baseline gap-1.5 tabular-nums" aria-live="polite">
          <strong class="text-xl font-emphasis leading-tight">{{ available }}</strong>
          <span class="text-cp-xs text-cp-text-secondary">/ {{ summary.poolCount }} {{ t('accounts.schedule.accountsUnit') }}</span>
        </p>
        <p v-if="!policy.enabled" class="mb-0 mt-1 text-cp-xs text-cp-text-secondary">
          {{ t('accounts.schedule.paused') }}
        </p>
      </section>
    </div>
    <template #footer>
      <BaseButton @click="emit('close')">
        {{ t('accounts.schedule.cancel') }}
      </BaseButton>
      <BaseButton variant="primary" @click="emit('apply', { ...draft })">
        {{ t('common.actions.confirm') }}
      </BaseButton>
    </template>
  </ScheduleDialog>
</template>
