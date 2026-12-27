<script setup lang="ts">
import type { Account, AccountGroup, AccountModelAccess } from '@/api'
import type { FormRules } from '@/components/base/BaseForm/types'
import type { AccountEgressReadState } from '@/utils/account-egress'
import { computed, useTemplateRef } from 'vue'
import AccountGroupCheckboxGrid from '@/components/AccountGroupCheckboxGrid.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseForm from '@/components/base/BaseForm/index.vue'

import BaseInput from '@/components/base/BaseInput.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import PlatformIconField from '@/components/PlatformIconField.vue'
import { t } from '@/i18n'
import { normalizeAccountName } from '@/utils/account-name'
import { accountModelAccessError, commonImageModels } from '../utils/modelAccess'
import AccountModelAccessField from './AccountModelAccessField.vue'
import AccountOutboundField from './AccountOutboundField.vue'
import CredentialEgressField from './CredentialEgressField.vue'

const props = withDefaults(defineProps<{
  groups: AccountGroup[]
  groupsLoading: boolean
  disabled: boolean
  showPlatformIcon?: boolean
  batch?: boolean
  endpoint?: string | null
  currentProxyId?: string | null
  provider?: string
  accountId?: string
  modelAccount?: Pick<Account, 'id' | 'provider'>
  preserveProxy?: boolean
  egressReadState?: AccountEgressReadState
  requestProxyAvailable?: boolean
  proxyError?: string
  nameAvailable?: boolean
  knownModelCatalog?: boolean
  modelAccessAvailable?: boolean
  preserveModelAccess?: boolean
  credentialEgress?: boolean
  templateEgress?: boolean
  templateScheduling?: boolean
}>(), { preserveProxy: true, batch: false, nameAvailable: false, modelAccessAvailable: false, preserveModelAccess: false })

const emit = defineEmits<{ catalogRefreshed: [], outboundChange: [] }>()
const platformIcon = defineModel<string>('platformIcon')
const customName = defineModel<string>('customName', { default: '' })
const updateCustomName = defineModel<boolean>('updateCustomName', { default: false })
const enabled = defineModel<boolean>('enabled', { required: true })
const schedulingOptions = computed(() => [{ value: 'enabled', label: t('accounts.actions.enableScheduling') }, { value: 'disabled', label: t('accounts.actions.disableScheduling') }])
const schedulingMode = computed({
  get: () => enabled.value ? 'enabled' : 'disabled',
  set: (value: string) => { enabled.value = value === 'enabled' },
})
const requestProxySource = defineModel<import('@/utils/request-proxy-source').RequestProxySource>('requestProxySource', { default: 'account' })
const concurrencyLimit = defineModel<string>('concurrencyLimit', { required: true })
const rpmLimit = defineModel<string>('rpmLimit', { required: true })
const weight = defineModel<string>('weight', { required: true })
const modelAccess = defineModel<AccountModelAccess | undefined>('modelAccess')
const updateModelAccess = defineModel<boolean>('updateModelAccess', { default: false })
const proxyMode = defineModel<string>('proxyMode', { required: true })
const proxyId = defineModel<string>('proxyId', { required: true })
const credentialProxyId = defineModel<string | null>('credentialProxyId')
const egressMode = defineModel<string>('egressMode', { default: 'fixed_ipv6_reuse' })
const selectedGroupIds = defineModel<string[]>('selectedGroupIds', { required: true })
const updateEnabled = defineModel<boolean>('updateEnabled', { default: false })
const updateConcurrencyLimit = defineModel<boolean>('updateConcurrencyLimit', { default: false })
const updateRpmLimit = defineModel<boolean>('updateRpmLimit', { default: false })
const updateWeight = defineModel<boolean>('updateWeight', { default: false })
const updateGroups = defineModel<boolean>('updateGroups', { default: false })
const updateProxy = defineModel<boolean>('updateProxy', { default: false })
const formRef = useTemplateRef<InstanceType<typeof BaseForm>>('formElement')
const form = computed(() => ({ customName: customName.value, concurrencyLimit: concurrencyLimit.value, rpmLimit: rpmLimit.value, weight: weight.value, modelAccess: modelAccess.value, proxyId: proxyId.value }))
const rules = computed<FormRules>(() => props.batch
  ? {}
  : ({
      customName: { trigger: ['blur', 'change'], validator: () => {
        try {
          normalizeAccountName(customName.value)
          return true
        }
        catch (cause) { return cause instanceof Error ? cause : new Error('账号名称无效') }
      } },
      concurrencyLimit: { type: 'integer', transform: value => String(value ?? '').trim() ? Number(value) : undefined, min: 1, max: 4_294_967_295, trigger: ['blur', 'change'], message: '并发上限须为 1–4294967295 的整数' },
      rpmLimit: { type: 'integer', transform: value => String(value ?? '').trim() ? Number(value) : undefined, min: 0, max: 4_294_967_295, trigger: ['blur', 'change'], message: t('accounts.scheduling.invalidRpm', { value: 4_294_967_295 }) },
      weight: [
        { required: !props.templateScheduling, transform: value => String(value ?? '').trim() || undefined, message: '请填写权重', trigger: ['blur', 'change'] },
        { type: 'integer', transform: value => String(value ?? '').trim() ? Number(value) : undefined, min: 1, max: 100, message: '权重须为 1–100 的整数', trigger: ['blur', 'change'] },
      ],
      proxyId: { required: proxyMode.value === 'proxy', whitespace: true, message: '请选择指定代理', trigger: 'change' },
      modelAccess: { validator: () => {
        const error = accountModelAccessError(modelAccess.value)
        return error ? new Error(error) : true
      }, trigger: [] },
    }))
