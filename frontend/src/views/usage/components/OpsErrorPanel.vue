<script setup lang="ts">
import type { UsageTimeRangeParams } from '../composables/useUsageTimeRange'
import type { OpsError, UsageFilterParams } from '@/api'
import { Eye, RefreshCw, Search } from '@lucide/vue'

import { shallowRef, toRef } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseTableColumnSettings from '@/components/base/BaseTable/BaseTableColumnSettings.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import BaseTable from '@/components/base/BaseTable/index.vue'
import { useTableColumns } from '@/components/base/BaseTable/useTableColumns'
import { useColumnRuler } from '@/components/base/BaseTable/useTableResize'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import { t } from '@/i18n'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import { useOpsErrorsTable } from '../composables/useOpsErrorsTable'
import { opsErrorColumns } from '../constants'
import { opsErrorSummary } from '../utils/opsErrorPresentation'
import { usageUserAgent } from '../utils/records'
import OpsErrorDetailModal from './OpsErrorDetailModal.vue'
import UsageClientIpCell from './UsageClientIpCell.vue'

const props = defineProps<{
  timeRangeParams: UsageTimeRangeParams
  latestTimeRangeParams: () => UsageTimeRangeParams
  provider: string
  active: boolean
  filters?: UsageFilterParams
}>()
const emit = defineEmits<{ filter: [value: UsageFilterParams] }>()

const {
  loading,
  error,
  refreshing,
  records,
  searchQuery,
  pagination,
  handlePageChange,
  handlePageSizeChange,
  refresh,
} = useOpsErrorsTable({
  timeRangeParams: toRef(props, 'timeRangeParams'),
  latestTimeRangeParams: () => props.latestTimeRangeParams(),
  provider: toRef(props, 'provider'),
  active: toRef(props, 'active'),
  filters: toRef(props, 'filters'),
})

const selectedRecord = shallowRef<OpsError | null>(null)
const detailOpen = shallowRef(false)
const ruler = useColumnRuler('ops-errors')
const { visibleColumns, columnOptions, setColumnVisible, resetColumns } = useTableColumns(opsErrorColumns, 'ops-errors')

const upstreamSendStateLabels: Record<string, string> = {
  sent: '已发送',
  not_sent: '未发送',
  ambiguous: '状态不明',
}

function showDetail(record: OpsError) {
  selectedRecord.value = record
  detailOpen.value = true
}

function accountText(record: OpsError) {
  return record.accountEmail
    || record.accountName
    || record.metadata.accountLabel
    || record.accountId
    || '未记录'
}

function modelText(record: OpsError) {
  return record.requestedModel || record.model || record.upstreamModel || '未记录'
}

function modelTitle(record: OpsError) {
  const requested = record.requestedModel
  const upstream = record.upstreamModel
  return requested && upstream && requested !== upstream
    ? `${requested} → ${upstream}`
    : modelText(record)
}

function upstreamSendStateText(value: string | null | undefined) {
  if (!value)
    return '未记录'
  return upstreamSendStateLabels[value] ?? value
}
</script>

