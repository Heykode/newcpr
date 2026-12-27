<script setup lang="ts">
import type { Account, AccountGroup, AccountModelAccess } from '@/api'

import BaseButton from '@/components/base/BaseButton.vue'

import BaseModal from '@/components/base/BaseModal/index.vue'
import { t } from '@/i18n'
import AccountPurchaseFields from './AccountPurchaseFields.vue'
import AccountSettingsFields from './AccountSettingsFields.vue'

defineProps<{
  selectedCount: number
  groups: AccountGroup[]
  groupsLoading: boolean
  saving: boolean
  hasUpdates: boolean
  requestProxyAvailable: boolean
  provider?: string
  catalogAccount?: Pick<Account, 'id' | 'provider'>
}>()

const emit = defineEmits<{
  catalogRefreshed: []
  save: []
}>()

const open = defineModel<boolean>({ required: true })
const customName = defineModel<string>('customName', { required: true })
const purchaseAmount = defineModel<string>('purchaseAmount', { default: '' })
const salePrice = defineModel<string>('salePrice', { default: '' })
const updateSalePrice = defineModel<boolean>('updateSalePrice', { default: false })
const purchaseCycleStart = defineModel<string>('purchaseCycleStart', { default: '' })
const updatePurchaseCost = defineModel<boolean>('updatePurchaseCost', { default: false })
const updateCustomName = defineModel<boolean>('updateCustomName', { required: true })
const enabled = defineModel<boolean>('enabled', { required: true })
const requestProxySource = defineModel<import('@/utils/request-proxy-source').RequestProxySource>('requestProxySource', { default: 'account' })
const concurrencyLimit = defineModel<string>('concurrencyLimit', { required: true })
const rpmLimit = defineModel<string>('rpmLimit', { required: true })
const weight = defineModel<string>('weight', { required: true })
const modelAccess = defineModel<AccountModelAccess | undefined>('modelAccess', { required: true })
const updateModelAccess = defineModel<boolean>('updateModelAccess', { required: true })
const proxyMode = defineModel<string>('proxyMode', { required: true })
const proxyId = defineModel<string>('proxyId', { required: true })
const credentialProxyId = defineModel<string | null>('credentialProxyId')
const selectedGroupIds = defineModel<string[]>('selectedGroupIds', { required: true })
const updateEnabled = defineModel<boolean>('updateEnabled', { required: true })
const updateConcurrencyLimit = defineModel<boolean>('updateConcurrencyLimit', { required: true })
const updateRpmLimit = defineModel<boolean>('updateRpmLimit', { required: true })
const updateWeight = defineModel<boolean>('updateWeight', { required: true })
const updateGroups = defineModel<boolean>('updateGroups', { required: true })
const updateProxy = defineModel<boolean>('updateProxy', { required: true })
const egressMode = defineModel<string>('egressMode', { required: true })
</script>

<template>
  <BaseModal
    v-model="open"
    :title="t('accounts.batchEdit.title')"
    :description="`已选择 ${selectedCount} 个账号`"
    size="md"
    :dismissible="!saving"
  >
    <AccountSettingsFields
      v-model:custom-name="customName"
      v-model:update-custom-name="updateCustomName"
      v-model:enabled="enabled"
      v-model:request-proxy-source="requestProxySource"
      v-model:concurrency-limit="concurrencyLimit"
      v-model:rpm-limit="rpmLimit"
      v-model:weight="weight"
      v-model:model-access="modelAccess"
      v-model:update-model-access="updateModelAccess"
      v-model:selected-group-ids="selectedGroupIds"
      v-model:proxy-mode="proxyMode"
      v-model:proxy-id="proxyId"
      v-model:credential-proxy-id="credentialProxyId"
      v-model:egress-mode="egressMode"
      v-model:update-enabled="updateEnabled"
      v-model:update-concurrency-limit="updateConcurrencyLimit"
      v-model:update-rpm-limit="updateRpmLimit"
      v-model:update-weight="updateWeight"
      v-model:update-groups="updateGroups"
      v-model:update-proxy="updateProxy"
      :credential-egress="requestProxyAvailable"
      template-egress
      :provider="provider"
      name-available
      model-access-available
      :model-account="catalogAccount"
      :groups="groups"
      :groups-loading="groupsLoading"
      :request-proxy-available="requestProxyAvailable"
      :disabled="saving"
      batch
      @catalog-refreshed="emit('catalogRefreshed')"
    />

    <p v-if="updateProxy && proxyMode === 'ipv6' && egressMode.startsWith('fixed_') && selectedCount > 1" class="mt-2 text-cp-xs text-cp-warning-text">
      同一身份的所有工作区都选中时，冲突的固定 IPv6 将统一为最早绑定的地址。地址停用时仍不可用。
    </p>
    <AccountPurchaseFields
      v-model:amount="purchaseAmount"
      v-model:sale-price="salePrice"
      v-model:cycle-start="purchaseCycleStart"
      v-model:apply="updatePurchaseCost"
      v-model:apply-sale-price="updateSalePrice"
      class="mt-5"
      batch
      :disabled="saving"
    />

    <template #footer>
      <BaseButton variant="secondary" :disabled="saving" @click="open = false">
        {{ t('common.actions.cancel') }}
      </BaseButton>
      <BaseButton
        variant="primary"
        :loading="saving"
        :disabled="saving || selectedCount === 0 || !hasUpdates || (updateGroups && groupsLoading)"
        @click="emit('save')"
      >
        保存更改
      </BaseButton>
    </template>
  </BaseModal>
</template>
