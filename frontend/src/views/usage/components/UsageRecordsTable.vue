<script setup lang="ts">
import type { UsageDisplayRecord } from '../utils/records'
import type { UsageFilterParams } from '@/api'
import type { BaseTableColumn, TableColumnLayout } from '@/components/base/BaseTable/columns'
import { Minimize2 } from '@lucide/vue'
import BaseTable from '@/components/base/BaseTable/index.vue'
import IconHintPopover from '@/components/IconHintPopover.vue'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'
import { t } from '@/i18n'
import AccountIdentityCell from '@/views/accounts/components/AccountIdentityCell.vue'
import AccountSecondaryText from '@/views/accounts/components/AccountSecondaryText.vue'
import { usageDisplayOutcome } from '../utils/errors'
import {
  usageAuthenticationKind,
  usageIsCompact,
  usageTransportType,
  usageUserAgent,
} from '../utils/records'
import UsageBillingCell from './UsageBillingCell.vue'
import UsageClientIpCell from './UsageClientIpCell.vue'
import UsageErrorCell from './UsageErrorCell.vue'
import UsageLatencyCell from './UsageLatencyCell.vue'
import UsageModelCell from './UsageModelCell.vue'
import UsagePerformanceCell from './UsagePerformanceCell.vue'
import UsageReasoningEffortCell from './UsageReasoningEffortCell.vue'
import UsageTimeCell from './UsageTimeCell.vue'
import UsageTokenCell from './UsageTokenCell.vue'
import UsageTransportBadge from './UsageTransportBadge.vue'
// 使用记录表只负责该领域的单元格呈现；筛选与分页由页面组合。
withDefaults(
  defineProps<{
    columns: BaseTableColumn<UsageDisplayRecord>[]
    columnLayout?: TableColumnLayout
    rows: UsageDisplayRecord[]
    loading?: boolean
    showAccountAvatar?: boolean
    emptyText?: string
  }>(),
  {
    loading: false,
    showAccountAvatar: true,
    emptyText: '暂无使用记录',
  },
)

const emit = defineEmits<{ filter: [value: UsageFilterParams] }>()

function accountDetails(row: UsageDisplayRecord, title: string) {
  const name = row.accountName?.trim()
  const email = row.accountEmail?.trim()
  const details = []
  if (name && name !== title && name !== email)
    details.push({ text: name, label: t('accounts.credentials.accountName') })
  if (email && email !== title)
    details.push({ text: email, label: t('accounts.identity.email') })
  return details
}
</script>

