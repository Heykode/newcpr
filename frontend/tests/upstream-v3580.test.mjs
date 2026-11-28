/* eslint-disable test/no-import-node-test -- Node regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { createTestRequire } from './helpers/i18n.mjs'

const require = createTestRequire(import.meta.url)
function load(path, dependencies = {}, globals = {}) {
  const exports = {}
  const { outputText } = ts.transpileModule(readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, { exports, AbortController, Date, Intl, TextEncoder, URLSearchParams, btoa, require: name => dependencies[name] ?? (name === 'vue' ? vue : require(name)), ...globals })
  return exports
}
const plain = value => JSON.parse(JSON.stringify(value))
const tick = () => new Promise(resolve => setImmediate(resolve))

test('client presets preserve service prefixes and separate the native client protocols', () => {
  const codex = load('views/api-keys/utils/codexConfig.ts')
  const clients = load('views/api-keys/utils/clientConfig.ts', { './codexConfig.ts': codex })
  const imports = load('views/api-keys/utils/ccswitchImport.ts', { './codexConfig.ts': codex, './clientConfig.ts': clients })
  for (const provider of ['openai', 'xai', 'antigravity']) {
    const files = clients.buildClientConfig({ provider, root: 'https://example.com/gateway/', apiKey: 'synthetic-key', windows: false, websocketEnabled: true })
    const link = new URL(imports.buildCcSwitchImportDeeplink({ provider, baseUrl: 'https://example.com/gateway/v1', apiKey: 'synthetic-key', providerName: 'Fixture' }))
    assert.equal(link.searchParams.get('usageEnabled'), 'false')
    assert.equal(link.searchParams.get('endpoint'), provider === 'antigravity' ? 'https://example.com/gateway' : 'https://example.com/gateway/v1')
    if (provider === 'antigravity') {
      assert.equal(files[0].path, '~/.gemini/config/config.json')
      assert.deepEqual(JSON.parse(files[0].content), { gateway: { enabled: true, url: 'https://example.com/gateway', wireProtocol: 'genai', apiKey: 'synthetic-key' } })
      assert.equal(link.searchParams.get('app'), 'agy')
    }
    else if (provider === 'xai') {
      assert.match(files[0].content, /api_backend = "responses"/)
      assert.match(files[0].content, /grok-4\.7/)
      assert.equal(link.searchParams.get('app'), 'grokbuild')
    }
    else {
      assert.match(files[0].content, /gpt-6-luna/)
      assert.equal(files.length, 2)
      assert.equal(link.searchParams.get('app'), 'codex')
    }
  }
})

test('validity preserves seconds and clears both boundaries together', () => {
  const dates = load('views/api-keys/utils/validity.ts')
  const input = new Date(2026, 10, 28, 12, 34, 56)
  assert.equal(dates.localDateTime(input), '2026-11-28T12:34:56')
  assert.deepEqual(plain(dates.toValidity({ startsAt: dates.localDateTime(input), expiresAt: dates.localDateTime(new Date(input.getTime() + 3600000)) })), { startsAt: input.toISOString(), expiresAt: new Date(input.getTime() + 3600000).toISOString() })
  assert.deepEqual(plain(dates.toValidity({ startsAt: '', expiresAt: '' })), { startsAt: null, expiresAt: null })
  assert.deepEqual(plain(dates.nextDays(7, input)), { startsAt: '2026-11-28T00:00:00', expiresAt: '2026-12-05T00:00:00' })
})

test('validity validation and update use the same original instants, including sub-millisecond intervals', () => {
  const dates = load('views/api-keys/utils/validity.ts')
  const { apiKeyFormErrors } = load('views/api-keys/utils/formValidation.ts', { './validity': dates })
  const originalValidity = { startsAt: '2026-11-01T01:30:00.000001-08:00', expiresAt: '2026-11-01T09:30:00.000002Z' }
  const start = dates.localDateTime(originalValidity.startsAt)
  const form = {
    name: 'Example',
    dailyLimitUsd: '',
    weeklyLimitUsd: '',
    maxConcurrency: '',
    requestsPerMinute: '',
    originalValidity,
    startsAt: start.slice(0, -3),
    expiresAt: start,
  }
  assert.deepEqual(plain(apiKeyFormErrors(form)), {})
  assert.deepEqual(plain(dates.validityPatch(form)), {})
  const earlierStart = dates.localDateTime(new Date(Date.parse(originalValidity.startsAt) - 86400000))
  assert.equal(dates.validityPatch({ ...form, startsAt: earlierStart }).validity.expiresAt, originalValidity.expiresAt)
  assert.deepEqual(plain(dates.validityPatch({ ...form, startsAt: '', expiresAt: '' })), { validity: { startsAt: null, expiresAt: null } })
  assert.ok(apiKeyFormErrors({ ...form, startsAt: 'not-a-date' }).startsAt)
  assert.ok(apiKeyFormErrors({ ...form, expiresAt: '' }).expiresAt)
  assert.ok(!dates.isOrderedRange(originalValidity.startsAt, '2026-11-01T09:30:00Z'))
  assert.ok(dates.isOrderedRange('2026-11-01T09:30:00Z', originalValidity.startsAt))
})

function proxyHarness() {
  const pending = []
  let stale = 0
  const errors = load('api/error.ts')
  const state = load('composables/useRequestState.ts', { '@/api/request': errors, '@/utils/async': { errorMessage: error => error.message } })
  const module = load('views/proxies/composables/useProxyTargetTest.ts', {
    '@/api': { testProxyTarget: (payload, options) => new Promise((resolve, reject) => pending.push({ payload, options, resolve, reject })) },
    '@/api/request': errors,
    '@/composables/useRequestState': state,
    '@/utils/async': { errorMessage: error => error.message },
  })
  const scope = vue.effectScope()
  const hook = scope.run(() => module.useProxyTargetTest(() => stale++))
  return { pending, scope, hook, errors, stale: () => stale }
}

test('proxy target batching bounds concurrency, cancels queued work and ignores late responses', async () => {
  const app = proxyHarness()
  try {
    const task = app.hook.start(Array.from({ length: 5 }, (_, i) => ({ id: `proxy-${i}`, name: `Proxy ${i}` })), 'Example', 7)
    assert.equal(app.pending.length, 2)
    for (const call of app.pending) call.resolve({ proxyName: 'Done', result: { kind: 'http', status: 200, latencyMs: 2, exitIp: null } })
    await tick()
    assert.equal(app.pending.length, 4)
    app.hook.cancel()
    assert.ok(app.pending.slice(2).every(call => call.options.signal.aborted))
    for (const call of app.pending.slice(2)) call.resolve({ proxyName: 'Late', result: { kind: 'http', status: 200, latencyMs: 2, exitIp: null } })
    await task
    assert.equal(app.pending.length, 4)
    assert.equal(app.hook.byProxyId.value.get('proxy-2').result, null)
    assert.equal(app.hook.running.value, false)
  }
  finally { app.scope.stop() }
})
