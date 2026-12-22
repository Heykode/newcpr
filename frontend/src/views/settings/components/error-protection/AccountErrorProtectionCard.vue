<script setup lang="ts">
import type { ProtectionDraft, SessionProtectionDraft } from './form'
import { Gauge, MessageSquareText } from '@lucide/vue'
import { computed, shallowRef, useId } from 'vue'
import ZCard from '@/components/base/BaseCard.vue'
import ZCheckbox from '@/components/base/BaseCheckbox.vue'
import ZFormItem from '@/components/base/BaseForm/FormItem.vue'
import ZInput from '@/components/base/BaseInput.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import { t } from '@/i18n'
import { trimProtectionText } from './form'
import ProtectionFields from './ProtectionFields.vue'

defineProps<{ disabled: boolean }>()
const account = defineModel<ProtectionDraft>({ required: true })
const session = defineModel<SessionProtectionDraft>('session', { required: true })
const scope = shallowRef('account')
const options = computed(() => [
  { label: t('settings.errorProtection.account'), value: 'account' },
  { label: t('settings.errorProtection.session'), value: 'session' },
])
const probeModelId = useId()
const remainingSeconds = '{remaining_seconds}'
const messagePreview = computed(() => trimProtectionText(session.value.message).replaceAll(remainingSeconds, '120'))

function showField(path: string) {
  if (path.startsWith('sessionErrorProtection.'))
    scope.value = 'session'
  else if (path.startsWith('accountErrorProtection.'))
    scope.value = 'account'
}
defineExpose({ showField })
</script>

<template>
  <ZCard :title="t('settings.errorProtection.title')" :description="scope === 'account' ? t('settings.errorProtection.description') : t('settings.errorProtection.sessionDescription')">
    <BaseSegmented v-model="scope" class="mb-3 w-fit" size="sm" :options="options" :label="t('settings.errorProtection.title')" />
    <ProtectionFields v-show="scope === 'account'" v-model="account" scope="accountErrorProtection" :disabled="disabled">
      <ZFormItem
        prop="accountErrorProtection.probeModel"
        :label="t('settings.errorProtection.recoveryProbeModel')"
        :description="t('settings.errorProtection.probeModelHelp')"
        :for="probeModelId"
      >
        <template #extra>
          <ZCheckbox
            show-label
            :model-value="account.probeEnabled"
            :disabled="disabled || !account.enabled"
            :label="t('settings.errorProtection.requireSuccessfulProbe')"
            @update:model-value="account.probeEnabled = $event"
          />
        </template>
        <ZInput
          :id="probeModelId"
          :model-value="account.probeModel"
          :disabled="disabled || !account.enabled || !account.probeEnabled"
          :aria-label="t('settings.errorProtection.recoveryProbeModel')"
          :placeholder="t('settings.errorProtection.modelPlaceholder')"
          @update:model-value="account.probeModel = $event"
        >
          <template #prefix>
            <Gauge class="size-4" />
          </template>
        </ZInput>
      </ZFormItem>
    </ProtectionFields>
    <ProtectionFields v-show="scope === 'session'" v-model="session" scope="sessionErrorProtection" :disabled="disabled">
      <ZFormItem prop="sessionErrorProtection.message" :label="t('settings.errorProtection.message')">
        <template #label-extra>
          <HelpPopover :label="t('settings.errorProtection.freezeMessageTitle')" wide>
            <div class="grid gap-2">
              <p>{{ t('settings.errorProtection.freezeMessageTiming') }}</p>
              <code class="select-all">{{ remainingSeconds }}</code>
              <p>{{ t('settings.errorProtection.freezeMessageParameter') }}</p>
              <p>{{ t('settings.errorProtection.freezeMessageExample', { seconds: 120 }) }}</p>
              <code class="break-all">{{ messagePreview }}</code>
            </div>
          </HelpPopover>
        </template>
        <ZInput v-model="session.message" :disabled="disabled || !session.enabled" :aria-label="t('settings.errorProtection.message')">
          <template #prefix>
            <MessageSquareText class="size-4" />
          </template>
        </ZInput>
      </ZFormItem>
    </ProtectionFields>
  </ZCard>
</template>
