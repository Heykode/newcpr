<script setup lang="ts">
import type { AccountGroupFormValue } from '../composables/useAccountGroups'
import type { AccountGroup } from '@/api'
import type { FormRules } from '@/components/base/BaseForm/types'
import type { BuiltinProvider } from '@/providers/catalog'
import { computed, shallowRef, useTemplateRef, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseColorPicker from '@/components/base/BaseColorPicker/index.vue'

import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseForm from '@/components/base/BaseForm/index.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import BaseTextarea from '@/components/base/BaseTextarea.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import ProviderSettingsSection from '@/components/ProviderSettingsSection.vue'
import { t } from '@/i18n'
import AccountModelAccessField from '@/views/accounts/components/AccountModelAccessField.vue'
import { commonImageModels } from '@/views/accounts/utils/modelAccess'
import { ACCOUNT_GROUP_COLOR_PRESETS } from '../constants'

const props = defineProps<{
  group: AccountGroup | null
  saving: boolean
}>()
const emit = defineEmits<{
  save: []
}>()
const open = defineModel<boolean>({ required: true })
const form = defineModel<AccountGroupFormValue>('form', { required: true })
const provider = shallowRef<BuiltinProvider>('openai')
const formRef = useTemplateRef<InstanceType<typeof BaseForm>>('formElement')
const rules: FormRules = {
  name: { required: true, whitespace: true, trigger: ['blur', 'change'], message: '请输入分组名称' },
  color: { pattern: /^#[\da-f]{6}(?:[\da-f]{2})?$/i, required: true, trigger: 'change', message: '请选择有效的分组颜色' },
}
watch(open, (visible) => {
  formRef.value?.clearValidate()
  if (visible)
    provider.value = 'openai'
})
async function requestSave() {
  if (!props.saving && await formRef.value?.validate().catch(() => false))
    emit('save')
}
const title = computed(() => props.group ? t('groups.actions.editGroup') : t('groups.filters.createGroup'))
const permissions = computed(() => [
  { key: 'allowImageGeneration', label: t('groups.editor.imageGeneration'), help: t('groups.editor.imageGenerationHelp') },
  { key: 'allowSubagents', label: t('groups.editor.subagents'), help: t('groups.editor.subagentsHelp') },
  { key: 'allowSound', label: t('groups.editor.sound'), help: t('groups.editor.soundHelp') },
  { key: 'allowVideoUnderstanding', label: t('groups.editor.videoUnderstanding'), help: t('groups.editor.videoUnderstandingHelp') },
  { key: 'allowLive', label: t('groups.editor.live'), help: t('groups.editor.liveHelp') },
  { key: 'allowTranscription', label: t('groups.editor.transcription'), help: t('groups.editor.transcriptionHelp') },
] as const)
</script>

<template>
  <BaseModal
    v-model="open"
    :title="title"
    size="lg"
    :dismissible="!saving"
  >
    <BaseForm ref="formElement" :model="form" :rules="rules" scroll-to-error focus-on-error novalidate class="grid gap-5" @submit="requestSave">
      <BaseFormItem prop="name" :label="t('groups.editor.groupName')" required>
        <BaseInput
          v-model="form.name"
          :aria-label="t('groups.editor.groupName')"
          :placeholder="t('groups.editor.forExampleProductionAccount')"
          :disabled="saving"
        />
      </BaseFormItem>
      <BaseFormItem prop="color" :label="t('groups.editor.groupColor')" required>
        <BaseColorPicker
          v-model="form.color"
          :label="t('groups.editor.selectGroupColor')"
          :presets="ACCOUNT_GROUP_COLOR_PRESETS"
          allow-alpha
          :disabled="saving"
        />
      </BaseFormItem>
      <BaseFormItem :label="t('groups.editor.descriptionOptional')">
        <BaseTextarea
          v-model="form.description"
          :aria-label="t('groups.editor.groupDescription')"
          :rows="2"
          :placeholder="t('groups.editor.describePurposeOfThisGroup')"
          :disabled="saving"
        />
      </BaseFormItem>
      <AccountModelAccessField v-model="form.modelAccess" group-catalog :image-model-presets="commonImageModels" :disabled="saving" />
      <ProviderSettingsSection v-model="provider" :disabled="saving">
        <div v-if="provider === 'openai'" class="grid gap-4">
          <BaseFormItem :label="t('usage.billing.fastMode')">
            <template #label-extra>
              <HelpPopover icon="question" :label="t('common.form.fieldHelp', { label: t('usage.billing.fastMode') })" :content="t('groups.editor.fastModeHelp')" />
            </template>
            <BaseSelect
              v-model="form.fastMode"
              class="w-full"
              :aria-label="t('usage.billing.fastMode')"
              :options="[
                { value: 'default', label: '默认（跟随客户端）' },
                { value: 'enabled', label: '开启' },
                { value: 'ultrafast', label: 'Ultrafast' },
                { value: 'disabled', label: '关闭' },
              ]"
              :disabled="saving"
            />
          </BaseFormItem>
          <BaseFormItem :label="t('groups.editor.allowedFeatures')">
            <template #label-extra>
              <HelpPopover wide icon="question" :label="t('common.form.fieldHelp', { label: t('groups.editor.allowedFeatures') })">
                <p class="mb-2">
                  {{ t('groups.editor.allowedFeaturesHelp') }}
                </p>
                <dl class="m-0 grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)] gap-x-3 gap-y-2">
                  <template v-for="item in permissions" :key="item.key">
                    <dt class="font-medium text-cp-text">
                      {{ item.label }}
                    </dt>
                    <dd class="m-0">
                      {{ item.help }}
                    </dd>
                  </template>
                </dl>
              </HelpPopover>
            </template>
            <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <BaseSwitch v-for="item in permissions" :key="item.key" v-model="form[item.key]" :label="item.label" show-label :disabled="saving" />
            </div>
          </BaseFormItem>
        </div>
        <p v-else class="m-0 text-cp-sm text-cp-text-tertiary">
          {{ t('groups.editor.noProviderSettings') }}
        </p>
      </ProviderSettingsSection>
    </BaseForm>

    <template #footer>
      <BaseButton variant="secondary" :disabled="saving" @click="open = false">
        {{ t('common.actions.cancel') }}
      </BaseButton>
      <BaseButton
        variant="primary"
        :loading="saving"
        @click="requestSave"
      >
        {{ t('groups.editor.saveGroup') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
