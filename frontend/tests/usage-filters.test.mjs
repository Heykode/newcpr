/* eslint-disable test/no-import-node-test -- Node regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'

const require = createRequire(import.meta.url)
function harness() {
  const modules = new Map()
  const calls = []
  const route = vue.reactive({ query: {} })
  const router = { replace: async ({ query }) => {
    route.query = query
  } }
  const api = Object.fromEntries([
    'getUsageRecords',
    'getUsageRecordSummary',
    'getUsageHealth',
    'getUsagePerformance',
    'getUsageCost',
    'getUsageRecordInsightsDiagnostics',
    'getOpsErrors',
  ].map(name => [name, (query, options) => new Promise((resolve, reject) => calls.push({ name, query, ...options, resolve, reject }))]))
  function load(filename) {
    if (modules.has(filename.href))
      return modules.get(filename.href)
    const exports = {}
    modules.set(filename.href, exports)
    const { outputText } = ts.transpileModule(readFileSync(filename, 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
    })
    runInNewContext(outputText, {
      exports,
      AbortController,
      require(name) {
        if (name === '@/api/request')
          return { ApiError: class ApiError extends Error {} }
        if (name === '@/api')
          return api
        if (name === 'vue')
          return { ...vue, onMounted: () => {} }
        if (name === 'vue-router')
          return { useRoute: () => route, useRouter: () => router }
        if (name === '@vueuse/core')
          return { useStorage: (_, initial) => vue.shallowRef(initial), watchDebounced: (source, fn) => vue.watch(source, fn, { flush: 'post' }) }
        if (name === '@/utils/async')
          return { withMinimumDuration: action => action(), errorMessage: error => error.message }
        if (name.startsWith('@/') || name.startsWith('.')) {
          return load(name.startsWith('@/')
            ? new URL(`../src/${name.slice(2)}.ts`, import.meta.url)
            : new URL(`${name}.ts`, filename))
        }
        return require(name)
      },
    }, { filename: filename.pathname })
    return exports
  }
  const utils = load(new URL('../src/views/usage/utils/filters.ts', import.meta.url))
  const table = load(new URL('../src/views/usage/composables/useUsageRecordsTable.ts', import.meta.url))
  const filters = load(new URL('../src/views/usage/composables/useUsageFilters.ts', import.meta.url))
  return { utils, table, filters, calls, route }
}
async function flush() {
  await vue.nextTick()
  await Promise.resolve()
  await vue.nextTick()
}
const range = { startTime: '2026-09-01T00:00:00Z', endTime: '2026-09-02T00:00:00Z' }

test('local tokenization is an upstream-only filter, including restored queries', () => {
  const { utils } = harness()
  const draft = utils.readUsageFilterDraft({ upstreamTransport: 'local_tokenizer' })
  assert.equal(utils.usageFilterError(draft), '')
  assert.equal(utils.usageFilterParams(draft).upstreamTransport, 'local_tokenizer')
  assert.notEqual(utils.usageFilterError({ clientTransport: 'local_tokenizer' }), '')
})

test('manual refresh keeps the visible page and only advances the range after success', async (t) => {
  const { table, calls } = harness()
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  let clock = 0
  const state = scope.run(() => table.useUsageRecordsTable({
    timeRangeParams: vue.ref(range),
    latestTimeRangeParams: () => ({ ...range, endTime: `2026-09-02T00:00:0${++clock}Z` }),
    active: vue.ref(true),
  }))
  state.handlePageChange(2)
  const page = { items: [{ id: 'old' }], currentPage: 2, pageSize: 10, total: 42 }
  calls[0].resolve(page)
  await flush()
  const failed = state.refreshUsageRecords()
  assert.equal(calls[1].query.currentPage, 2)
  assert.equal(state.records.value[0].id, 'old')
  assert.equal(state.loading.value, false)
  calls[1].reject(new Error('offline'))
  await failed
  const stale = state.refreshUsageRecords()
  state.handlePageChange(3)
  assert.equal(calls[3].query.endTime, calls[0].query.endTime)
  calls[3].resolve({ ...page, currentPage: 3 })
  calls[2].resolve(page)
  await stale
  await flush()
  assert.equal(state.currentPage.value, 3)
  const pending = state.refreshUsageRecords()
  calls[4].resolve({ ...page, currentPage: 3, items: [{ id: 'new' }] })
  await pending
  assert.equal(state.records.value[0].id, 'new')
  state.handlePageChange(4)
  assert.equal(calls[5].query.endTime, calls[4].query.endTime)
  assert.notEqual(calls[5].query.endTime, calls[0].query.endTime)
  calls[5].resolve({ ...page, currentPage: 4 })
  await flush()
})

test('detail refresh does not move the range of diagnostic pages or metric switches', async (t) => {
  const { table, calls } = harness()
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  let latest = range
  const state = scope.run(() => table.useUsageRecordsTable({
    timeRangeParams: vue.ref(range),
    latestTimeRangeParams: () => latest,
    active: vue.ref(true),
    filters: vue.ref({ accountIds: 'acct-a' }),
  }))
  const page = { currentPage: 1, pageSize: 10, total: 1, items: [] }
  const initial = state.loadUsageRecords()
  for (const call of calls)
    call.resolve(page)
  await initial
  state.diagnosticDimension.value = 'keyModel'
  await flush()
  calls.at(-1).resolve({ ...page, hasMore: true })
  await flush()
  latest = { startTime: range.endTime, endTime: '2026-09-02T01:00:00Z' }
  const refresh = state.refreshUsageRecords()
  assert.equal(calls.at(-1).name, 'getUsageRecords')
  assert.equal(calls.at(-1).query.startTime, latest.startTime)
  calls.at(-1).resolve(page)
  await refresh
  const start = calls.length
  state.handleDiagnosticPageChange(2)
  state.costMetric.value = 'savings'
  state.performanceMetric.value = 'firstToken'
  await flush()
  assert.equal(calls[start].query.currentPage, 2)
  assert.equal(calls.length, start + 3)
  for (const call of calls.slice(start)) {
    assert.equal(call.query.startTime, range.startTime)
    assert.equal(call.query.endTime, range.endTime)
    assert.equal(call.query.accountIds, 'acct-a')
    call.resolve(page)
  }
  await flush()
})

test('one shared filter panel precedes unchanged insights and list-only status stays in details', () => {
  const page = readFileSync(new URL('../src/views/usage/index.vue', import.meta.url), 'utf8')
  assert.equal(page.match(/<UsageQueryFilters\b/g)?.length, 1)
  assert.ok(page.indexOf('<UsageQueryFilters') < page.indexOf('<UsageSummaryCards'))
  assert.ok(page.indexOf('<UsageSummaryCards') < page.indexOf('<UsageInsightsGrid'))
  assert.ok(page.indexOf('v-model="recordStatus"') > page.indexOf('t(\'usage.page.requestDetails\')'))
  assert.match(page, /:errors="recordView === 'errors'" :error="filterError"/)
  assert.ok(!page.includes('v-model="timeRange"'))
})

test('shared filter validation rejects bad ranges and hides credentials and view-only keys', () => {
  const { utils } = harness()
  const { usageFilterParams, usageFilterError, readUsageFilterDraft } = utils
  assert.ok(usageFilterError({ minLatencyMs: '2', maxLatencyMs: '1' }))
  assert.ok(usageFilterError({ minLatencyMs: 'Infinity' }))
  assert.ok(usageFilterError({ clientStatusCode: '600' }))
  assert.ok(usageFilterError({ minFirstTokenMs: '1e2' }))
  assert.ok(usageFilterError({ upstreamMode: 'guess' }))
  assert.ok(usageFilterError({ accountIds: Array.from({ length: 51 }, (_, i) => `${i}`).join(',') }))
  assert.ok(usageFilterError({ startTime: range.startTime }))
  const startTime = '2020-01-01T00:00:00Z'
  assert.equal(usageFilterError({ startTime, endTime: '2021-01-01T00:00:00Z' }), '')
  assert.match(usageFilterError({ startTime, endTime: '2021-01-01T00:00:01Z' }), /366/)
  assert.match(usageFilterError({ startTime: '2020-11-01T00:00:00-07:00', endTime: '2021-11-02T00:00:00-08:00' }), /366/)
  assert.ok(usageFilterError({ startTime: '2999-01-01T00:00:00Z', endTime: '2999-01-02T00:00:00Z' }))
  const draft = readUsageFilterDraft({ accountIds: 'a,b', search: 'sk_fake-secret-value', view: 'errors', timeRange: '7d', password: 'ignored', clientStatusCode: ['400', '500'] })
  assert.equal(draft.search, 'sk_fake-se')
  assert.equal(draft.password, undefined)
  assert.equal(draft.clientStatusCode, undefined)
  const params = usageFilterParams({ ...draft, clientStatusCode: '502', errorCode: 'blocked' })
  assert.equal(params.clientStatusCode, 502)
  assert.equal(params.view, undefined)
  assert.equal(params.errorCode, undefined)
  assert.equal(usageFilterParams({ errorCode: 'blocked' }, true).errorCode, 'blocked')
})

test('opaque response IDs retain their original length through filters and URL restore', () => {
  const { utils } = harness()
  const responseId = `resp_${'x'.repeat(4096)}\0tail`
  const restored = utils.readUsageFilterDraft({ responseId })
  assert.equal(utils.usageFilterError(restored), '')
  assert.equal(restored.responseId, responseId)
  assert.equal(utils.usageFilterParams(restored).responseId, responseId)
  assert.ok(utils.usageFilterError({ requestedModel: 'x'.repeat(257) }))
})

test('URL restore/back and invalid drafts retain the last valid API filters', async () => {
  const { filters, route } = harness()
  route.query = { accountIds: 'account-old', view: 'errors', search: 'sk_fake-secret-value' }
  const scope = vue.effectScope()
  const state = scope.run(() => filters.useUsageFilters())
  try {
    await flush()
    assert.equal(route.query.search, 'sk_fake-se')
    assert.equal(state.filters.value.accountIds, 'account-old')
    state.draft.value = { ...state.draft.value, minLatencyMs: '-1' }
    await flush()
    assert.ok(state.error.value)
    assert.equal(state.filters.value.minLatencyMs, undefined)
    state.draft.value = { accountIds: 'account-new', clientStatusCode: '502' }
    await flush()
    assert.equal(route.query.clientStatusCode, '502')
    route.query = { accountIds: 'account-old', view: 'errors' }
    await flush()
    assert.equal(state.draft.value.accountIds, 'account-old')
    assert.equal(state.filters.value.clientStatusCode, undefined)
  }
  finally {
    scope.stop()
  }
})

test('table/summary/overview/diagnostics use one frozen range and filter snapshot', async () => {
  const { table, calls } = harness()
  const scope = vue.effectScope()
  let clock = 0
  const filters = vue.ref({ accountIds: 'acct-a', search: 'literal_%', upstreamMode: 'excel' })
  const state = scope.run(() => table.useUsageRecordsTable({
    timeRangeParams: vue.ref(range),
    latestTimeRangeParams: () => ({ ...range, endTime: `2026-09-02T00:00:0${++clock}Z` }),
    active: vue.ref(true),
    filters,
  }))
  try {
    const pending = state.loadUsageRecords()
    assert.equal(calls.length, 6)
    assert.equal(new Set(calls.map(call => call.query.endTime)).size, 1)
    for (const call of calls) {
      assert.equal(call.query.accountIds, 'acct-a')
      assert.equal(call.query.search, 'literal_%')
      assert.equal(call.query.upstreamMode, 'excel')
      call.resolve(call.name === 'getUsageRecords'
        ? { items: [{ id: 'old' }], currentPage: 1, pageSize: 10, total: 1 }
        : { dimension: 'model', currentPage: 1, items: [], hasMore: false })
    }
    await pending
    state.handlePageChange(2)
    const stale = calls.at(-1)
    assert.equal(stale.query.endTime, calls[0].query.endTime)
    filters.value = { accountIds: 'acct-b', clientStatusCode: 200 }
    assert.equal(stale.signal.aborted, true)
    assert.equal(state.records.value.length, 0)
    await flush()
    const fresh = calls.slice(7)
    assert.equal(fresh.length, 6)
    assert.equal(new Set(fresh.map(call => call.query.endTime)).size, 1)
    for (const call of fresh) {
      assert.equal(call.query.accountIds, 'acct-b')
      assert.equal(call.query.search, undefined)
      call.resolve(call.name === 'getUsageRecords'
        ? { items: [{ id: 'new' }], currentPage: 1, pageSize: 10, total: 1 }
        : { dimension: 'model', currentPage: 1, items: [], hasMore: false })
    }
    await flush()
    stale.resolve({ items: [{ id: 'stale' }], currentPage: 2, pageSize: 10, total: 1 })
    await flush()
    assert.equal(state.records.value[0].id, 'new')
    assert.equal(state.currentPage.value, 1)
  }
  finally {
    scope.stop()
  }
})
