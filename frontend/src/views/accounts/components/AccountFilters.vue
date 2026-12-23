<script setup lang="ts">
import type { AccountGroup } from '@/api'
import type { ColumnRuler } from '@/components/base/BaseTable/useTableResize'
import { Download, Pause, Pencil, Play, RotateCcw, Search, Settings2, Trash2, Upload, X } from '@lucide/vue'
import { computed, shallowRef, watch } from 'vue'
import { MAX_ACCOUNT_BATCH_UPDATE } from '@/api'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'

import BaseInput from '@/components/base/BaseInput.vue'
import BaseMenuItem from '@/components/base/BaseMenuItem.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import RulerActions from '@/components/base/BaseTable/RulerActions.vue'
import BatchActionMenu from '@/components/BatchActionMenu.vue'
import ProviderFilterSegmented from '@/components/ProviderFilterSegmented.vue'
import { t } from '@/i18n'
import { formatProviderLabel } from '@/utils/providers'

import { accountStatusFilterOptions } from '../constants'

const props = defineProps<{
  ruler: ColumnRuler
  selectedCount: number
  hideColumns?: boolean
  batchDeleting: boolean
  exportingAccounts: boolean
  templateApplying?: boolean
  schedulingSelected?: boolean
  groups: AccountGroup[]
  groupsLoading: boolean
  planOptions: { label: string, value: string }[]
  columnOptions: { key: string, label: string }[]
  visibleColumnKeys: string[]
}>()

const emit = defineEmits<{
  deleteSelected: []
  exportSelected: []
  create: []
  editSelected: []
  setScheduling: [enabled: boolean]
  clearSelected: []
  toggleColumn: [key: string]
  resetColumns: []
}>()

const columnMenu = shallowRef(false)
const search = defineModel<string>('search', { required: true })
const batchBusy = computed(() => props.templateApplying || props.batchDeleting || props.exportingAccounts || props.schedulingSelected)
const exceedsLimit = computed(() => props.selectedCount > MAX_ACCOUNT_BATCH_UPDATE)
const status = defineModel<string>('status', { required: true })
const provider = defineModel<string>('provider', { required: true })
const group = defineModel<string>('group', { required: true })
const planType = defineModel<string>('planType', { required: true })
const visiblePlanOptions = computed(() => provider.value === 'antigravity'
  ? [{ label: '全部套餐', value: '' }, { label: 'Antigravity', value: 'antigravity:free-tier' }, { label: 'Google AI Pro', value: 'antigravity:g1-pro-tier' }]
  : provider.value && provider.value !== 'openai' ? [{ label: '全部套餐', value: '' }] : props.planOptions)
watch(provider, (value) => {
  if (value && planType.value && !planType.value.startsWith(`${value}:`))
    planType.value = ''
})
const groupOptions = computed(() => [
  { label: '全部分组', value: '' },
  { label: '未分组账号', value: 'ungrouped' },
  ...props.groups.map(group => ({
    label: group.enabled ? group.name : `${group.name}（已禁用）`,
    value: group.id,
  })),
])
const activeFilters = computed(() => [
  { key: 'search', label: '搜索', value: search.value },
  { key: 'status', label: '状态', value: status.value, text: accountStatusFilterOptions.find(item => item.value === status.value)?.label },
  { key: 'group', label: '分组', value: group.value, text: groupOptions.value.find(item => item.value === group.value)?.label },
  { key: 'plan', label: '套餐', value: planType.value, text: visiblePlanOptions.value.find(item => item.value === planType.value)?.label },
  { key: 'provider', label: '平台', value: provider.value, text: formatProviderLabel(provider.value) },
].filter(item => item.value))
function clearFilter(key: string) {
  if (key === 'search')
    search.value = ''
  if (key === 'status')
    status.value = ''
  if (key === 'group')
    group.value = ''
  if (key === 'plan')
    planType.value = ''
  if (key === 'provider')
    provider.value = ''
}
function resetFilters() {
  for (const filter of activeFilters.value) clearFilter(filter.key)
}
</script>

