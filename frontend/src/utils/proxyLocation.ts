import type { OutboundProxyRecord } from '@/api/modules/proxies'
import { i18n } from '@/i18n'

export function proxyExitLocation(proxy: Partial<Pick<OutboundProxyRecord, 'detectedLocation' | 'lastTest'>>) {
  const detected = proxy.detectedLocation
  const test = proxy.lastTest
  if (!detected || !test?.success || test.location?.status === 'failed' || test.location?.status === 'conflict')
    return null
  // 仅测试连通性也可能换出口，不把历史地区套到新 IP 上。
  if (test.exitIpv4 !== detected.exitIpv4 || test.exitIpv6 !== detected.exitIpv6)
    return null
  return detected.location
}

export function countryName(code: string): string {
  return /^[A-Z]{2}$/u.test(code)
    ? new Intl.DisplayNames([
      i18n.global.locale.value,
    ], { type: 'region', fallback: 'code' }).of(code) ?? code
    : code
}