<template>
  <div class="grid min-h-130 min-w-0 w-full flex-1 grid-rows-[auto_minmax(0,1fr)] gap-3">
    <div
      class="flex min-w-0 w-full flex-col gap-3 lg:flex-row lg:flex-wrap lg:items-center"
      role="group"
      aria-label="错误筛选与操作"
    >
      <div v-if="!filters" class="min-w-0 flex-1">
        <BaseInput
          v-model="searchQuery"
          placeholder="请求 ID、Key ID / 可见前缀或账号"
          aria-label="搜索错误：请求 ID、Key ID / 可见前缀或账号"
          class="min-w-0 w-full lg:max-w-96"
        >
          <template #prefix>
            <Search class="size-4.5 text-cp-text-tertiary" />
          </template>
        </BaseInput>
      </div>

      <div class="flex shrink-0 self-end items-center justify-end gap-2 lg:ml-auto">
        <BaseTableColumnSettings
          :ruler="ruler"
          label="错误排查显示列"
          :options="columnOptions"
          @change="setColumnVisible"
          @reset="resetColumns"
        />
        <BaseIconButton
          variant="ghost"
          size="md"
          label="刷新错误明细"
          :loading="refreshing"
          :disabled="loading || refreshing"
          @click="refresh"
        >
          <template #loading>
            <RefreshCw class="size-4.5 animate-spin motion-reduce:animate-none" />
          </template>
          <RefreshCw class="size-4.5" />
        </BaseIconButton>
      </div>
    </div>

    <div class="flex min-h-0 min-w-0 flex-col">
      <p v-if="error && !loading" role="alert" class="text-cp-sm text-cp-error-text">
        {{ error }}。请刷新重试。
      </p>
      <BaseTable
        v-else
        :ruler="ruler"
        class="min-h-0 flex-1"
        :columns="visibleColumns"
        :rows="records"
        :loading="loading"
        empty-text="当前时段没有错误"
      >
        <template #provider="{ row }">
          <ProviderIconGroup
            :provider="String(row.provider || '')"
            :authentication-kind="row.authenticationKind"
          />
        </template>
        <template #accountPlanType="{ row }">
          <div class="-mx-2.5 flex min-w-0 justify-center">
            <AccountPlanBadge
              wrap
              :authentication-kind="row.authenticationKind"
              :plan-type="row.accountPlanType"
              :plan-type-display="row.accountPlanTypeDisplay || row.accountPlanType || ''"
              size="sm"
            />
          </div>
        </template>
        <template #message="{ row }">
          <div class="min-w-0 py-0.5" :title="row.message || opsErrorSummary(row)">
            <div class="flex min-w-0 items-center gap-2">
              <code class="block min-w-0 flex-1 truncate font-mono text-cp-sm font-bold text-cp-error-text">
                {{ opsErrorSummary(row) }}
              </code>
              <span
                v-if="row.metadata.recoveredAt"
                class="inline-flex h-5 shrink-0 items-center rounded-full bg-cp-success-container px-2 text-cp-xs leading-none font-heavy text-cp-success-on-container"
              >
                已自动恢复
              </span>
            </div>
            <p
              v-if="row.message"
              class="mt-1 mb-0 line-clamp-1 text-cp-xs leading-[1.45] font-emphasis text-cp-text-secondary"
            >
              {{ row.message }}
            </p>
          </div>
        </template>
        <template #upstreamSendState="{ row }">
          <span
            class="inline-flex h-6 max-w-full items-center rounded-full bg-cp-fill-quaternary px-2.5 font-mono text-cp-sm leading-none font-bold text-cp-text-secondary"
            :title="row.upstreamSendState || '未记录'"
          >
            <span class="min-w-0 truncate">{{ upstreamSendStateText(row.upstreamSendState) }}</span>
          </span>
        </template>
        <template #clientApiKeyName="{ row }">
          <span class="block max-w-full truncate" :title="row.clientApiKeyName || undefined">
            {{ row.clientApiKeyName || '—' }}
          </span>
        </template>

        <template #accountId="{ row }">
          <button
            type="button"
            :disabled="!row.accountId"
            class="block max-w-full cursor-pointer truncate border-0 bg-transparent p-0 text-left font-mono text-cp-sm font-bold text-cp-text hover:underline"
            :title="accountText(row)"
            @click="emit('filter', { accountIds: row.accountId || undefined })"
          >
            {{ accountText(row) }}
          </button>
        </template>
        <template #model="{ row }">
          <button
            type="button"
            :disabled="!row.requestedModel"
            class="block max-w-full cursor-pointer truncate border-0 bg-transparent p-0 text-left font-mono text-cp-sm font-bold text-cp-text hover:underline"
            :title="modelTitle(row)"
            @click="emit('filter', { requestedModel: row.requestedModel || undefined })"
          >
            {{ modelText(row) }}
          </button>
        </template>
        <template #clientIp="{ row }">
          <UsageClientIpCell :record="row" />
        </template>
        <template #userAgent="{ row }">
          <span class="block max-w-full wrap-break-word whitespace-normal font-mono text-cp-sm leading-[1.4] font-emphasis text-cp-text-secondary">
            {{ usageUserAgent(row) }}
          </span>
        </template>
        <template #actions="{ row }">
          <BaseIconButton
            variant="ghost"
            size="md"
            :label="t('usage.page.viewErrorDetails')"
            @click="showDetail(row)"
          >
            <Eye class="size-4.5" />
          </BaseIconButton>
        </template>
      </BaseTable>
      <BaseTablePagination
        :pagination="pagination"
        :loading="loading"
        @page-change="handlePageChange"
        @page-size-change="handlePageSizeChange"
      />
    </div>
  </div>

  <OpsErrorDetailModal v-model="detailOpen" :record="selectedRecord" />
</template>
