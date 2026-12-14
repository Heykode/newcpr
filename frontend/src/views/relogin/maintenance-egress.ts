import type { ComputedRef, InjectionKey, Ref } from 'vue'
import type { OutboundProxyRecord } from '@/api/modules/proxies'
import type { ReloginEgress, ReloginEntry } from '@/api/modules/relogin'

export const maintenanceProxies: InjectionKey<{
  byId: ComputedRef<Map<string, OutboundProxyRecord>>
  suffixes: ComputedRef<Map<string, string>>
  loading: Ref<boolean>
}> = Symbol('maintenanceProxies')

export const egressOptions = [
  { value: '', label: '全部出口' },
  { value: 'unavailable', label: '出口不可用' },
  { value: 'business-unavailable', label: '业务出口不可用' },
  { value: 'maintenance-unavailable', label: '维护出口不可用' },
  { value: 'proxy', label: '业务指定代理' },
  { value: 'credential', label: '独立维护代理' },
  { value: 'proxy_pool', label: '动态代理池' },
  { value: 'mihomo', label: 'Mihomo 动态代理' },
  { value: 'ipv6', label: 'IPv6 出口' },
  { value: 'default', label: '部署默认出口' },
  { value: 'multiple', label: '多个工作区出口' },
]

export function matchesEgress(row: ReloginEntry, filter: string) {
  const business = row.egress?.kind
  const maintenance = row.credentialEgress?.kind ?? business
  switch (filter) {
    case 'unavailable': return business === 'unavailable' || maintenance === 'unavailable'
    case 'business-unavailable': return business === 'unavailable'
    case 'maintenance-unavailable': return maintenance === 'unavailable'
    case 'credential': return row.credentialEgress?.source === 'credential'
    default: return !filter || business === filter
  }
}

export function sameExit(left?: ReloginEgress, right?: ReloginEgress) {
  if (!left || !right || left.kind !== right.kind)
    return false
  if (left.proxyId || right.proxyId)
    return left.proxyId === right.proxyId
  return left.source === right.source && left.label === right.label && left.address === right.address && left.exitIp === right.exitIp
}
