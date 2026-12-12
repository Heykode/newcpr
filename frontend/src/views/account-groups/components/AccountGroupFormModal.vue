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
const title = computed(() => props.group ? '编辑分组' : '创建分组')
const description = computed(() => props.group
  ? '修改分组名称和用途说明。'
  : '创建后，可在账号管理中将账号加入这个分组。')
</script>

<template>
  <BaseModal
    v-model="open"
    :title="title"
    :description="description"
    size="md"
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
          :rows="4"
          :placeholder="t('groups.editor.describePurposeOfThisGroup')"
          :disabled="saving"
        />
      </BaseFormItem>
      <AccountModelAccessField v-model="form.modelAccess" group-catalog :image-model-presets="commonImageModels" :disabled="saving" />
      <BaseSwitch v-model="form.allowImageGeneration" label="允许生图" show-label :disabled="saving" />
      <ProviderSettingsSection v-model="provider" :disabled="saving">
        <div v-if="provider === 'openai'" class="grid gap-4">
          <BaseFormItem :label="t('usage.billing.fastMode')">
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
          <BaseSwitch v-model="form.allowSubagents" label="允许子代理" show-label :disabled="saving" />
        </div>
        <p v-else class="m-0 text-cp-sm text-cp-text-tertiary">
          此平台暂无独立分组设置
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
