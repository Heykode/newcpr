<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseTextarea from '@/components/base/BaseTextarea.vue'
import { useCopyText } from '@/composables/useCopyText'
import { useGoogleProfileMaterial } from '../composables/useGoogleProfileMaterial'

const props = withDefaults(defineProps<{ profileId: string, active: boolean, editable?: boolean }>(), { editable: false })
const emit = defineEmits<{ changed: [], busy: [value: boolean] }>()
const showSecrets = ref(false)
const copyText = useCopyText()
const { material, loading, saving, failure, codeFailure, code, remaining, load, save, refreshCode, currentCode } = useGoogleProfileMaterial(() => props.profileId, () => props.active, () => emit('changed'))
watch(saving, value => emit('busy', value))
onBeforeUnmount(() => emit('busy', false))
watch([() => props.profileId, () => props.active], () => {
  showSecrets.value = false
})

async function copyCode() {
  const value = await currentCode()
  if (value)
    await copyText(value)
}
</script>

<template>
  <div class="grid gap-3">
    <p v-if="loading" role="status" class="text-cp-text-secondary">
      正在读取资料
    </p>
    <p v-if="failure" role="alert" class="text-cp-error">
      {{ failure }}
    </p>
    <BaseButton v-if="failure && !material" size="sm" @click="load">
      重新读取
    </BaseButton>
    <BaseButton v-if="failure && material && editable" size="sm" :disabled="saving || loading" @click="load">
      放弃修改并重新读取
    </BaseButton>
    <template v-if="material">
      <div class="flex flex-wrap items-center gap-2">
        <span class="break-all text-cp-sm">{{ material.email }}</span>
        <BaseButton size="sm" @click="copyText(material.email)">
          复制邮箱
        </BaseButton>
        <BaseButton size="sm" @click="copyText(material.password)">
          复制密码
        </BaseButton>
        <BaseButton size="sm" @click="copyText(`${material.email}----${material.password}----${material.mfaSecret}`)">
          复制整条资料
        </BaseButton>
      </div>
      <div class="flex flex-wrap items-center gap-3 rounded-cp bg-cp-fill-quaternary p-3">
        <span class="text-cp-sm">已保存资料的 2FA 验证码</span>
        <code class="font-mono text-xl tracking-widest">{{ code || '------' }}</code>
        <span v-if="code" class="text-cp-xs text-cp-text-secondary">{{ remaining }} 秒</span>
        <BaseButton size="sm" :disabled="!code" @click="copyCode">
          复制验证码
        </BaseButton>
        <BaseButton v-if="codeFailure" size="sm" @click="refreshCode">
          重新获取
        </BaseButton>
      </div>
      <p v-if="codeFailure" role="alert" class="text-cp-error">
        {{ codeFailure }}
      </p>
      <template v-if="editable">
        <BaseFormItem label="密码">
          <BaseInput v-model="material.password" aria-label="密码" :type="showSecrets ? 'text' : 'password'" autocomplete="new-password" :disabled="saving" />
        </BaseFormItem>
        <BaseFormItem label="2FA 密钥">
          <BaseInput v-model="material.mfaSecret" aria-label="2FA 密钥" :type="showSecrets ? 'text' : 'password'" autocomplete="off" :disabled="saving" />
        </BaseFormItem>
        <BaseFormItem label="备注">
          <BaseTextarea v-model="material.notes" aria-label="备注" :rows="2" :disabled="saving" maxlength="4000" />
        </BaseFormItem>
        <div class="flex flex-wrap gap-2">
          <BaseButton size="sm" @click="showSecrets = !showSecrets">
            {{ showSecrets ? '隐藏资料' : '显示资料' }}
          </BaseButton>
          <BaseButton size="sm" variant="primary" :loading="saving" @click="save">
            保存资料
          </BaseButton>
        </div>
        <p class="text-cp-xs text-cp-text-secondary">
          仅更新保存的登录资料，不修改 Google 密码或号池凭据
        </p>
      </template>
    </template>
  </div>
</template>
