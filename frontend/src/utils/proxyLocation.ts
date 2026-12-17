import type { AccountProxySummary } from '@/api/modules/accounts'
import type { OutboundProxyRecord } from '@/api/modules/proxies'
import { i18n } from '@/i18n'

type ProxyLocationSource = AccountProxySummary | Partial<Pick<OutboundProxyRecord, 'detectedLocation' | 'lastTest'>>

function exitTest(proxy: ProxyLocationSource) {
  if ('lastTestSuccess' in proxy)
    return proxy
  const test = proxy.lastTest
  return test && {
    lastTestSuccess: test.success,
    locationStatus: test.location?.status,
    exitIpv4: test.exitIpv4,
    exitIpv6: test.exitIpv6,
  }
}

export function proxyExitLocation(proxy: ProxyLocationSource) {
  const detected = proxy.detectedLocation
  const test = exitTest(proxy)
  if (!detected || !test?.lastTestSuccess || test.locationStatus === 'failed' || test.locationStatus === 'conflict')
    return null
  // 未请求解析的测试也可能换出口，旧地区不能套到新的 IP 上
  if (test.exitIpv4 !== detected.exitIpv4 || test.exitIpv6 !== detected.exitIpv6)
    return null
  return detected.location
}

export function proxyExitUnavailableLabel(proxy: ProxyLocationSource) {
  const { t } = i18n.global
  const test = exitTest(proxy)
  if (test?.lastTestSuccess === false)
    return t('proxies.region.connectionFailed')
  if (test?.locationStatus === 'conflict')
    return t('proxies.region.regionalConflict')
  if (test?.locationStatus === 'failed')
    return t('proxies.region.parsingFailed')
  return t('proxies.region.exitNotRecognized')
}

export function countryName(code: string): string {
  return /^[A-Z]{2}$/u.test(code)
    ? new Intl.DisplayNames([
      i18n.global.locale.value,
    ], { type: 'region', fallback: 'code' }).of(code) ?? code
    : code
}
