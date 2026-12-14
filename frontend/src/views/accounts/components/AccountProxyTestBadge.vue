<script setup lang="ts">
import type { OutboundProxyTest } from '@/api'
import { Wifi } from '@lucide/vue'
import { t } from '@/i18n'
import AccountProxyHint from './AccountProxyHint.vue'

defineProps<{ result?: OutboundProxyTest | null, inOption?: boolean, disabled?: boolean }>()
</script>

<template>
  <AccountProxyHint v-if="result?.success" :in-option="inOption" :disabled="disabled" :label="t('accounts.proxy.connected', { latencyMs: result.latencyMs })">
    <span class="inline-flex items-center gap-1 text-cp-xs whitespace-nowrap tabular-nums" :class="disabled ? 'text-cp-text-disabled' : 'text-cp-success-text'">
      <Wifi class="size-3.5" aria-hidden="true" />
      {{ result.latencyMs }} ms
    </span>
    <template #tip>
      <div class="grid max-w-80 gap-1 px-3 py-2 font-mono text-cp-xs break-all">
        <span v-if="result.exitIpv4">IPv4 · {{ result.exitIpv4 }}</span>
        <span v-if="result.exitIpv6">IPv6 · {{ result.exitIpv6 }}</span>
        <span v-if="!result.exitIpv4 && !result.exitIpv6">IP · {{ result.exitIp || t('common.values.unknown') }}</span>
      </div>
    </template>
  </AccountProxyHint>
</template>
