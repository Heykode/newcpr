<script setup lang="ts">
import type { ReloginEgress, ReloginEntry } from '@/api/modules/relogin'
import { Globe, Network, Wifi } from '@lucide/vue'
import { computed, inject } from 'vue'
import ProxyCountryFlag from '@/components/ProxyCountryFlag.vue'
import { proxyDisambiguators } from '@/composables/useProxyCatalog'
import { formatDateTime } from '@/utils/date'
import { proxyExitLocation } from '@/utils/proxyLocation'
import { maintenanceProxies, sameExit } from '../maintenance-egress'

const props = defineProps<{ row: ReloginEntry, maintenanceOnly?: boolean }>()
const catalog = inject(maintenanceProxies, undefined)
const routes = computed(() => {
  const { egress, credentialEgress } = props.row
  const entries: { role: string, exit?: ReloginEgress }[] = []
  const maintenance = credentialEgress ?? egress
  if (!props.maintenanceOnly) {
    entries.push({ role: '业务', exit: egress })
    if (credentialEgress && !sameExit(egress, credentialEgress))
      entries.push({ role: '维护', exit: credentialEgress })
  }
  else {
    entries.push({ role: '维护', exit: maintenance })
  }
  const fallback = proxyDisambiguators(entries.flatMap(({ exit }) => exit?.proxyId ? [{ id: exit.proxyId, name: exit.label }] : []))
  return entries.map(({ role, exit }) => {
    const proxy = exit?.proxyId && exit.kind === 'proxy' ? catalog?.byId.value.get(exit.proxyId) : undefined
    const test = proxy?.lastTest
    const flag = proxy && proxy.enabled && proxy.endpoint === exit?.address && exit.exitIp
      && [test?.exitIp, test?.exitIpv4, test?.exitIpv6].includes(exit.exitIp) && proxyExitLocation(proxy)?.country
      ? proxy
      : undefined
    const source = exit && ({ account: '账号出口', import: '导入出口', credential: '凭据维护出口', default: '部署默认出口' })[exit.source]
    const title = [source, exit?.label, exit?.address, exit?.proxyId && `ID ${exit.proxyId}`, exit?.exitIp && `最近检测 IP：${exit.exitIp}`, exit?.checkedAt && `检测时间：${formatDateTime(exit.checkedAt)}`].filter(Boolean).join('\n')
    const suffix = exit?.proxyId && (catalog?.suffixes.value.get(exit.proxyId) ?? fallback.get(exit.proxyId))
    return { role, exit, title, flag, suffix }
  })
})
</script>

<template>
  <div class="grid min-w-0 gap-1">
    <div v-for="{ role, exit, title, flag, suffix } in routes" :key="role" class="min-w-0" :title="title" :data-account-exit="role">
      <div class="flex min-w-0 items-center gap-1">
        <span v-if="routes.length > 1" class="shrink-0 text-cp-xs text-cp-text-tertiary">{{ role }}</span>
        <ProxyCountryFlag v-if="flag" :proxy="flag" />
        <Network v-else-if="exit?.proxyId || exit?.kind === 'proxy_pool' || exit?.kind === 'mihomo'" class="size-3.5 shrink-0 text-cp-text-tertiary" aria-hidden="true" />
        <Globe v-else-if="exit?.kind === 'default'" class="size-3.5 shrink-0 text-cp-text-tertiary" aria-hidden="true" />
        <span class="min-w-0 text-cp-sm" :class="exit?.kind === 'unavailable' ? 'break-all text-cp-warning-text' : 'truncate text-cp-text'">{{ exit?.label || '未读取' }}</span>
        <span v-if="exit?.latencyMs != null && exit.kind !== 'unavailable'" class="inline-flex shrink-0 items-center gap-0.5 text-cp-xs whitespace-nowrap tabular-nums text-cp-success-text">
          <Wifi class="size-3.5" aria-hidden="true" />{{ exit.latencyMs }} ms
        </span>
      </div>
      <div v-if="exit?.exitIp || exit?.address || suffix || exit?.latencyMs != null" class="flex min-w-0 flex-wrap gap-x-1.5 font-mono text-cp-xs break-all text-cp-text-secondary">
        <span v-if="exit?.exitIp || exit?.address">{{ exit.exitIp || exit.address }}</span>
        <span v-if="suffix" class="shrink-0">#{{ suffix }}</span>
        <span v-if="exit?.kind === 'unavailable' && exit.latencyMs != null" class="text-cp-text-tertiary">历史 {{ exit.latencyMs }} ms</span>
      </div>
    </div>
  </div>
</template>
