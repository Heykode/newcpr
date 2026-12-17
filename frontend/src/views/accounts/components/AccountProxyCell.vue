<script setup lang="ts">
import type { AccountRow } from '../constants'
import { Ban, Globe, Network, Shuffle, Unplug } from '@lucide/vue'
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import { countryFlagUrl } from '@/utils/countryFlag'
import { countryName, proxyExitLocation, proxyExitUnavailableLabel } from '@/utils/proxyLocation'

const props = defineProps<{ account: AccountRow }>()
const { t } = useI18n({ useScope: 'global' })
const pool = computed(() => {
  switch (props.account.requestProxySource) {
    case 'mihomo': return t('accounts.proxy.mihomoPool')
    case 'proxy_pool': return t('accounts.proxy.standardPool')
    default: return null
  }
})
const proxy = computed(() => pool.value ? null : props.account.outboundProxySummary)
const endpoint = computed(() => pool.value ? null : props.account.outboundProxyEndpoint)
const ipv6 = computed(() => {
  if (pool.value || proxy.value || endpoint.value)
    return null
  switch (props.account.effectiveEgressMode) {
    case 'fixed_ipv6_reuse': return t('accounts.proxy.fixedIpv6Reuse')
    case 'fixed_ipv6_fresh': return t('accounts.proxy.fixedIpv6Fresh')
    case 'random_ipv6_reuse': return t('accounts.proxy.rotatingIpv6Reuse')
    case 'random_ipv6_fresh': return t('accounts.proxy.rotatingIpv6Fresh')
    default: return null
  }
})
const unknown = computed(() => !pool.value && !proxy.value && !endpoint.value && !ipv6.value
  && props.account.provider === 'openai' && props.account.effectiveEgressMode !== 'unchanged')
const disabled = computed(() => proxy.value?.enabled === false)
const name = computed(() => pool.value || proxy.value?.name.trim() || endpoint.value || ipv6.value
  || (unknown.value ? t('accounts.proxy.egressUnknown') : t('accounts.proxy.deploymentDefault')))
const label = computed(() => disabled.value
  ? t('common.status.disabledName', { name: name.value })
  : name.value)
const location = computed(() => proxy.value && proxyExitLocation(proxy.value))
const flag = computed(() => location.value && countryFlagUrl(location.value.country))
const locationLabel = computed(() => {
  if (!location.value)
    return ''
  const { country, city, timezone } = location.value
  const region = countryName(country)
  return region === city
    ? `${region} · ${timezone}`
    : `${region} · ${city} · ${timezone}`
})
</script>

<template>
  <BasePopover trigger="hover-click" placement="top" role="tooltip" :hover-delay="240">
    <template #trigger="{ open, id }">
      <BaseIconButton
        variant="link" size="sm" class="size-7! cursor-help!"
        :label="label" :aria-expanded="open" :aria-describedby="open ? id : undefined"
      >
        <Network v-if="pool" class="size-4 text-cp-text-secondary" aria-hidden="true" />
        <Shuffle v-else-if="ipv6 && account.effectiveEgressMode?.startsWith('random_')" class="size-4 text-cp-text-secondary" aria-hidden="true" />
        <span v-else-if="ipv6" class="text-cp-xs font-medium text-cp-text-secondary" aria-hidden="true">IPv6</span>
        <Unplug v-else-if="unknown" class="size-4 text-cp-text-tertiary" aria-hidden="true" />
        <Ban v-else-if="disabled" class="size-4 text-cp-text-tertiary" aria-hidden="true" />
        <img v-else-if="flag" :src="flag" alt="" class="size-5" loading="lazy" decoding="async">
        <Globe v-else-if="proxy || endpoint" class="size-4.5 text-cp-text-secondary" aria-hidden="true" />
        <span v-else class="text-cp-xs text-cp-text-quaternary" aria-hidden="true">—</span>
      </BaseIconButton>
    </template>
    <div class="grid max-w-[min(20rem,calc(100vw-2rem))] gap-1 px-3 py-2 text-cp-xs wrap-anywhere text-cp-text-secondary">
      <strong class="text-cp-sm text-cp-text">{{ label }}</strong>
      <span v-if="disabled">{{ t('accounts.proxy.deploymentDefault') }}</span>
      <span v-else-if="location">{{ locationLabel }}</span>
      <span v-else-if="proxy?.lastTestSuccess === null">{{ t('proxies.page.notTested') }}</span>
      <span v-else-if="proxy">{{ proxyExitUnavailableLabel(proxy) }}</span>
      <span v-else-if="!endpoint && !pool && !ipv6 && !unknown">{{ t('accounts.proxy.deploymentDefaultHelp') }}</span>
      <span v-if="endpoint && endpoint !== name" class="font-mono">{{ endpoint }}</span>
      <template v-if="proxy?.enabled && proxy.lastTestSuccess">
        <span v-if="proxy.exitIpv4" class="font-mono">IPv4 · {{ proxy.exitIpv4 }}</span>
        <span v-if="proxy.exitIpv6" class="font-mono">IPv6 · {{ proxy.exitIpv6 }}</span>
      </template>
    </div>
  </BasePopover>
</template>