<template>
  <BaseTable
    :columns="columns"
    :column-layout="columnLayout"
    :rows="rows"
    :loading="loading"
    :empty-text="emptyText"
  >
    <template #outcome="{ row }">
      <span :class="['failed', 'incomplete'].includes(row.outcome ?? '') ? 'text-cp-error-text' : 'text-cp-text-secondary'">
        {{ ({ succeeded: '成功', failed: '失败', incomplete: '未完成', running: '进行中', cancelled: '已取消' } as Record<string, string>)[usageDisplayOutcome(row.outcome ?? 'succeeded', row.errorCode, row.errorKind)] ?? row.outcome }}
      </span>
    </template>
    <template #errorMessage="{ row }">
      <UsageErrorCell v-if="['failed', 'incomplete'].includes(row.outcome ?? '')" :record="row" />
      <span v-else>—</span>
    </template>
    <template #createdAtDisplay="{ row }">
      <UsageTimeCell :value="row.createdAtDisplay" :datetime="row.createdAt" />
    </template>
    <template #provider="{ row }">
      <ProviderIconGroup
        icon-hints
        :platform-icon="row.platformIcon" :provider="String(row.provider || '')"
        :authentication-kind="usageAuthenticationKind(row)"
      />
    </template>

    <template #accountEmail="{ row }">
      <AccountIdentityCell
        v-if="row.accountId || row.accountName?.trim() || row.accountCustomName?.trim() || row.accountEmail?.trim()"
        :account="{
          id: row.accountId ?? '',
          email: row.accountEmail,
          name: row.accountName ?? undefined,
          customName: row.accountCustomName?.trim() || row.accountName?.trim() || null,
          authenticationKind: row.authenticationKind ?? undefined,
          planType: row.accountPlanType ?? null,
          planTypeDisplay: row.accountPlanTypeDisplay ?? '',
        }"
        title-mode="email"
        meta-size="xs"
        :show-avatar="showAccountAvatar"
        :show-plan="Boolean(row.accountPlanTypeDisplay || row.authenticationKind === 'siwc')"
      >
        <template #title="{ title }">
          <button
            type="button"
            data-overflow-tooltip
            :disabled="!row.accountId"
            class="min-w-0 cursor-pointer truncate border-0 bg-transparent p-0 text-left text-cp-sm font-bold text-cp-text hover:underline"
            @click="emit('filter', { accountIds: row.accountId || undefined })"
          >
            {{ title }}
          </button>
        </template>
        <template #secondary="{ title }">
          <div v-for="detail in accountDetails(row, title)" :key="detail.text" class="mt-0.5 truncate font-mono text-cp-xs font-emphasis text-cp-text-secondary">
            <AccountSecondaryText :text="detail.text" :label="detail.label" />
          </div>
        </template>
      </AccountIdentityCell>
      <span v-else>—</span>
    </template>

    <template #clientApiKeyName="{ row }">
      <span class="block max-w-full truncate">
        {{ row.clientApiKeyName || '—' }}
      </span>
    </template>

    <template #clientIp="{ row }">
      <UsageClientIpCell :record="row" />
    </template>

    <template #userAgent="{ row }">
      <span class="block max-w-full wrap-break-word whitespace-normal font-mono text-cp-sm leading-[1.4] font-emphasis text-cp-text-secondary">
        {{ usageUserAgent(row) }}
      </span>
    </template>

    <template #model="{ row }">
      <UsageModelCell :record="row" filterable @filter="emit('filter', { requestedModel: row.requestedModel || undefined })" />
    </template>

    <template #reasoningEffort="{ row }">
      <UsageReasoningEffortCell :record="row" />
    </template>

    <template #route="{ row }">
      <div class="inline-flex max-w-full items-center gap-1.5 whitespace-nowrap">
        <code class="min-w-0 truncate font-mono text-cp-sm font-emphasis">{{ row.route === '/v1beta/models/{resource}' ? '/v1beta/models' : row.route || '—' }}</code>
        <IconHintPopover
          v-if="usageIsCompact(row)"
          class="inline-flex shrink-0 text-cp-orange-text"
          :label="t('usage.route.compressionRequest')"
        >
          <Minimize2 class="size-3.5" stroke-width="2.4" aria-hidden="true" />
        </IconHintPopover>
      </div>
    </template>

    <template #clientTransport="{ row }">
      <IconHintPopover :label="`${t('usage.error.clientTransfer')} · ${row.clientTransport || 'HTTP'}`">
        <UsageTransportBadge :transport="row.clientTransport" />
      </IconHintPopover>
    </template>

    <template #upstreamTransport="{ row }">
      <IconHintPopover :label="`${t('usage.error.upstreamTransport')} · ${usageTransportType(row.upstreamTransport)}`">
        <UsageTransportBadge :transport="row.upstreamTransport" />
      </IconHintPopover>
    </template>

    <template #tokenDetails="{ row }">
      <UsageTokenCell :record="row" />
    </template>

    <template #billing="{ row }">
      <UsageBillingCell :record="row" />
    </template>

    <template #latency="{ row }">
      <UsageLatencyCell :record="row" />
    </template>

    <template #performance="{ row }">
      <UsagePerformanceCell :record="row" />
    </template>

    <template v-if="$slots.actions" #actions="scope">
      <slot name="actions" v-bind="scope" />
    </template>
  </BaseTable>
</template>
