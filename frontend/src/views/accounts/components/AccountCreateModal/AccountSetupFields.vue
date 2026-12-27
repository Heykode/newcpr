<script setup lang="ts">
import type { AccountCreateForm } from './model'
import type { AccountGroup } from '@/api'
import { LayoutGrid } from '@lucide/vue'
import { useTemplateRef } from 'vue'
import AccountTemplatePicker from '@/components/account-templates/AccountTemplatePicker.vue'
import ProviderSelect from '@/components/ProviderSelect.vue'
import QualityTemplatePicker from '@/components/quality-ops/QualityTemplatePicker.vue'
import { t } from '@/i18n'
import AccountPurchaseFields from '../AccountPurchaseFields.vue'
import AccountSettingsFields from '../AccountSettingsFields.vue'
import { prefillAccountTemplate } from './template'

defineProps<{
  hideProvider?: boolean
  preserveEgress?: boolean
  groups: AccountGroup[]
  groupsLoading: boolean
  disabled: boolean
  proxyError?: string
}>()
const form = defineModel<AccountCreateForm>({ required: true })
const settingsRef = useTemplateRef<InstanceType<typeof AccountSettingsFields>>('settingsFields')
function onOutboundChange() {
  form.value.outboundEdited = true
  if (form.value.proxyMode !== 'legacy')
    form.value.templateEgress = undefined
}
defineExpose({ validate: () => settingsRef.value?.validate() })
</script>

<template>
  <div class="@container/setup grid gap-6">
    <fieldset v-if="!hideProvider" class="m-0 min-w-0 border-0 p-0">
      <legend class="mb-3 p-0 text-cp font-medium text-cp-text-secondary">
        {{ t('accounts.onboarding.accountPlatform') }}
      </legend>
      <ProviderSelect
        v-model="form.provider"
        class="w-full @max-md/setup:[&>button]:px-1 @max-xs/setup:[&_svg]:hidden"
        :aria-label="t('accounts.onboarding.selectAccountPlatform')"
        :leading-option="{ value: 'batch', label: t('accounts.onboarding.batchImport'), icon: LayoutGrid }"
        size="lg"
        :disabled="disabled"
      />
    </fieldset>
    <div class="grid min-w-0 gap-4 md:grid-cols-2">
      <AccountTemplatePicker
        :model-value="form.importTemplate"
        label="导入账号模板"
        manage
        compact
        :summary="false"
        :disabled="disabled"
        @update:model-value="form = prefillAccountTemplate(form, $event)"
      />
      <QualityTemplatePicker v-model="form.qualityTemplate" label="导入监测模板" manage :disabled="disabled" />
    </div>
    <AccountSettingsFields
      ref="settingsFields"
      v-model:platform-icon="form.platformIcon"
      v-model:custom-name="form.customName"
      v-model:enabled="form.enabled"
      v-model:request-proxy-source="form.requestProxySource"
      v-model:concurrency-limit="form.concurrencyLimit"
      v-model:rpm-limit="form.rpmLimit"
      v-model:weight="form.weight"
      v-model:model-access="form.modelAccess"
      v-model:selected-group-ids="form.groupIds"
      v-model:proxy-mode="form.proxyMode"
      v-model:proxy-id="form.proxyId"
      v-model:credential-proxy-id="form.credentialProxyId"
      v-model:egress-mode="form.egressMode"
      show-platform-icon
      :provider="form.provider"
      :credential-egress="form.provider === 'openai' || form.provider === 'batch'"
      :request-proxy-available="form.provider === 'openai' || form.provider === 'batch'"
      name-available
      model-access-available
      preserve-model-access
      :groups="groups"
      :groups-loading="groupsLoading"
      :preserve-proxy="preserveEgress || form.importTemplate !== null || form.proxyMode === 'preserve'"
      :template-egress="preserveEgress || form.importTemplate !== null"
      :template-scheduling="form.importTemplate !== null"
      :disabled="disabled"
      :proxy-error="proxyError"
      @outbound-change="onOutboundChange"
    />
    <AccountPurchaseFields v-model:amount="form.purchaseAmount" v-model:sale-price="form.salePrice" v-model:cycle-start="form.purchaseCycleStart" importing :disabled="disabled" />
  </div>
</template>
