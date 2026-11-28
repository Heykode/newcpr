<script setup lang="ts">
import type { FormRules } from '@/components/base/BaseForm/types'
import { LockKeyhole } from '@lucide/vue'
import { computed, reactive, ref, useTemplateRef } from 'vue'
import { useRouter } from 'vue-router'
import { changeAdminPassword } from '@/api'
import BaseButton from '@/components/base/BaseButton.vue'

import BaseCard from '@/components/base/BaseCard.vue'
import FormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseForm from '@/components/base/BaseForm/index.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import { toast } from '@/components/base/BaseToast'
import { t } from '@/i18n'
import { useAuthStore } from '@/stores/modules/auth'

const router = useRouter()
const auth = useAuthStore()
const form = reactive({ currentPassword: '', newPassword: '', confirmation: '' })
const formRef = useTemplateRef<InstanceType<typeof BaseForm>>('passwordForm')
const submitted = ref(false)
const saving = ref(false)
const rules = computed<FormRules>(() => ({
  currentPassword: { required: true, message: t('settings.password.enterCurrentPassword') },
  newPassword: [
    { validator: (_rule, value: string) => Array.from(value.trim()).length >= 12, message: t('settings.password.validation.minLength') },
    { validator: (_rule, value: string) => new TextEncoder().encode(value).length <= 1024, message: t('settings.password.newPasswordCannotExceedBytes') },
    { validator: (_rule, value: string) => value !== form.currentPassword, message: t('settings.password.validation.unchanged') },
  ],
  confirmation: [
    { required: true, message: t('settings.password.enterNewPasswordAgain') },
    { validator: (_rule, value: string) => value === form.newPassword, message: t('settings.password.validation.mismatch') },
  ],
}))
function revalidate(prop: 'newPassword' | 'confirmation') {
  if (submitted.value)
    void formRef.value?.getField(prop)?.validate('change').catch(() => false)
}

async function submit() {
  if (saving.value)
    return
  submitted.value = true
  if (!await formRef.value?.validate().catch(() => false))
    return
  saving.value = true
  try {
    await changeAdminPassword({
      currentPassword: form.currentPassword,
      newPassword: form.newPassword,
    })
    auth.invalidateSession()
    toast.success('密码已修改，请重新登录')
    await router.replace('/login')
  }
  catch {
    // 请求层显示服务端错误；不保存密码到全局状态或本地存储。
  }
  finally {
    form.currentPassword = ''
    form.newPassword = ''
    form.confirmation = ''
    submitted.value = false
    formRef.value?.clearValidate()
    saving.value = false
  }
}
</script>

<template>
  <BaseCard :title="t('settings.password.administratorPassword')">
    <BaseForm ref="passwordForm" :model="form" :rules="rules" :validate-on-rule-change="false" focus-on-error novalidate class="grid max-w-6xl gap-4" @submit="submit">
      <div class="grid gap-4 md:grid-cols-3">
        <FormItem prop="currentPassword" :label="t('settings.password.currentPassword')">
          <BaseInput v-model="form.currentPassword" :validate-event="submitted" type="password" autocomplete="current-password" :disabled="saving" @input="revalidate('newPassword')" />
        </FormItem>
        <FormItem prop="newPassword" :label="t('settings.password.newPassword')">
          <BaseInput v-model="form.newPassword" :validate-event="submitted" type="password" autocomplete="new-password" :disabled="saving" @input="revalidate('confirmation')" />
        </FormItem>
        <FormItem prop="confirmation" :label="t('settings.password.confirmNewPassword')">
          <BaseInput v-model="form.confirmation" :validate-event="submitted" type="password" autocomplete="new-password" :disabled="saving" />
        </FormItem>
      </div>
      <div class="flex flex-wrap items-center justify-between gap-3">
        <p class="m-0 text-cp-sm text-cp-text-secondary">
          修改后所有后台登录会话将失效，API Key 不受影响
        </p>
        <BaseButton type="submit" variant="secondary" :loading="saving">
          <template #icon>
            <LockKeyhole class="size-4" />
          </template>
          {{ t('settings.password.changePassword') }}
        </BaseButton>
      </div>
    </BaseForm>
  </BaseCard>
</template>