<template>
  <div
    class="@container/account-filters flex w-full flex-col gap-3"
    role="group"
    :aria-label="t('accounts.filters.label')"
  >
    <div class="account-filter-fields">
      <BaseFormItem label="搜索账号" class="account-filter-search">
        <BaseInput v-model="search" :placeholder="t('accounts.filters.searchLabel')" :aria-label="t('accounts.filters.searchLabel')" clearable>
          <template #prefix>
            <Search class="size-4 text-cp-text-tertiary" />
          </template>
        </BaseInput>
      </BaseFormItem>
      <BaseFormItem label="账号状态">
        <BaseSelect v-model="status" :options="accountStatusFilterOptions" :aria-label="t('accounts.filters.statusLabel')" />
      </BaseFormItem>
      <BaseFormItem label="账号分组">
        <BaseSelect v-model="group" :options="groupOptions" :disabled="groupsLoading" :aria-label="t('accounts.filters.groupLabel')" />
      </BaseFormItem>
      <BaseFormItem label="账号套餐" class="account-filter-plan">
        <BaseSelect v-model="planType" :options="visiblePlanOptions" aria-label="按套餐筛选" />
      </BaseFormItem>
      <BaseFormItem label="平台" class="account-filter-provider">
        <ProviderFilterSegmented v-model="provider" class="w-full" />
      </BaseFormItem>
    </div>
    <div v-if="activeFilters.length" class="flex flex-wrap items-center gap-2" aria-label="已选账号筛选">
      <span v-for="filter in activeFilters" :key="filter.key" class="inline-flex max-w-full items-center gap-1 rounded-cp-sm bg-cp-primary-container px-2 text-cp-xs text-cp-primary-on-container">
        <span class="min-w-0 break-all">{{ filter.label }}：{{ filter.text || filter.value }}</span>
        <BaseIconButton :label="`清除${filter.label}筛选`" size="sm" @click="clearFilter(filter.key)"><X :size="12" /></BaseIconButton>
      </span>
      <BaseButton variant="link" size="sm" aria-label="重置账号筛选" @click="resetFilters">
        <RotateCcw :size="13" />重置筛选
      </BaseButton>
    </div>
    <div
      class="flex w-full min-w-0 flex-wrap items-center gap-2 border-t border-cp-border-secondary pt-3"
      role="group"
      aria-label="账号操作"
    >
      <span class="mr-auto" />
      <RulerActions v-if="!hideColumns && ruler.finish" :ruler="ruler" />
      <BasePopover v-else-if="!hideColumns" v-model="columnMenu" placement="bottom-start">
        <template #trigger>
          <BaseButton variant="secondary" size="sm" title="列显示设置">
            <Settings2 class="size-3.5" />列显示
          </BaseButton>
        </template>
        <div class="grid w-52 gap-2 p-3">
          <p class="m-0 text-cp-sm font-semibold text-cp-text-secondary">
            显示列
          </p>
          <BaseScrollbar max-height="min(24rem, calc(100dvh - 8rem))">
            <div class="grid gap-2 px-1 py-1">
              <BaseCheckbox v-for="column in columnOptions" :key="column.key" :model-value="visibleColumnKeys.includes(column.key)" :label="`显示${column.label}`" show-label @update:model-value="emit('toggleColumn', column.key)" />
            </div>
          </BaseScrollbar>
          <RulerActions :ruler="ruler" @start="columnMenu = false" @reset="emit('resetColumns')" />
        </div>
      </BasePopover>
      <slot name="account-templates" />
      <div v-if="selectedCount || templateApplying" class="flex items-center gap-2">
        <slot name="batch-tools" />
        <BatchActionMenu :count="selectedCount" :loading="schedulingSelected">
          <p v-if="exceedsLimit" class="px-3 py-1 text-cp-xs text-cp-warning-text">
            {{ t('accounts.filters.updateLimit', { count: MAX_ACCOUNT_BATCH_UPDATE }) }}
          </p>
          <BaseMenuItem :disabled="batchBusy || exceedsLimit" @click="emit('setScheduling', true)">
            <template #icon>
              <Play class="size-3.5 text-cp-success" />
            </template>
            {{ t('accounts.filters.enableScheduling') }}
          </BaseMenuItem>
          <BaseMenuItem :disabled="batchBusy || exceedsLimit" @click="emit('setScheduling', false)">
            <template #icon>
              <Pause class="size-3.5 text-cp-warning" />
            </template>
            {{ t('accounts.filters.pauseScheduling') }}
          </BaseMenuItem>
          <BaseMenuItem :disabled="batchBusy || exceedsLimit" @click="emit('editSelected')">
            <template #icon>
              <Pencil class="size-3.5" />
            </template>
            {{ t('accounts.filters.editSelected', { count: selectedCount }) }}
          </BaseMenuItem>
          <BaseMenuItem :disabled="batchBusy" :loading="exportingAccounts" @click="emit('exportSelected')">
            <template #icon>
              <Download class="size-3.5" />
            </template>
            {{ t('accounts.filters.exportSelected', { count: selectedCount }) }}
          </BaseMenuItem>
          <BaseMenuItem :disabled="batchBusy" @click="emit('clearSelected')">
            <template #icon>
              <X class="size-3.5" />
            </template>
            {{ t('common.batch.clear') }}
          </BaseMenuItem>
          <BaseMenuItem tone="destructive" :disabled="batchBusy" :loading="batchDeleting" @click="emit('deleteSelected')">
            <template #icon>
              <Trash2 class="size-3.5" />
            </template>
            {{ t('accounts.filters.deleteSelected', { count: selectedCount }) }}
          </BaseMenuItem>
        </BatchActionMenu>
      </div>
      <BaseButton
        variant="primary"
        class="whitespace-nowrap xl:w-auto"
        @click="emit('create')"
      >
        <Upload class="size-4" />
        {{ t('accounts.filters.importAccount') }}
      </BaseButton>
    </div>
  </div>
</template>

<style scoped>
.account-filter-fields {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 12px;
}
.account-filter-fields > * {
  flex: 1 1 140px;
  min-width: 0;
  margin: 0;
}
.account-filter-fields > .account-filter-search {
  flex: 2 1 260px;
}
.account-filter-fields > .account-filter-provider {
  flex: 0 1 168px;
}
.account-filter-fields > .account-filter-plan {
  flex-basis: 230px;
}
@container account-filters (max-width: 600px) {
  .account-filter-fields > .account-filter-search,
  .account-filter-fields > .account-filter-provider {
    flex-basis: 100%;
  }
  .account-filter-fields > * {
    flex-basis: 130px;
  }
}
@container account-filters (width < 21rem) {
  .account-filter-fields > *,
  .account-filter-fields > .account-filter-plan {
    flex-basis: 100%;
  }
}
</style>
