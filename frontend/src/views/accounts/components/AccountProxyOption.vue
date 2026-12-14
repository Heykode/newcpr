<script setup lang="ts">
import type { OutboundProxyRecord, OutboundProxyTest } from '@/api'
import type { SelectOption } from '@/components/base/controls/select-types'
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import BaseTag from '@/components/base/BaseTag.vue'
import ProxyCountryFlag from '@/components/ProxyCountryFlag.vue'
import AccountProxyHint from './AccountProxyHint.vue'
import AccountProxyTestBadge from './AccountProxyTestBadge.vue'

export interface ProxyOption extends SelectOption {
  proxy?: OutboundProxyRecord
  suffix?: string
}

const props = defineProps<{
  option: ProxyOption
  result?: OutboundProxyTest | null
  inOption?: boolean
  disabled?: boolean
}>()
const { t } = useI18n({ useScope: 'global' })
const muted = computed(() => props.disabled || props.option.disabled)
const test = computed(() => props.result === undefined && props.option.proxy?.enabled ? props.option.proxy.lastTest : props.result)
const count = computed(() => props.option.proxy?.accountCount)
const countLabel = computed(() => {
  const row = props.option.proxy
  const total = t('accounts.proxy.boundAccounts', { count: count.value })
  if (row?.businessAccountCount == null)
    return total
  return `${total} · 业务 ${row.businessAccountCount} · 维护 ${row.maintenanceAccountCount ?? 0}${row.pendingProfileCount ? ` · 未入池 ${row.pendingProfileCount}` : ''}`
})
</script>

<template>
  <span class="@container flex min-w-0 flex-1 items-center gap-2">
    <ProxyCountryFlag v-if="option.proxy" :proxy="option.proxy" />
    <span
      class="flex min-w-0 flex-1"
      :class="inOption ? 'flex-col gap-0.5 wrap-anywhere whitespace-normal' : 'items-center gap-1 @max-xs:flex-col @max-xs:items-stretch @max-xs:gap-0.5'"
    >
      <span class="min-w-0" :class="{ 'truncate': !inOption, '@xs:max-w-1/2 @xs:shrink-0': !inOption && option.description }">{{ option.label }}</span>
      <span
        v-if="option.description"
        class="min-w-0 font-normal"
        :class="[inOption ? 'text-cp-xs' : 'truncate @max-xs:text-cp-xs', muted ? 'text-cp-text-disabled' : 'text-cp-text-tertiary']"
      >
        {{ option.description }}
      </span>
    </span>
    <span v-if="option.suffix" class="max-w-1/3 shrink-0 font-mono text-cp-xs break-all whitespace-normal text-cp-text-secondary" :title="option.proxy?.id">#{{ option.suffix }}</span>
    <span v-if="count != null || test?.success" class="flex shrink-0 items-center gap-2 @max-xs:flex-col @max-xs:items-end @max-xs:gap-0.5">
      <AccountProxyHint v-if="count != null" :label="countLabel" :in-option="inOption" :disabled="disabled">
        <BaseTag type="primary" size="sm" :disabled="muted" class="min-w-5! justify-center tabular-nums @max-xs:min-h-4! @max-xs:py-0!">
          {{ count }}
        </BaseTag>
        <template #tip>
          <div class="px-3 py-2 text-cp-xs">{{ countLabel }}</div>
        </template>
      </AccountProxyHint>
      <AccountProxyTestBadge :result="test" :in-option="inOption" :disabled="disabled" />
    </span>
  </span>
</template>
