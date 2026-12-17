/* eslint-disable test/no-import-node-test -- Uses the built-in Node test runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import ts from 'typescript'

function moduleUrl(file, dependency, replacement) {
  const source = readFileSync(new URL(file, import.meta.url), 'utf8').replace(dependency, () => replacement)
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.ESNext } }).outputText
  return `data:text/javascript,${encodeURIComponent(compiled)}`
}
const shared = moduleUrl('../src/utils/proxyLocation.ts', 'import { i18n } from \'@/i18n\'', 'const i18n = { global: { locale: { value: \'zh-CN\' } } }')
const { countryName, proxyExitLocation } = await import(shared)
const { locationDetectionMessage, proxyLocationMessage, proxyTestFeedback } = await import(moduleUrl('../src/views/proxies/utils/location.ts', '\'@/utils/proxyLocation\'', JSON.stringify(shared)))
const location = { country: 'JP', region: 'Tokyo', city: 'Tokyo', timezone: 'Asia/Tokyo' }

test('account proxy summaries require current successful matching exits', () => {
  const exits = { exitIpv4: '192.0.2.1', exitIpv6: '2001:db8::1' }
  const summary = { ...exits, lastTestSuccess: true, detectedLocation: { ...exits, location }, locationStatus: 'notRequested' }
  assert.equal(proxyExitLocation(summary), location)
  for (const change of [{ exitIpv4: null }, { exitIpv6: null }, { lastTestSuccess: false }, { lastTestSuccess: null }, { locationStatus: 'failed' }, { locationStatus: 'conflict' }])
    assert.equal(proxyExitLocation({ ...summary, ...change }), null)
})

test('proxy flags use only a successful detection with both exits still matching', () => {
  const exits = { exitIpv4: '192.0.2.1', exitIpv6: '2001:db8::1' }
  const proxy = { detectedLocation: { ...exits, location }, lastTest: { ...exits, success: true } }
  assert.equal(proxyExitLocation(proxy), location)
  assert.equal(countryName(location.country), '日本')
  assert.equal(countryName('invalid'), 'invalid')
  assert.equal(proxyExitLocation({ requestLocation: location, lastTest: proxy.lastTest }), null)
  assert.equal(proxyExitLocation({ ...proxy, lastTest: null }), null)
  for (const change of [{ success: false }, { exitIpv6: null }, { exitIpv4: '192.0.2.2' }, { location: { status: 'failed' } }, { location: { status: 'conflict' } }])
    assert.equal(proxyExitLocation({ ...proxy, lastTest: { ...proxy.lastTest, ...change } }), null)
  assert.equal(proxyExitLocation({ ...proxy, lastTest: { ...proxy.lastTest, location: { status: 'notRequested' } } }), location)
})

test('location display distinguishes manual, automatic and failed results without stale timezone', () => {
  assert.equal(proxyLocationMessage({}), '继承全局')
  assert.equal(proxyLocationMessage({ requestLocation: location }), 'Tokyo · Asia/Tokyo')
  assert.equal(proxyLocationMessage({ autoLocation: true }), '尚未识别出口地区')
  assert.equal(proxyLocationMessage({ autoLocation: true, detectedLocation: { location }, lastTest: { success: true } }), 'Tokyo · Asia/Tokyo')
  assert.equal(proxyLocationMessage({ autoLocation: true, detectedLocation: { location } }), '尚未识别出口地区')
  assert.equal(proxyLocationMessage({ autoLocation: true, detectedLocation: { location }, lastTest: { success: false } }), '连接测试失败，出口地区不可用')
  assert.equal(proxyLocationMessage({ autoLocation: true, detectedLocation: { location, exitIpv4: '192.0.2.1' }, lastTest: { success: true, exitIpv4: '192.0.2.2' } }), '出口已变化，请重新识别地区')
  assert.equal(proxyLocationMessage({
    autoLocation: true,
    detectedLocation: { location },
    lastTest: { location: { status: 'failed', message: '查询失败' } },
  }), '查询失败')
  assert.equal(proxyLocationMessage({
    autoLocation: true,
    lastTest: { location: { status: 'conflict' } },
  }), 'IPv4 与 IPv6 出口时区不同，自动地区不可用')
  assert.equal(locationDetectionMessage({ status: 'detected', location }), 'Tokyo · Asia/Tokyo')
})

test('connectivity and location failure are separate feedback states', () => {
  assert.deepEqual(proxyTestFeedback({ success: false, message: '认证失败', location: { status: 'failed', message: '查询失败' } }), { tone: 'error', message: '认证失败' })
  assert.deepEqual(proxyTestFeedback({ success: true, latencyMs: 12 }), { tone: 'success', message: '连接成功，耗时 12 ms' })
  assert.equal(proxyTestFeedback({ success: true, location: { status: 'conflict' } }).tone, 'warning')
  assert.equal(proxyTestFeedback({ success: true, location: { status: 'failed', message: '查询失败' } }).tone, 'warning')
  assert.deepEqual(proxyTestFeedback({ success: true, location: { status: 'detected', location } }), { tone: 'success', message: '连接成功；Tokyo · Asia/Tokyo' })
})
