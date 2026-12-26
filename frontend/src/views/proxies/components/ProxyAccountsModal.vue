<script setup lang="ts">
import type { OutboundProxyAccount, OutboundProxyRecord } from '@/api'
import { Plus, Search, Unlink } from '@lucide/vue'
import { computed, shallowRef, watch } from 'vue'
import AccountGroupMarks from '@/components/AccountGroupMarks.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import { defineTableColumns } from '@/components/base/BaseTable/columns'
import BaseTable from '@/components/base/BaseTable/index.vue'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import { t } from '@/i18n'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import { stablePresetVisualToneClass } from '@/views/accounts/utils/visualTone'
import { useProxyAccounts } from '../composables/useProxyAccounts'
import ProxyAssignAccountsModal from './ProxyAssignAccountsModal.vue'

const props = defineProps<{
  proxy: OutboundProxyRecord | null
}>()
const emit = defineEmits<{ changed: [] }>()
const open = defineModel<boolean>({ required: true })
const displayProxy = shallowRef<OutboundProxyRecord | null>(null)
const pendingRemove = shallowRef<OutboundProxyAccount | null>(null)
const showRemove = shallowRef(false)
const showAssignment = shallowRef(false)
const { accounts, loading, error, pagination, search, setPage, setPageSize, removing, removeAccount, reload } = useProxyAccounts({
  isOpen: () => open.value,
  proxyId: () => props.proxy?.id,
  onRemoved: () => emit('changed'),
})
const columns = defineTableColumns<OutboundProxyAccount>([
  { key: 'identity', label: '账号', kind: 'identity', size: '3xl' },
  { key: 'provider', label: '平台/类型', kind: 'custom', size: 'md', align: 'center' },
  { key: 'plan', label: '套餐', kind: 'custom', size: 'sm', align: 'center' },
  { key: 'groups', label: '分组', kind: 'custom', size: 'lg', align: 'center' },
  { key: 'actions', label: '操作', kind: 'actions', actionCount: 1 },
])
const rows = computed(() => accounts.value.map(account => ({
  ...account,
  displayName: account.email && account.name === account.email
    ? account.email.split('@')[0]
    : account.name,
  initial: Array.from(account.name.trim())[0]?.toUpperCase() || '—',
  avatarTone: stablePresetVisualToneClass(account.id),
})))
const description = computed(() => displayProxy.value
  ? displayProxy.value.name
  : undefined)
const emptyText = computed(() => error.value
  || (search.value.trim() ? '没有找到匹配的账号，请尝试其他名称或邮箱' : '暂无关联账号'))
const tableHeight = computed(() => {
  // 空列表与少量账号保留最小高度，多行限制高度并在表格内滚动。
  const count = accounts.value.length || (loading.value
    ? Math.min(pagination.value.total || displayProxy.value?.accountCount || 0, pagination.value.pageSize)
    : 0)
  return `min(55dvh, max(20rem, min(30rem, ${44 + count * 64}px)))`
})

async function confirmRemove() {
  const account = pendingRemove.value
  if (account && await removeAccount(account.id))
    showRemove.value = false
}

function onAssigned() {
  emit('changed')
  void reload()
}

watch([open, () => props.proxy?.id], ([isOpen]) => {
  if (!isOpen)
    return
  displayProxy.value = props.proxy
  showAssignment.value = false
  showRemove.value = false
  pendingRemove.value = null
}, { immediate: true, flush: 'sync' })

function requestRemove(account: OutboundProxyAccount) {
  if (!open.value || loading.value || removing.value || account.businessBound === false)
    return
  pendingRemove.value = account
  showRemove.value = true
}

function clearRemove() {
  if (!showRemove.value)
    pendingRemove.value = null
}
</script>

<template>
  <BaseModal v-model="open" :title="t('proxies.accounts.linkAccount')" :description="description" size="lg" :dismissible="!removing">
    <div class="flex min-h-0 flex-col">
      <div class="mb-3 flex justify-end">
        <BaseIconButton :label="t('proxies.assignment.title')" :disabled="removing || !proxy?.enabled" @click="showAssignment = true">
          <Plus class="size-4" />
        </BaseIconButton>
      </div>
      <BaseInput v-model="search" class="mb-4 shrink-0 sm:w-80" :disabled="removing" :aria-label="t('proxies.accounts.searchAssociatedAccounts')" :placeholder="t('proxies.accounts.searchAccountNameOrEmail')">
        <template #prefix>
          <Search class="size-4.5 text-cp-text-tertiary" />
        </template>
      </BaseInput>
      <p v-if="proxy && !proxy.enabled" class="mt-0 mb-3 text-cp-xs text-cp-text-secondary">
        {{ t('proxies.assignment.enableFirst') }}
      </p>
      <BaseTable :key="displayProxy?.id" class="min-h-0 shrink-0 [--cp-table-row-height:64px]" :style="{ height: tableHeight }" :columns="columns" :rows="rows" :loading="loading" :empty-text="emptyText">
        <template #identity="{ row }">
          <div class="flex min-w-0 items-center gap-3">
            <span class="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-cp font-extrabold" :class="row.avatarTone" aria-hidden="true">
              {{ row.initial }}
            </span>
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-2 text-cp font-heavy text-cp-text">
                <span class="truncate">{{ row.displayName }}</span>
                <span class="shrink-0 text-cp-xs font-normal text-cp-text-secondary">{{ row.maintenanceBound ? row.businessBound ? '业务 · 维护' : '维护' : '业务' }}</span>
              </div>
              <div v-if="row.email" class="mt-0.5 truncate font-mono text-cp-xs font-emphasis text-cp-text-quaternary">
                {{ row.email }}
              </div>
            </div>
          </div>
        </template>
        <template #provider="{ row }">
          <ProviderIconGroup :platform-icon="row.platformIcon" :provider="row.provider" :authentication-kind="row.authenticationKind" />
        </template>
        <template #plan="{ row }">
          <AccountPlanBadge v-if="row.planType && row.planTypeDisplay" :authentication-kind="row.authenticationKind" :plan-type="row.planType" :plan-type-display="row.planTypeDisplay || ''" />
          <span v-else class="text-cp-xs text-cp-text-quaternary">—</span>
        </template>
        <template #groups="{ row }">
          <div class="flex justify-center">
            <AccountGroupMarks :groups="row.groups || []" />
          </div>
        </template>
        <template #actions="{ row }">
          <BaseIconButton
            v-if="row.businessBound !== false"
            size="sm"
            :label="t('proxies.accounts.removeAction')"
            :disabled="loading || removing"
            @click="requestRemove(row)"
          >
            <Unlink class="size-3.5 text-cp-error" />
          </BaseIconButton>
        </template>
      </BaseTable>
      <BaseTablePagination :pagination="pagination" :loading="loading || removing" @page-change="setPage" @page-size-change="setPageSize" />
    </div>
  </BaseModal>
  <ProxyAssignAccountsModal v-model="showAssignment" :proxy="proxy" @assigned="onAssigned" />
  <BaseConfirmModal v-model="showRemove" :title="t('proxies.accounts.removeAssociatedAccount')" :confirm-text="t('proxies.accounts.remove')" :loading="removing" :confirm-disabled="loading" @confirm="confirmRemove" @after-leave="clearRemove">
    <p class="m-0 break-words">
      解除“{{ pendingRemove?.name }}”及同一登录身份其他工作区对“{{ displayProxy?.name }}”的业务绑定。原经此代理的业务请求改用部署默认出口，独立维护绑定保持不变。
    </p>
  </BaseConfirmModal>
</template>
