<script setup lang="ts">
import type { ProxyTargetTestRow, TargetTestProxy } from '../composables/useProxyTargetTest'
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import BaseTag from '@/components/base/BaseTag.vue'
import { countryName, proxyExitLocation } from '@/utils/proxyLocation'

const props = defineProps<{ proxy: TargetTestProxy, row?: ProxyTargetTestRow, batchRunning: boolean }>()
const { t } = useI18n({ useScope: 'global' })
const exitIp = computed(() => props.row?.result?.kind === 'http'
  ? props.row.result.exitIp
  : null)
const location = computed(() => {
  const ip = exitIp.value
  const detected = props.proxy.detectedLocation
  if (!ip || !detected || (ip !== detected.exitIpv4 && ip !== detected.exitIpv6))
    return null
  return proxyExitLocation(props.proxy)
})
const failure = computed(() => props.row?.result?.kind === 'failed'
  ? props.row.result.message
  : props.row?.error)

function httpLabel(status: number) {
  if (status >= 200 && status < 300)
    return t('common.status.success')
  if (status === 403)
    return t('proxies.targets.accessDenied')
  if (status === 429)
    return t('common.status.rateLimited')
  if (status >= 300 && status < 400)
    return t('proxies.targets.redirect')
  return ''
}
</script>

<template>
  <li class="min-w-0 rounded-cp-card bg-cp-fill-quaternary px-4 py-3">
    <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1.5">
      <strong class="min-w-0 grow basis-44 text-cp-sm font-emphasis wrap-anywhere text-cp-text">{{ row?.name ?? proxy.name }}</strong>
      <BaseTag v-if="row?.result?.kind === 'http'" :type="row.result.status >= 500 ? 'danger' : row.result.status >= 300 ? 'warning' : 'success'" size="sm">
        HTTP {{ row.result.status }} {{ httpLabel(row.result.status) }}
      </BaseTag>
      <BaseTag v-else-if="row?.result?.kind === 'failed' || row?.error" type="danger" size="sm">
        {{ row?.result?.kind === 'failed' ? t('proxies.region.connectionFailed') : t('common.status.failed') }}
      </BaseTag>
      <span v-else-if="!row" class="text-cp-xs text-cp-text-secondary">{{ t('proxies.page.notTested') }}</span>
      <span v-else class="text-cp-xs text-cp-text-secondary">{{ row.running ? t('proxies.page.underTest') : batchRunning ? t('common.status.pending') : t('proxies.targets.skipped') }}</span>
    </div>
    <dl class="mt-3 mb-0 flex flex-wrap items-start gap-x-7 gap-y-2 text-cp-sm">
      <div v-if="proxy.endpoint" class="grid min-w-0 gap-0.5">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('proxies.editor.proxyAddress') }}
        </dt>
        <dd class="m-0 font-mono font-medium wrap-anywhere text-cp-text">
          {{ proxy.endpoint }}
        </dd>
      </div>
      <div class="grid min-w-0 gap-0.5">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('proxies.fields.exitIp') }}
        </dt>
        <dd class="m-0 flex flex-wrap items-baseline gap-x-1.5">
          <span class="font-mono font-medium wrap-anywhere text-cp-text">{{ exitIp ?? '—' }}</span>
          <span v-if="exitIp" class="text-cp-xs text-cp-text-secondary">{{ exitIp.includes(':') ? 'IPv6' : 'IPv4' }}</span>
        </dd>
      </div>
      <div class="grid gap-0.5">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('proxies.fields.latency') }}
        </dt>
        <dd class="m-0 font-medium whitespace-nowrap text-cp-text tabular-nums">
          {{ row?.result ? `${row.result.latencyMs} ms` : '—' }}
        </dd>
      </div>
      <div v-if="location" class="grid min-w-0 gap-0.5">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('proxies.targets.detectedRegion') }}
        </dt>
        <dd class="m-0 font-medium wrap-anywhere text-cp-text">
          {{ countryName(location.country) }} · {{ location.city }}
        </dd>
      </div>
    </dl>
    <p v-if="failure" class="mt-2 mb-0 text-cp-sm wrap-anywhere text-cp-error-text">
      {{ failure }}
    </p>
  </li>
</template>