defineExpose({ validate: () => formRef.value?.validate().catch(() => false) })
</script>

<template>
  <BaseForm ref="formElement" :model="form" :rules="rules" :validate-on-rule-change="false" scroll-to-error focus-on-error novalidate class="grid gap-4.5 sm:grid-cols-2">
    <PlatformIconField v-if="showPlatformIcon" v-model="platformIcon" :provider="provider" :disabled="disabled" />
    <BaseFormItem v-if="nameAvailable" prop="customName" label="自定义账号名称（选填）">
      <template v-if="batch" #extra>
        <BaseCheckbox v-model="updateCustomName" label="应用账号名称更改" title="应用账号名称更改" :disabled="disabled" />
      </template>
      <BaseInput
        v-model="customName"
        aria-label="自定义账号名称"
        placeholder="默认名称"
        :disabled="disabled || (batch && !updateCustomName)"
      />
    </BaseFormItem>
    <div class="sm:col-span-2" :class="batch ? 'grid gap-2' : 'flex min-h-6 items-center justify-between gap-3'">
      <div class="flex min-w-0 items-center justify-between gap-3">
        <span class="text-cp leading-none font-medium text-cp-text-secondary">{{ t('accounts.scheduling.scheduling') }}</span>
        <BaseCheckbox
          v-if="batch"
          v-model="updateEnabled"
          label="应用启用状态更改"
          title="应用启用状态更改"
          :disabled="disabled"
        />
      </div>
      <BaseSegmented
        v-model="schedulingMode" :options="schedulingOptions"
        :label="t('accounts.scheduling.switchAccountSchedule')"
        :disabled="disabled || (batch && !updateEnabled)"
      />
    </div>

    <div class="grid gap-4 sm:col-span-2 sm:grid-cols-3">
      <BaseFormItem prop="concurrencyLimit" :label="t('accounts.scheduling.concurrencyLimit')">
        <template v-if="batch" #extra>
          <BaseCheckbox
            v-model="updateConcurrencyLimit"
            label="应用并发限制更改"
            title="应用并发限制更改"
            :disabled="disabled"
          />
        </template>
        <BaseInput
          v-model="concurrencyLimit"
          :aria-label="t('accounts.scheduling.accountConcurrencyLimit')"
          type="number"
          min="1"
          max="4294967295"
          :placeholder="templateScheduling ? '留空保留原值，新账号跟随全局' : t('accounts.scheduling.defaultHint')"
          :disabled="disabled || (batch && !updateConcurrencyLimit)"
        />
      </BaseFormItem>
      <BaseFormItem prop="rpmLimit" :label="t('common.fields.requestRate')">
        <template #label-extra>
          <HelpPopover :label="t('common.fields.requestRate')" :content="templateScheduling ? t('accounts.scheduling.templateRpmHelp') : t('accounts.scheduling.rpmHelp')" />
        </template>
        <template v-if="batch" #extra>
          <BaseCheckbox v-model="updateRpmLimit" :label="t('accounts.scheduling.applyRpm')" :title="t('accounts.scheduling.applyRpm')" :disabled="disabled" />
        </template>
        <BaseInput
          v-model="rpmLimit"
          :aria-label="t('common.fields.requestRate')"
          type="number"
          min="0"
          max="4294967295"
          step="1"
          :placeholder="templateScheduling ? t('accounts.scheduling.keepCurrent') : t('accounts.scheduling.defaultHint')"
          :disabled="disabled || (batch && !updateRpmLimit)"
        >
          <template #suffix>
            RPM
          </template>
        </BaseInput>
      </BaseFormItem>
      <BaseFormItem prop="weight" :label="t('accounts.scheduling.weight')">
        <template v-if="batch" #extra>
          <BaseCheckbox
            v-model="updateWeight"
            label="应用调度权重更改"
            title="应用调度权重更改"
            :disabled="disabled"
          />
        </template>
        <BaseInput
          v-model="weight"
          :aria-label="t('accounts.scheduling.accountSchedulingWeight')"
          type="number"
          min="1"
          max="100"
          :placeholder="templateScheduling ? '留空保留原值，新账号默认 1' : '越高越优先，最大 100'"
          :disabled="disabled || (batch && !updateWeight)"
        />
      </BaseFormItem>
    </div>

    <AccountModelAccessField
      v-if="modelAccessAvailable"
      v-model="modelAccess"
      class="sm:col-span-2"
      form-prop="modelAccess"
      :account-id="modelAccount?.id ?? accountId"
      :provider="modelAccount?.provider ?? provider"
      :known-model-catalog="knownModelCatalog"
      :image-model-presets="provider === 'openai' ? commonImageModels : []"
      :disabled="disabled || (batch && !updateModelAccess)"
      :allow-preserve="preserveModelAccess"
      @refreshed="emit('catalogRefreshed')"
    >
      <template v-if="batch" #extra>
        <BaseCheckbox v-model="updateModelAccess" label="应用模型限制更改" title="应用模型限制更改" :disabled="disabled" />
      </template>
    </AccountModelAccessField>

    <BaseFormItem class="sm:col-span-2" :label="t('accounts.scheduling.groupLabel')">
      <template v-if="batch" #extra>
        <BaseCheckbox
          v-model="updateGroups"
          label="应用账号分组更改"
          title="应用账号分组更改"
          :disabled="disabled"
        />
      </template>
      <AccountGroupCheckboxGrid
        v-model="selectedGroupIds"
        :groups="groups"
        :loading="groupsLoading"
        :disabled="disabled || (batch && !updateGroups)"
      />
    </BaseFormItem>
    <AccountOutboundField
      v-model:mode="proxyMode"
      v-model:proxy-id="proxyId"
      v-model:egress-mode="egressMode"
      class="sm:col-span-2"
      form-prop="proxyId"
      :openai="requestProxyAvailable"
      :current-source="requestProxySource"
      :preserve="preserveProxy"
      :egress-read-state="egressReadState"
      :error="proxyError"
      :endpoint="endpoint"
      :current-proxy-id="currentProxyId"
      :account-id="accountId"
      :disabled="disabled || (batch && !updateProxy)"
      @change="emit('outboundChange')"
    >
      <template v-if="batch" #extra>
        <BaseCheckbox
          v-model="updateProxy"
          label="应用出站隧道更改"
          title="应用出站隧道更改"
          :disabled="disabled"
        />
      </template>
    </AccountOutboundField>
    <CredentialEgressField v-if="credentialEgress" v-model="credentialProxyId" class="sm:col-span-2" :disabled="disabled" :template="templateEgress" />
  </BaseForm>
</template>
