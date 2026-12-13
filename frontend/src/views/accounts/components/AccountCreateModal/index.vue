<script setup lang="ts">
import type { AccountRow } from '../../constants'
import type { AccountCreateForm, AccountImportMode } from './model'
import type { AccountGroup } from '@/api'
import { GoogleAntigravity, Openai, Xai } from '@boxicons/vue'
import { Copy, LayoutGrid, Settings2 } from '@lucide/vue'
import { computed, shallowRef, useId, useTemplateRef, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { toast } from '@/components/base/BaseToast'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import { useCopyText } from '@/composables/useCopyText'
import { t } from '@/i18n'
import { normalizeAccountName } from '@/utils/account-name'
import { errorMessage } from '@/utils/async'
import { enrollmentPreview, enrollmentSettings, previewPlanCommand } from '@/views/relogin/enrollment-plan'
import { accountModelAccessError } from '../../utils/modelAccess'
import { parseAccountSchedulingForm } from '../../utils/schedulingForm'
import AccountIdentityCell from '../AccountIdentityCell.vue'
import AccountPlanBadge from '../AccountPlanBadge.vue'
import GoogleProfileCredentials from '../GoogleProfileCredentials.vue'
import AccountImportFields from './AccountImportFields.vue'
import AccountOAuthFields from './AccountOAuthFields.vue'
import AccountSetupFields from './AccountSetupFields.vue'
import { accountCreateEgress, accountImportSettings, accountProxyError } from './model'
import { resolveAccountCreatePresentation } from './presenter'

const props = withDefaults(defineProps<{
  groups: AccountGroup[]
  groupsLoading: boolean
  saving?: boolean
  oauthLoading?: boolean
  reauthorizing?: boolean
  account?: AccountRow | null
}>(), { saving: false, oauthLoading: false, reauthorizing: false, account: null })

const emit = defineEmits<{ create: [], generateOauth: [] }>()
const open = defineModel<boolean>({ default: false })
const agentNameId = useId()
const form = defineModel<AccountCreateForm>('form', { required: true })
const copyWithToast = useCopyText()
const accountCopyValue = computed(() =>
  props.account?.email?.trim()
  || props.account?.accountId?.trim()
  || props.account?.id
  || '',
)
const importingExample = shallowRef(false)
const showGoogleMaterial = shallowRef(false)
watch([() => open.value, () => form.value.googleProfile?.id], ([visible]) => {
  if (visible)
    showGoogleMaterial.value = false
})
const busy = computed(() => props.saving || props.oauthLoading || importingExample.value)
const proxyError = computed(() => accountProxyError(form.value))
const scheduling = computed(() => parseAccountSchedulingForm(form.value.concurrencyLimit, form.value.weight))
const modelError = computed(() => accountModelAccessError(form.value.modelAccess))
const nameError = computed(() => {
  try {
    normalizeAccountName(form.value.customName)
    return ''
  }
  catch (error) {
    return error instanceof Error ? error.message : '账号名称无效'
  }
})
const view = computed(() => resolveAccountCreatePresentation({
  form: form.value,
  account: props.account,
  saving: props.saving,
  oauthLoading: props.oauthLoading,
  reauthorizing: props.reauthorizing,
}))
const mode = computed({
  get: () => form.value.mode,
  set: (value: string) => {
    if (!props.reauthorizing && view.value.modeOptions.some(option => option.value === value))
      form.value.mode = value as AccountImportMode
  },
})
const invalidAgentName = computed(() => mode.value === 'siwc' && !props.reauthorizing
  && (!form.value.agentName.trim() || new TextEncoder().encode(form.value.agentName).length > 512
    || /\p{Cc}/u.test(form.value.agentName)))
const importText = computed({
  get: () => form.value.mode === 'oauth' || form.value.mode === 'siwc' ? '' : form.value.importTexts[form.value.mode],
  set: (value: string) => {
    if (form.value.mode !== 'oauth' && form.value.mode !== 'siwc')
      form.value.importTexts[form.value.mode] = value
  },
})

const setupFields = useTemplateRef<InstanceType<typeof AccountSetupFields>>('setupFields')
async function continueToImport() {
  if (!await setupFields.value?.validate())
    return
  if (form.value.provider && scheduling.value.valid && !modelError.value && !nameError.value && !props.groupsLoading && !proxyError.value && !busy.value)
    form.value.step = 'import'
}
async function importExample() {
  if (!enrollmentPreview || busy.value)
    return
  importingExample.value = true
  try {
    if (!await setupFields.value?.validate())
      return
    accountImportSettings(form.value)
    await previewPlanCommand({ mode: 'import-sample', settings: enrollmentSettings(form.value), exit: accountCreateEgress(form.value, true) })
    open.value = false
    toast.success('示例账号已提交，可在失效重登查看')
  }
  catch (cause) { toast.error(errorMessage(cause)) }
  finally { importingExample.value = false }
}
</script>

<template>
  <BaseModal
    v-model="open"
    :title="view.modal.title"
    :description="view.modal.description"
    :tone="view.modal.tone"
    :size="view.modal.size"
    :dismissible="!busy"
  >
    <template #icon>
      <Settings2 v-if="view.configuring" class="text-cp-text" :size="20" aria-hidden="true" />
      <LayoutGrid v-else-if="view.isBatch" class="text-cp-text" :size="20" aria-hidden="true" />
      <Xai v-else-if="view.isXai" class="text-cp-text" :width="20" :height="20" aria-hidden="true" />
      <GoogleAntigravity v-else-if="view.isAntigravity" class="text-cp-text" :width="20" :height="20" aria-hidden="true" />
      <Openai v-else class="text-cp-text" :width="20" :height="20" aria-hidden="true" />
    </template>

    <div class="grid gap-4">
      <div
        v-if="reauthorizing && account"
        class="flex flex-wrap items-center justify-between gap-4 rounded-cp bg-cp-fill-quaternary px-4 py-3.5"
      >
        <AccountIdentityCell
          class="min-w-0 flex-1"
          :account="account"
          size="lg"
        />
        <div class="flex shrink-0 items-center gap-3">
          <AccountPlanBadge
            :authentication-kind="account.authenticationKind"
            :plan-type="account.planType"
            :plan-type-display="account.planTypeDisplay"
            size="sm"
          />
          <ProviderIconGroup
            :platform-icon="account.platformIcon" :provider="account.provider"
            :authentication-kind="account.authenticationKind"
          />
          <BaseIconButton
            variant="secondary"
            size="sm"
            :label="t('accounts.onboarding.copyAccount')"
            :disabled="busy || !accountCopyValue"
            @click="copyWithToast(accountCopyValue, { successText: '账号已复制' })"
          >
            <Copy class="size-3.5" />
          </BaseIconButton>
        </div>
      </div>

      <AccountSetupFields
        v-if="view.configuring"
        ref="setupFields"
        v-model="form"
        :disabled="busy"
        :groups="groups"
        :groups-loading="groupsLoading"
        :proxy-error="form.proxyId.trim() ? proxyError : undefined"
      />
      <p v-if="view.configuring && !scheduling.valid" class="m-0 text-xs text-cp-error" role="alert">
        {{ scheduling.message }}
      </p>
      <p v-if="view.configuring && nameError" class="m-0 text-xs text-cp-error" role="alert">
        {{ nameError }}
      </p>
      <template v-if="!view.configuring">
        <div v-if="view.isAntigravity && form.mode === 'oauth' && form.googleProfile" class="grid gap-3 rounded-cp border border-cp-border-secondary p-3">
          <p class="break-all text-cp-sm">
            待授权资料：{{ form.googleProfile.email }}
          </p>
          <p class="text-cp-xs text-cp-text-secondary">
            请在 Google 页面选择此邮箱，入池身份以实际授权结果为准
          </p>
          <BaseButton size="sm" @click="showGoogleMaterial = !showGoogleMaterial">
            {{ showGoogleMaterial ? '收起登录资料' : '查看登录资料和验证码' }}
          </BaseButton>
          <GoogleProfileCredentials v-if="showGoogleMaterial" :key="form.googleProfile.id" :profile-id="form.googleProfile.id" :active="open" />
        </div>
        <BaseSegmented
          v-if="!reauthorizing && !view.isBatch"
          v-model="mode"
          :label="t('accounts.onboarding.howToAddAccount')"
          :options="view.modeOptions"
          :disabled="busy"
          class="w-full [&_button]:px-0 sm:[&_button]:px-3"
        />
        <div v-if="mode === 'siwc' && !reauthorizing" class="grid gap-2 text-cp-sm">
          <span :id="agentNameId">{{ t('accounts.onboarding.siwcAgentName') }}</span>
          <BaseInput v-model="form.agentName" :aria-labelledby="agentNameId" :disabled="busy" :placeholder="t('accounts.onboarding.siwcAgentNamePlaceholder')" :maxlength="512" />
        </div>
        <AccountOAuthFields
          v-if="mode === 'oauth' || mode === 'siwc'"
          v-model="form.oauthCallback"
          :auth-url="view.oauth.authUrl"
          :panel-title="mode === 'siwc' ? 'Sign in with ChatGPT' : `${view.providerLabel} OAuth ${reauthorizing ? '重新授权' : '授权'}`"
          :panel-description="mode === 'siwc' ? t('accounts.onboarding.siwcDescription') : view.isXai ? '生成并打开授权链接、完成浏览器授权、粘贴回调地址或授权码' : '生成并打开授权链接、完成浏览器授权、粘贴完整回调地址（包括 code 和 state）'"
          :loading="oauthLoading"
          :callback-label="view.oauth.callbackLabel"
          :callback-placeholder="view.oauth.callbackPlaceholder"
          :disabled="busy || invalidAgentName"
          @regenerate="emit('generateOauth')"
        />
        <AccountImportFields
          v-else
          :key="mode"
          v-model="importText"
          :label="view.importInput.label"
          :placeholder="view.importInput.placeholder"
          :uploadable="view.importInput.uploadable"
          :nowrap="mode === 'two_fa'"
          :disabled="busy"
        />
        <BaseCheckbox
          v-if="mode === 'two_fa'"
          v-model="form.replaceExisting2fa"
          label="确认更新已有账号的 2FA 资料"
          show-label
          :disabled="busy"
          class="[&_span]:leading-5"
        />
      </template>
    </div>

    <template #footer>
      <BaseButton v-if="view.configuring || reauthorizing" variant="secondary" :disabled="busy" @click="open = false">
        {{ t('common.actions.cancel') }}
      </BaseButton>
      <BaseButton v-else class="mr-auto" variant="secondary" :disabled="busy" @click="form.step = 'settings'">
        {{ t('common.actions.previous') }}
      </BaseButton>
      <BaseButton v-if="enrollmentPreview && view.configuring && form.provider === 'openai' && !reauthorizing" variant="primary" :disabled="groupsLoading || busy" @click="importExample">
        导入示例账号
      </BaseButton>
      <BaseButton v-else-if="view.configuring" variant="primary" :disabled="!form.provider || groupsLoading || busy" @click="continueToImport">
        继续导入
      </BaseButton>
      <BaseButton v-else variant="primary" :loading="saving || oauthLoading" :disabled="!view.canSubmit" @click="emit('create')">
        {{ view.submitLabel }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
