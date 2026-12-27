/* eslint-disable test/no-import-node-test -- this regression uses Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { useStorage } from '@vueuse/core'
import ts from 'typescript'
import * as vue from 'vue'
import { createTestRequire as createRequire } from './helpers/i18n.mjs'

const require = createRequire(import.meta.url)

// Exercise the real composable and installed VueUse timer without a DOM or
// another test framework. Only the network and component lifecycle are isolated.
function loadModule(filename, dependencies, globals = {}) {
  const exports = {}
  const { outputText } = ts.transpileModule(readFileSync(filename, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, {
    exports,
    require: name => dependencies[name] ?? require(name),
    ...globals,
  }, { filename: String(filename) })
  return exports
}

function flushRequests() {
  return new Promise(resolve => setImmediate(resolve))
}

function accountResponse({ version = 1, page = 1, pageSize = 100, total = 1 } = {}) {
  return {
    items: [{
      id: 'acct_test',
      status: 'normal',
      quota: { modelRateLimits: [] },
      healthTimeline: [{ requestCount: version }],
      scheduling: { inFlight: version },
    }],
    page: { page, pageSize, total, totalPages: Math.ceil(total / pageSize) },
    summary: { total, normal: total, quotaExhausted: 0, rateLimited: 0, disabled: 0, error: 0 },
  }
}

function createHarness(t) {
  const timers = new Map()
  const timeouts = new Map()
  const mounted = []
  let nextTimer = 1
  const browser = {
    window: {},
    document: {},
    setInterval: (callback, delay) => {
      const id = nextTimer++
      timers.set(id, { callback, delay })
      return id
    },
    clearInterval: id => timers.delete(id),
    setTimeout: (callback, delay) => {
      const id = nextTimer++
      timeouts.set(id, { callback, delay })
      return id
    },
    clearTimeout: id => timeouts.delete(id),
  }
  const shared = createRequire(require.resolve('@vueuse/core')).resolve('@vueuse/shared')
  const vueUse = loadModule(shared, { vue }, browser)
  const asyncUtils = loadModule(new URL('../src/utils/async.ts', import.meta.url), {})
  const requestState = loadModule(new URL('../src/composables/useRequestState.ts', import.meta.url), {
    vue,
    '@/api/request': { ApiError: class extends Error {} },
    '@/utils/async': asyncUtils,
  }, { AbortController })
  const pagedQuery = loadModule(new URL('../src/composables/usePagedQuery.ts', import.meta.url), {
    vue,
    './useRequestState': requestState,
    './useTablePageSize': loadModule(new URL('../src/composables/useTablePageSize.ts', import.meta.url), {
      '@vueuse/core': { useStorage },
    }),
  })
  const requests = []
  const errors = []
  const tableSort = loadModule(new URL('../src/composables/useTableSort.ts', import.meta.url), {
    vue,
    '@vueuse/core': { useStorage },
  })
  const columns = loadModule(new URL('../src/components/base/BaseTable/columns.ts', import.meta.url), {})
  const constants = loadModule(new URL('../src/views/accounts/constants.ts', import.meta.url), {
    '@/components/base/BaseTable/columns': columns,
  })
  const usage = loadModule(new URL('../src/views/accounts/components/AccountUsageWindow/presenter.ts', import.meta.url), {
    '../../constants': constants,
    '@/utils/number': loadModule(new URL('../src/utils/number.ts', import.meta.url), {}),
    '@/utils/object': loadModule(new URL('../src/utils/object.ts', import.meta.url), {}),
  })
  const visibility = vue.shallowRef('visible')
  const accounts = loadModule(new URL('../src/views/accounts/composables/useAccountsQuery.ts', import.meta.url), {
    'vue': { ...vue, onMounted: callback => mounted.push(callback) },
    '@vueuse/core': { ...vueUse, useDocumentVisibility: () => visibility },
    '@/api': {
      getAccounts: (params, options) => new Promise((resolve, reject) => requests.push({ params, options, resolve, reject })),
    },
    '@/components/base/BaseToast': { toast: { error: message => errors.push(message) } },
    '@/composables/usePagedQuery': pagedQuery,
    '@/composables/useTableSort': tableSort,
    '../constants': constants,
    '../components/AccountUsageWindow/presenter': usage,
    '@/utils/async': asyncUtils,
  }, browser)
  const scope = vue.effectScope()
  t.after(() => {
    scope.stop()
    assert.equal(timers.size, 0, 'leaving the account page must dispose the timer')
  })
  const query = scope.run(() => accounts.useAccountsQuery())
  assert.equal(mounted.length, 1)
  assert.equal(vue.isRef(query.refreshing), true)
  assert.equal(vue.isReadonly(query.refreshing), true, 'refreshing is derived from pending requests')
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.equal(requests.length, 0, 'the timer must not duplicate the initial load')

  function timer() {
    assert.equal(timers.size, 1, 'the automatic refresh timer must actually start')
    const active = [...timers.values()][0]
    assert.equal(active.delay, 10_000)
    return active
  }
  const initialTimer = timer()

  return {
    query,
    visibility,
    scope,
    requests,
    errors,
    timers,
    timeouts,
    mount: () => mounted[0](),
    tick: () => {
      assert.equal(timer(), initialTimer, 'refreshing must not restart or add a timer')
      return initialTimer.callback()
    },
    flushSearch: async () => {
      await vue.nextTick()
      assert.equal(timeouts.size, 1)
      const [id, timeout] = [...timeouts.entries()][0]
      assert.equal(timeout.delay, 250)
      timeouts.delete(id)
      timeout.callback()
      await flushRequests()
    },
    settle: async (result = accountResponse()) => {
      requests.at(-1).resolve(result)
      await flushRequests()
    },
  }
}

async function mountLoaded(harness, result = accountResponse()) {
  harness.mount()
  assert.equal(harness.requests.length, 1)
  assert.equal(harness.query.refreshing.value, true)
  assert.equal(harness.query.loading.value, true)
  await harness.settle(result)
  assert.equal(harness.query.refreshing.value, false)
  assert.equal(harness.query.loading.value, false)
}

test('group expiry and local tokens without upstream usage trigger a silent reload', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  const groupDeniedUntil = new Date(Date.now() + 30_000).toISOString()
  initial.items[0].quota.windows = [{ groupDeniedUntil }, { groupDeniedUntil }]
  await mountLoaded(h, initial)
  assert.equal(h.timeouts.size, 1)
  const timer = [...h.timeouts.values()][0]
  assert.ok(timer.delay > 0 && timer.delay <= 30_100)
  timer.callback()
  assert.equal(h.requests.length, 2)
  assert.equal(h.query.loading.value, false)
  const next = accountResponse()
  next.items[0].quota.windows = [{
    usedPercent: 0,
    resetAt: new Date(Date.now() - 1000).toISOString(),
    localUsage: { totalTokens: 12, totalTokensDisplay: '12' },
  }]
  await h.settle(next)
  assert.equal(h.timeouts.size, 0)
  h.visibility.value = 'hidden'
  await vue.nextTick()
  h.visibility.value = 'visible'
  await vue.nextTick()
  assert.equal(h.requests.length, 3)
  await h.settle()
})

test('failed pagination restores the last accepted page and size with its rows', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse({ page: 2, total: 100 })
  await mountLoaded(h, initial)
  for (const change of [() => h.query.handlePageChange(3), () => h.query.handlePageSizeChange(50)]) {
    change()
    assert.equal(h.query.accounts.value, initial.items)
    h.requests.at(-1).reject(new Error('page unavailable'))
    await flushRequests()
    assertResult(h.query, initial)
  }
})

test('an older pagination failure cannot roll back a newer page or a filter reset', async (t) => {
  const h = createHarness(t)
  await mountLoaded(h, accountResponse({ total: 100 }))
  h.query.handlePageChange(2)
  const old = h.requests.at(-1)
  h.query.handlePageChange(3)
  const accepted = accountResponse({ page: 3, total: 100 })
  await h.settle(accepted)
  old.reject(new Error('stale page failure'))
  await flushRequests()
  assertResult(h.query, accepted)
  h.query.searchQuery.value = 'new filter'
  await h.flushSearch()
  assert.equal(h.query.accounts.value.length, 0)
  assert.equal(h.query.page.value, 1)
  h.requests.at(-1).reject(new Error('filter unavailable'))
  await flushRequests()
  assert.equal(h.query.accounts.value.length, 0)
  assert.equal(h.query.totalAccounts.value, 0)
  assert.equal(h.query.page.value, 1)
})

function assertResult(query, result) {
  assert.equal(query.accounts.value, result.items, 'rows must come from the accepted response')
  assert.equal(query.accountSummary.value, result.summary, 'summary must come from the same response')
  assert.equal(query.totalAccounts.value, result.page.total)
  assert.deepEqual({ ...query.accountPagination.value }, {
    currentPage: result.page.page,
    pageSize: result.page.pageSize,
    total: result.page.total,
  })
}

test('the existing 10-second refresh updates the global Codex quality count with the rows', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse({ total: 20 })
  initial.summary.codexQualityNormal = 17
  await mountLoaded(h, initial)
  assert.equal(h.query.accountSummary.value.codexQualityNormal, 17)
  const refresh = h.tick()
  const recovered = accountResponse({ version: 2, total: 20 })
  recovered.summary.codexQualityNormal = 18
  await h.settle(recovered)
  await refresh
  assertResult(h.query, recovered)
  assert.equal(h.query.accountSummary.value.codexQualityNormal, 18)
  const failed = h.tick()
  h.requests.at(-1).reject(new Error('temporary read failure'))
  await failed
  assertResult(h.query, recovered)
})

test('initial and ordinary list loads block manual and automatic refresh until settled', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  h.mount()
  assert.equal(requests.length, 1)
  assert.equal(requests[0].params.sortBy, 'addedAt')
  assert.equal(requests[0].params.sortDirection, 'desc', 'the default lists new accounts first')
  assert.equal(requests[0].params.pageSize, 100, 'the account list initially requests 100 rows')
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, true)

  for (let tick = 0; tick < 3; tick += 1) {
    await h.tick()
    assert.equal(await query.refreshAccounts(), false)
    assert.equal(requests.length, 1, 'a slow initial load must remain the only request')
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, true)
  }
  const initial = accountResponse()
  await h.settle(initial)
  assertResult(query, initial)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)

  const load = query.loadAccounts()
  assert.equal(requests.length, 2)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, true)
  await h.tick()
  assert.equal(await query.refreshAccounts(), false)
  assert.equal(requests.length, 2, 'ordinary list loads also block refresh')
  const updated = accountResponse({ version: 2, total: 2 })
  await h.settle(updated)
  assert.equal(await load, true)
  assertResult(query, updated)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [])
})

test('retired State collection never accelerates the existing list timer', async (t) => {
  const h = createHarness(t)
  const result = accountResponse()
  Object.assign(result.items[0], {
    enabled: true,
    turnStateInjectionEnabled: true,
    turnState: { enabled: true, models: [{ refreshStatus: 'queued' }] },
  })
  await mountLoaded(h, result)
  const delay = () => {
    assert.equal(h.timers.size, 1)
    return [...h.timers.values()][0].delay
  }
  assert.equal(delay(), 10_000)
  const activeTimer = [...h.timers.values()][0]
  const refresh = activeTimer.callback()
  assert.equal(h.requests.length, 2)
  await activeTimer.callback()
  assert.equal(h.requests.length, 2, 'fast refresh must not overlap')
  const updated = structuredClone(result)
  updated.items[0].turnState.models[0].refreshStatus = 'ready'
  await h.settle(updated)
  await refresh
  assert.equal(delay(), 10_000)
  for (const changes of [
    { enabled: false },
    { status: 'error' },
    { turnStateInjectionEnabled: false },
    { turnState: { ...result.items[0].turnState, enabled: false } },
  ]) {
    const request = h.query.refreshAccounts()
    await h.settle({ ...result, items: [{ ...result.items[0], ...changes }] })
    await request
    assert.equal(delay(), 10_000)
  }
})

test('manual and automatic refresh share one timer and never overlap or queue repeated clicks', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  const initial = accountResponse()
  await mountLoaded(h, initial)

  const manual = query.refreshAccounts()
  assert.equal(typeof manual.then, 'function', 'manual refresh returns an awaitable result')
  assert.equal(query.manualRefreshing.value, true)
  assert.equal(requests.length, 2)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false, 'manual refresh keeps the current table visible')
  assertResult(query, initial)

  const repeated = [query.refreshAccounts(), query.refreshAccounts(), query.refreshAccounts()]
  assert.deepEqual(await Promise.all(repeated), [false, false, false])
  for (let tick = 0; tick < 3; tick += 1) {
    await h.tick()
    assert.equal(requests.length, 2)
  }
  const manualResult = accountResponse({ version: 2, total: 2 })
  await h.settle(manualResult)
  assert.equal(await manual, true)
  assertResult(query, manualResult)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.equal(requests.length, 2, 'skipped clicks must not queue a later request')

  const automatic = h.tick()
  assert.equal(requests.length, 3)
  assert.equal(query.manualRefreshing.value, false, 'polling should not animate the manual button')
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false, 'background refresh must not blank the table')
  assertResult(query, manualResult)
  for (let tick = 0; tick < 3; tick += 1) {
    await h.tick()
    assert.equal(await query.refreshAccounts(), false)
    assert.equal(requests.length, 3, 'slow background refresh blocks timer ticks and clicks')
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)
  }
  const automaticResult = accountResponse({ version: 3, total: 3 })
  await h.settle(automaticResult)
  await automatic
  assertResult(query, automaticResult)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.equal(requests.length, 3)

  const nextManual = query.refreshAccounts()
  assert.equal(requests.length, 4, 'a click after background completion starts a new request')
  assert.equal(query.loading.value, false)
  await h.settle()
  assert.equal(await nextManual, true)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [])
})

test('both refresh paths preserve current paging, all filters and sort, updating rows and summary together', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  await mountLoaded(h)

  query.searchQuery.value = 'account + & / ? #'
  await h.flushSearch()
  await h.settle()
  for (const [filter, value] of [
    [query.providerQuery, 'openai'],
    [query.statusQuery, 'normal'],
    [query.groupQuery, 'group-test'],
    [query.planTypeQuery, 'openai:team'],
  ]) {
    filter.value = value
    await vue.nextTick()
    await h.settle()
  }
  query.handlePageSizeChange(50)
  await h.settle(accountResponse({ pageSize: 50, total: 125 }))
  const sort = { name: 'asc' }
  query.sort.value = sort
  await h.settle(accountResponse({ pageSize: 50, total: 125 }))
  query.handlePageChange(3)
  let accepted = accountResponse({ page: 3, pageSize: 50, total: 125 })
  await h.settle(accepted)

  const expectedParams = {
    page: 3,
    pageSize: 50,
    search: 'account + & / ? #',
    provider: 'openai',
    status: 'normal',
    groupId: 'group-test',
    planType: 'openai:team',
    sortBy: 'name',
    sortDirection: 'asc',
  }
  const observed = []
  h.scope.run(() => vue.watch(
    () => [query.accounts.value, query.accountSummary.value, query.totalAccounts.value],
    value => observed.push(value),
  ))

  for (const mode of ['manual', 'automatic']) {
    const before = requests.length
    const refresh = mode === 'manual' ? query.refreshAccounts() : h.tick()
    assert.equal(requests.length, before + 1)
    assert.deepEqual({ ...requests.at(-1).params }, expectedParams)
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)
    assertResult(query, accepted)
    assert.equal(query.sort.value, sort)
    assert.equal(query.searchQuery.value, expectedParams.search)
    assert.equal(query.providerQuery.value, expectedParams.provider)
    assert.equal(query.statusQuery.value, expectedParams.status)
    assert.equal(query.groupQuery.value, expectedParams.groupId)
    assert.equal(query.planTypeQuery.value, expectedParams.planType)
    const result = accountResponse({
      version: mode === 'manual' ? 2 : 3,
      page: 3,
      pageSize: 50,
      total: mode === 'manual' ? 126 : 127,
    })
    observed.length = 0
    await h.settle(result)
    const success = await refresh
    if (mode === 'manual')
      assert.equal(success, true)
    assertResult(query, result)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
    assert.equal(observed.length, 1, 'render observers receive one coherent refresh')
    assert.equal(observed[0][0], result.items)
    assert.equal(observed[0][1], result.summary)
    assert.equal(observed[0][2], result.page.total)
    accepted = result
  }
  assert.deepEqual(h.errors, [])
})

for (const reload of ['diagnostic', 'silent load']) {
  test(`${reload} participates in pending tracking without showing loading or error toasts`, async (t) => {
    const h = createHarness(t)
    const { query, requests } = h
    const initial = accountResponse()
    await mountLoaded(h, initial)

    const refresh = reload === 'diagnostic'
      ? query.refreshAccountsSilently()
      : query.loadAccounts({ silent: true })
    assert.equal(requests.length, 2)
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)
    await h.tick()
    assert.equal(await query.refreshAccounts(), false)
    assert.equal(requests.length, 2)
    requests.at(-1).reject(new Error('silent reload failed'))
    assert.equal(await refresh, false)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
    assertResult(query, initial)
    assert.deepEqual(h.errors, [])

    const retry = query.refreshAccounts()
    assert.equal(requests.length, 3)
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)
    const recovered = accountResponse({ version: 2, total: 2 })
    await h.settle(recovered)
    assert.equal(await retry, true)
    assertResult(query, recovered)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
  })
}

for (const firstToFinish of ['older', 'newer']) {
  test(`refreshing tracks every pending list request when the ${firstToFinish} diagnostic reload finishes first`, async (t) => {
    const h = createHarness(t)
    const { query, requests } = h
    const initial = accountResponse()
    await mountLoaded(h, initial)

    const older = query.refreshAccountsSilently()
    const newer = query.refreshAccountsSilently()
    assert.equal(requests.length, 3, 'diagnostic reloads retain their existing execute behavior')
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)
    const latest = accountResponse({ version: 3, total: 3 })
    const finishOlder = async () => {
      requests[1].resolve(accountResponse({ version: 2, total: 2 }))
      assert.equal(await older, false, 'an older response must not overwrite the current query')
    }
    const finishNewer = async () => {
      requests[2].resolve(latest)
      assert.equal(await newer, true)
    }
    await (firstToFinish === 'older' ? finishOlder() : finishNewer())
    assert.equal(query.refreshing.value, true, 'one completed request must not clear another pending request')
    assert.equal(query.loading.value, false)
    assertResult(query, firstToFinish === 'older' ? initial : latest)
    await h.tick()
    assert.equal(await query.refreshAccounts(), false)
    assert.equal(requests.length, 3)

    await (firstToFinish === 'older' ? finishNewer() : finishOlder())
    assertResult(query, latest)
    assert.equal(query.refreshing.value, false)
    const manual = query.refreshAccounts()
    assert.equal(requests.length, 4)
    assert.equal(query.loading.value, false)
    await h.settle()
    assert.equal(await manual, true)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
    assert.deepEqual(h.errors, [])
  })
}

test('manual refresh failure keeps data and delegates notifications to the shared API', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  const initial = accountResponse()
  await mountLoaded(h, initial)

  const failed = query.refreshAccounts()
  assert.equal(requests[1].options.silent, undefined, 'manual errors remain visible to the shared API notifier')
  assert.ok(requests[1].options.signal instanceof AbortSignal)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false)
  assert.equal(await query.refreshAccounts(), false)
  requests[1].reject(new Error('manual refresh failed'))
  assert.equal(await failed, false)
  assert.deepEqual(h.errors, [], 'the list must not duplicate the shared API error notification')
  assertResult(query, initial)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)

  const retry = query.refreshAccounts()
  assert.equal(requests.length, 3)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false)
  await h.tick()
  assert.equal(await query.refreshAccounts(), false)
  assert.equal(requests.length, 3)
  const recovered = accountResponse({ version: 2, total: 2 })
  await h.settle(recovered)
  assert.equal(await retry, true)
  assertResult(query, recovered)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [], 'retry success must not report another error')
})

test('automatic refresh failure stays silent and the same timer recovers on its next tick', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  const initial = accountResponse()
  await mountLoaded(h, initial)

  const failed = h.tick()
  assert.equal(requests[1].options.silent, true, 'automatic errors stay silent in the shared API notifier')
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false)
  await h.tick()
  assert.equal(await query.refreshAccounts(), false)
  assert.equal(requests.length, 2)
  requests[1].reject(new Error('automatic refresh failed'))
  await failed
  await flushRequests()
  assert.deepEqual(h.errors, [])
  assertResult(query, initial)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)

  const retry = h.tick()
  assert.equal(requests.length, 3)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, false)
  const recovered = accountResponse({ version: 2, total: 2 })
  await h.settle(recovered)
  await retry
  assertResult(query, recovered)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [])
})

for (const outcome of ['success', 'error']) {
  test(`scope disposal stops the timer and ignores a pending manual refresh ${outcome}`, async (t) => {
    const h = createHarness(t)
    const { query, requests } = h
    const initial = accountResponse()
    await mountLoaded(h, initial)
    const manual = query.refreshAccounts()
    assert.equal(requests.length, 2)
    assert.equal(query.refreshing.value, true)
    assert.equal(query.loading.value, false)

    h.scope.stop()
    assert.equal(h.timers.size, 0)
    assert.equal(query.loading.value, false)
    assertResult(query, initial)
    if (outcome === 'success')
      requests[1].resolve(accountResponse({ version: 9, total: 90, page: 2, pageSize: 50 }))
    else
      requests[1].reject(new Error('request failed after leaving the page'))
    assert.equal(await manual, false)
    await flushRequests()
    assertResult(query, initial)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
    assert.equal(h.timers.size, 0, 'settling the request must not restart the timer')
    assert.equal(requests.length, 2)
    assert.deepEqual(h.errors, [], 'disposed requests must not emit an error toast')
  })
}

test('sorting can ascend, descend or clear while refresh preserves the selected order', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  await mountLoaded(h)

  for (const sort of [{ addedAt: 'asc' }, { addedAt: 'desc' }, {}]) {
    query.page.value = 3
    query.sort.value = sort
    assert.equal(query.page.value, 1)
    assert.deepEqual(Object.entries(query.sort.value), Object.entries(sort), 'the table must be able to leave descending order')
    assert.equal(requests.at(-1).params.sortDirection, sort.addedAt ?? 'desc')
    assert.equal(query.refreshing.value, true)
    await h.settle()

    const manual = query.refreshAccounts()
    assert.equal(requests.at(-1).params.sortBy, 'addedAt')
    assert.equal(requests.at(-1).params.sortDirection, sort.addedAt ?? 'desc')
    assert.deepEqual(Object.entries(query.sort.value), Object.entries(sort), 'refresh must not force a cleared UI sort back to descending')
    await h.settle()
    assert.equal(await manual, true)
    assert.equal(query.refreshing.value, false)
    assert.equal(query.loading.value, false)
  }
  assert.deepEqual(h.errors, [])
})

test('complete quota rows replace only their own row without another list request', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse({ total: 2 })
  const other = { ...initial.items[0], id: 'acct_other' }
  initial.items.push(other)
  await mountLoaded(h, initial)
  const updated = { ...initial.items[0], quota: { refreshed: true }, updatedAt: 'new' }
  assert.equal(await h.query.replaceAccount(updated, { authoritative: true, previous: initial.items[0] }), true)
  assert.equal(h.requests.length, 1)
  assert.equal(h.query.accounts.value[0], updated)
  assert.equal(h.query.accounts.value[1], other)
  assert.equal(h.query.accountSummary.value, initial.summary)
  assert.equal(h.query.totalAccounts.value, 2)
  assert.equal(h.query.loading.value, false)
  assert.deepEqual(initial.items[0].quota, { modelRateLimits: [] }, 'do not mutate the prior response')
})

test('a complete row invalidates an older refresh without letting its stale response overwrite the row', async (t) => {
  const h = createHarness(t)
  await mountLoaded(h)
  const older = h.query.refreshAccountsSilently()
  const pending = h.requests.at(-1)
  const updated = { ...h.query.accounts.value[0], quota: { refreshed: true } }
  await h.query.replaceAccount(updated, { authoritative: true, previous: h.query.accounts.value[0] })
  assert.equal(h.requests.length, 2)
  assert.equal(pending.options.signal.aborted, true)
  pending.resolve(accountResponse({ version: 99 }))
  assert.equal(await older, false)
  assert.equal(h.query.accounts.value[0], updated)
  assert.equal(h.query.refreshing.value, false)
})

test('complete rows silently reconcile changed status, groups, identity or ordering', async (t) => {
  for (const scenario of ['status', 'groups', 'identity', 'sort', 'absent']) {
    const h = createHarness(t)
    const initial = accountResponse()
    initial.items[0].groups = [{ id: 'grp_before' }]
    await mountLoaded(h, initial)
    if (scenario === 'sort') {
      h.query.sort.value = { name: 'asc', usage: 'desc' }
      await h.settle(initial)
    }
    const updated = { ...initial.items[0] }
    if (scenario === 'status')
      updated.status = 'disabled'
    if (scenario === 'groups')
      updated.groups = [{ id: 'grp_after' }]
    if (scenario === 'identity')
      updated.email = 'changed@example.com'
    if (scenario === 'absent')
      updated.id = 'acct_other_page'
    const before = h.requests.length
    const replacement = h.query.replaceAccount(updated, { authoritative: true, previous: initial.items[0] })
    assert.equal(h.requests.length, before + 1, scenario)
    assert.equal(h.requests.at(-1).options.silent, true)
    assert.equal(h.query.loading.value, false)
    assertResult(h.query, initial)
    const accepted = accountResponse({ version: 2 })
    await h.settle(accepted)
    assert.equal(await replacement, scenario !== 'absent')
    assertResult(h.query, accepted)
  }
})

test('pending filter changes cannot accept a complete row into an old query snapshot', async (t) => {
  const h = createHarness(t)
  await mountLoaded(h)
  h.query.searchQuery.value = 'new search'
  const replacement = h.query.replaceAccount({ ...h.query.accounts.value[0] }, { authoritative: true, previous: h.query.accounts.value[0] })
  assert.equal(h.requests.length, 2)
  assert.equal(h.requests.at(-1).params.search, 'new search')
  const accepted = { ...accountResponse({ total: 0 }), items: [] }
  await h.settle(accepted)
  assert.equal(await replacement, false)
  assertResult(h.query, accepted)
})

test('a late mutation response cannot overwrite an account row refreshed after that mutation started', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  await mountLoaded(h, initial)
  const previous = h.query.accounts.value[0]
  const refresh = h.query.refreshAccountsSilently()
  const newer = accountResponse({ version: 2 })
  newer.items[0].quota = { version: 2 }
  await h.settle(newer)
  assert.equal(await refresh, true)
  const late = { ...previous, quota: { version: 1 } }
  const replacement = h.query.replaceAccount(late, { authoritative: true, previous })
  assert.equal(h.requests.length, 3)
  assertResult(h.query, newer)
  assert.equal(h.requests.at(-1).options.silent, true)
  const authoritative = accountResponse({ version: 3 })
  await h.settle(authoritative)
  assert.equal(await replacement, true)
  assertResult(h.query, authoritative)
})

test('complete-row reconciliation failure preserves summary and selection and disposal ignores late rows', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  await mountLoaded(h, initial)
  const replacement = h.query.replaceAccount({ ...initial.items[0], status: 'disabled' }, { authoritative: true })
  h.requests.at(-1).reject(new Error('reconciliation unavailable'))
  assert.equal(await replacement, true)
  assertResult(h.query, initial)
  h.scope.stop()
  const count = h.requests.length
  assert.equal(await h.query.replaceAccount({ ...initial.items[0], quota: { refreshed: true } }, { authoritative: true }), true)
  assert.equal(h.requests.length, count)
  assertResult(h.query, initial)
})

test('account mutations reread authoritative filtered rows and summary and invalidate an older refresh', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  await mountLoaded(h)
  query.statusQuery.value = 'normal'
  await vue.nextTick()
  const initial = accountResponse({ total: 2 })
  await h.settle(initial)

  const older = query.refreshAccountsSilently()
  const olderRequest = requests.at(-1)
  const replacement = query.replaceAccount({ ...initial.items[0], status: 'disabled' })
  const reread = requests.at(-1)
  assert.equal(olderRequest.options.signal.aborted, true)
  assert.notEqual(reread, olderRequest)
  assert.equal(reread.params.status, 'normal')
  assert.equal(reread.options.silent, undefined, 'mutation rereads use the shared visible failure path')
  assert.ok(reread.options.signal instanceof AbortSignal)
  assertResult(query, initial)

  const accepted = accountResponse({ version: 3 })
  accepted.items[0].id = 'acct_remaining'
  reread.resolve(accepted)
  assert.equal(await replacement, false, 'the caller can drop selection only after an accepted filtered reread')
  assertResult(query, accepted)
  assert.equal(query.refreshing.value, true, 'the invalidated request still owns pending work until settlement')

  olderRequest.resolve(accountResponse({ version: 2, total: 2 }))
  assert.equal(await older, false)
  assertResult(query, accepted)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [])
})

test('account mutation reread falls back from an emptied last page without publishing mismatched summary data', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  const initial = accountResponse({ page: 2, total: 21 })
  await mountLoaded(h, initial)
  const replacement = query.replaceAccount({ ...initial.items[0], status: 'disabled' })
  assert.equal(requests.at(-1).params.page, 2)
  const emptyLastPage = accountResponse({ page: 2, total: 20 })
  emptyLastPage.items = []
  const failedPage = requests.at(-1)
  failedPage.resolve(emptyLastPage)
  await flushRequests()

  assert.equal(requests.length, 3)
  assert.equal(requests.at(-1).params.page, 1)
  assert.equal(failedPage.options.signal.aborted, true)
  assert.equal(query.refreshing.value, true)
  assert.equal(query.loading.value, true)
  assert.equal(query.accounts.value, initial.items)
  assert.equal(query.accountSummary.value, initial.summary)
  await h.tick()
  assert.equal(await query.refreshAccounts(), false)
  assert.equal(requests.length, 3, 'manual and timed refresh stay blocked during page fallback')

  const accepted = accountResponse({ version: 2, total: 20 })
  accepted.items[0].id = 'acct_remaining'
  await h.settle(accepted)
  assert.equal(await replacement, false)
  assertResult(query, accepted)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
  assert.deepEqual(h.errors, [])
})

test('failed or superseded mutation rereads preserve selection instead of inferring removal from stale rows', async (t) => {
  const h = createHarness(t)
  const { query, requests } = h
  const initial = accountResponse()
  await mountLoaded(h, initial)
  const updated = { ...initial.items[0], status: 'disabled' }
  const failed = query.replaceAccount(updated)
  requests.at(-1).reject(new Error('authoritative reread unavailable'))
  assert.equal(await failed, true)
  assertResult(query, initial)
  assert.equal(query.refreshing.value, false)
  assert.deepEqual(h.errors, [], 'the composable must not duplicate shared request notifications')

  const superseded = query.replaceAccount(updated)
  const stale = requests.at(-1)
  const newer = query.loadAccounts()
  const accepted = accountResponse({ version: 3 })
  await h.settle(accepted)
  assert.equal(await newer, true)
  stale.resolve({ ...accountResponse({ total: 0 }), items: [] })
  assert.equal(await superseded, true)
  assertResult(query, accepted)
  assert.equal(query.refreshing.value, false)
  assert.equal(query.loading.value, false)
})

function toggleHarness(harness, row) {
  const writes = []
  const selectedIds = vue.ref(new Set([row.id, 'acct_other_page']))
  const asyncUtils = loadModule(new URL('../src/utils/async.ts', import.meta.url), {})
  const warnings = []
  const notifications = { toast: { success() {}, error: message => warnings.push(message), warning: message => warnings.push(message) } }
  const actions = loadModule(new URL('../src/composables/useAsyncAction.ts', import.meta.url), {
    'vue': vue,
    '@/api/request': { ApiError: class extends Error {} },
    '@/utils/async': asyncUtils,
    '@/components/base/BaseToast': notifications,
  })
  const ids = loadModule(new URL('../src/composables/useIdSet.ts', import.meta.url), { vue })
  const mutations = loadModule(new URL('../src/views/accounts/composables/useAccountMutations.ts', import.meta.url), {
    'vue': vue,
    '@/api': {
      MAX_ACCOUNT_BATCH_UPDATE: 1000,
      MAX_ACCOUNT_DELETE_EXPORT: 200,
      deleteAccounts: body => new Promise((resolve, reject) => writes.push({ body, resolve, reject })),
      exportAccounts: async body => writes.push({ body }),
      batchUpdateAccounts: body => new Promise((resolve, reject) => writes.push({ body, resolve, reject })),
      refreshAccountQuota: body => new Promise((resolve, reject) => writes.push({ body, resolve, reject })),
      recoverAccount: body => new Promise((resolve, reject) => writes.push({ body, resolve, reject })),
    },
    '@/components/base/BaseToast': notifications,
    '@/composables/useAsyncAction': actions,
    '@/composables/useIdSet': ids,
    '@/composables/useDownload': { useDownload: () => ({ downloadJson() {} }) },
    '@/utils/async': { ...asyncUtils, withMinimumDuration: action => action() },
    './useAccountOnboarding': { useAccountOnboarding: () => ({}) },
  })
  const state = harness.scope.run(() => mutations.useAccountMutations({
    ...loadModule(new URL('../src/views/accounts/composables/useSelectedAccounts.ts', import.meta.url), { vue }).useSelectedAccounts(harness.query.accounts, selectedIds),
    accounts: harness.query.accounts,
    selectedIds,
    reload: harness.query.loadAccounts,
    refreshScheduling: harness.query.refreshScheduling,
    replaceAccount: harness.query.replaceAccount,
  }))
  return { state, writes, selectedIds, warnings }
}

async function bulkHarness(t, count) {
  const h = createHarness(t)
  const initial = accountResponse({ total: count })
  const row = initial.items[0]
  initial.items = Array.from({ length: count }, (_, i) => ({
    ...row,
    id: `acct_${i}`,
    provider: i ? 'openai' : 'antigravity',
    capabilities: { credentialExport: true },
  }))
  await mountLoaded(h, initial)
  const result = toggleHarness(h, initial.items[0])
  result.selectedIds.value = new Set(initial.items.map(item => item.id))
  return result
}

test('account deletion is serial per provider and stops at the first failed 200-row chunk', async (t) => {
  const { state, writes, selectedIds, warnings } = await bulkHarness(t, 402)
  state.showDeleteModal.value = true
  state.batchDeleteRelogin.value = true
  const task = state.handleBatchDelete()
  for (const index of [0, 1]) {
    assert.equal(writes.length, index + 1)
    assert.equal(writes[index].body.accountIds.length, index ? 200 : 1)
    assert.equal(writes[index].body.provider, index ? 'openai' : 'antigravity')
    assert.equal(writes[index].body.deleteRelogin, true)
    writes[index].resolve({ accountIds: writes[index].body.accountIds, deletedCount: writes[index].body.accountIds.length })
    await flushRequests()
  }
  assert.equal(writes[2].body.accountIds.length, 200)
  writes[2].reject(new Error('interrupted'))
  await task
  assert.equal(writes.length, 3)
  assert.deepEqual([...selectedIds.value], Array.from({ length: 201 }, (_, i) => `acct_${i + 201}`))
  assert.match(warnings[0], /201.*interrupted/)
})

test('mismatched deletion receipts stop later providers and preserve all unconfirmed IDs', async (t) => {
  const { state, writes, selectedIds, warnings } = await bulkHarness(t, 2)
  state.showDeleteModal.value = true
  const task = state.handleBatchDelete()
  writes[0].resolve({ accountIds: ['acct_unexpected'], deletedCount: 1 })
  await flushRequests()
  assert.equal(writes.length, 1)
  await task
  assert.equal(selectedIds.value.size, 2)
  assert.equal(warnings.length, 1)
})

test('export checks the 200 account limit before opening and before submitting', async (t) => {
  const { state, writes, selectedIds, warnings } = await bulkHarness(t, 201)
  await state.handleExportAccounts()
  assert.equal(state.showExportModal.value, false)
  selectedIds.value.delete('acct_200')
  await state.handleExportAccounts()
  assert.equal(state.showExportModal.value, true)
  selectedIds.value.add('acct_200')
  await state.confirmExportAccounts()
  assert.equal(writes.length, 0)
  assert.equal(warnings.length, 2)
  assert.ok(warnings.every(message => message.includes('200')))
})

test('batch scheduling freezes cross-page IDs and only clears committed targets', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  await mountLoaded(h, initial)
  const row = initial.items[0]
  const { state, writes, selectedIds } = toggleHarness(h, row)
  const failed = state.handleToggleEnabled('selected', true)
  assert.equal(state.schedulingSelected.value, true)
  await state.handleToggleEnabled(row, false)
  await state.handleToggleEnabled('selected', false)
  assert.equal(writes.length, 1)
  writes[0].reject(new Error('write failed'))
  await failed
  assert.equal(state.schedulingSelected.value, false)
  assert.deepEqual([...selectedIds.value], [row.id, 'acct_other_page'])
  const operation = state.handleToggleEnabled('selected', false)
  selectedIds.value = new Set([...selectedIds.value, 'late'])
  assert.deepEqual({ ...writes[1].body, accountIds: [...writes[1].body.accountIds] }, { accountIds: [row.id, 'acct_other_page'], enabled: false })
  writes[1].resolve({})
  await flushRequests()
  assert.deepEqual([...selectedIds.value], ['late'])
  assert.equal(h.query.accounts.value[0].enabled, false)
  await h.settle(accountResponse())
  await operation
  assert.equal(state.togglingAccountIds.size, 0)
})

test('scheduling respects automatic stops, empty selection and the 1000 account limit', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  await mountLoaded(h, initial)
  const { state, writes, selectedIds } = toggleHarness(h, initial.items[0])
  await state.handleToggleEnabled({ ...initial.items[0], enabled: true, status: 'error' }, false)
  selectedIds.value = new Set()
  await state.handleToggleEnabled('selected', true)
  selectedIds.value = new Set(Array.from({ length: 1001 }, (_, index) => `acct_${index}`))
  await state.handleToggleEnabled('selected', true)
  assert.equal(writes.length, 0)
  selectedIds.value.delete('acct_1000')
  const accepted = state.handleToggleEnabled('selected', true)
  assert.equal(writes[0].body.accountIds.length, 1000)
  writes[0].reject(new Error('cancel fixture'))
  await accepted
  assert.equal(selectedIds.value.size, 1000)
})

test('a read-only quota never sends a refresh request', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  initial.items[0].capabilities = { quota: true, quotaRefresh: false }
  await mountLoaded(h, initial)
  const { state, writes } = toggleHarness(h, initial.items[0])
  const task = state.handleRefreshQuota(initial.items[0].id)
  assert.equal(writes.length, 0)
  await task
})

for (const action of ['handleRefreshQuota', 'handleRecover']) {
  test(`${action} forwards a complete returned row and its starting snapshot without a list reload`, async (t) => {
    const h = createHarness(t)
    const initial = accountResponse()
    initial.items[0].capabilities = { quota: true, quotaRefresh: true }
    await mountLoaded(h, initial)
    const row = initial.items[0]
    const { state, writes, selectedIds } = toggleHarness(h, row)
    const operation = state[action](row.id)
    assert.equal(writes.length, 1)
    const updated = { ...row, quota: { refreshed: true } }
    writes[0].resolve({ account: updated })
    await operation
    assert.equal(h.requests.length, 1)
    assert.equal(h.query.accounts.value[0], updated)
    assert.equal(h.query.accountSummary.value, initial.summary)
    assert.equal(selectedIds.value.size, 2)
  })
}

for (const enabled of [false, true]) {
  test(`switch ${enabled ? 'on from paused' : 'off from normal'} rereads the filter immediately and removes only the filtered-out selection`, async (t) => {
    const h = createHarness(t)
    const initial = accountResponse()
    const row = {
      ...initial.items[0],
      enabled: !enabled,
      turnStateInjectionEnabled: true,
      status: enabled ? 'disabled' : 'normal',
      concurrencyLimit: 2,
      weight: 100,
      groups: [{ id: 'grp_test' }],
    }
    initial.items = [row]
    await mountLoaded(h, initial)
    h.query.statusQuery.value = row.status
    await vue.nextTick()
    await h.settle(initial)
    const { state, writes, selectedIds } = toggleHarness(h, row)
    const count = h.requests.length
    const operation = state.handleToggleEnabled(row, enabled)
    await state.handleToggleEnabled(row, enabled)
    assert.equal(writes.length, 1, 'duplicate switch clicks cannot send a second mutation')
    assert.equal(h.requests.length, count, 'reread must wait for confirmed switch write')
    assert.deepEqual({ ...writes[0].body, accountIds: [...writes[0].body.accountIds] }, { accountIds: [row.id], enabled })
    writes[0].resolve({})
    await flushRequests()
    assert.equal(h.requests.length, count + 1, 'no 10-second timer tick is needed')
    assert.equal(h.requests.at(-1).params.status, row.status)
    assert.ok(selectedIds.value.has(row.id), 'retain selection until authoritative reread')
    const result = { ...accountResponse({ total: 0 }), items: [] }
    result.summary = {
      total: 1,
      normal: 0,
      quotaExhausted: 0,
      rateLimited: 0,
      disabled: enabled ? 0 : 1,
      error: enabled ? 1 : 0,
    }
    await h.settle(result)
    await operation
    assertResult(h.query, result)
    assert.deepEqual([...selectedIds.value], ['acct_other_page'])
  })
}

for (const failFallback of [false, true]) {
  test(`scheduling on the last filtered row handles page fallback ${failFallback ? 'failure' : 'success'}`, async (t) => {
    const h = createHarness(t)
    const first = accountResponse({ total: 101 })
    first.items[0].id = 'acct_other_page'
    await mountLoaded(h, first)
    h.query.statusQuery.value = 'normal'
    await vue.nextTick()
    await h.settle(first)
    h.query.handlePageChange(2)
    const last = accountResponse({ page: 2, total: 101 })
    last.items[0].enabled = true
    await h.settle(last)
    const { state, writes, selectedIds, warnings } = toggleHarness(h, last.items[0])
    const operation = state.handleToggleEnabled(last.items[0], false)
    writes[0].resolve({})
    await flushRequests()
    await h.settle({ ...accountResponse({ page: 2, total: 100 }), items: [] })
    assert.equal(h.requests.at(-1).params.page, 1)
    if (failFallback)
      h.requests.at(-1).reject(new Error('fallback unavailable'))
    else
      await h.settle({ ...accountResponse({ total: 100 }), items: first.items })
    await operation
    assert.equal(warnings.length, failFallback ? 1 : 0)
    assert.equal(h.query.page.value, failFallback ? 2 : 1)
    assert.deepEqual([...selectedIds.value], failFallback ? ['acct_test', 'acct_other_page'] : ['acct_other_page'])
  })
}

for (const changeBeforeWrite of [true, false]) {
  test(`scheduling preserves cross-page selection when paging ${changeBeforeWrite ? 'before' : 'after'} the write completes`, async (t) => {
    const h = createHarness(t)
    const initial = accountResponse({ pageSize: 1, total: 2 })
    const second = accountResponse({ page: 2, pageSize: 1, total: 2 })
    second.items[0].id = 'acct_other_page'
    await mountLoaded(h, initial)
    const { state, writes, selectedIds, warnings } = toggleHarness(h, initial.items[0])
    const operation = state.handleToggleEnabled(initial.items[0], false)
    if (changeBeforeWrite)
      h.query.handlePageChange(2)
    writes[0].resolve({})
    await flushRequests()
    if (!changeBeforeWrite)
      h.query.handlePageChange(2)
    const superseded = h.requests.at(-2)
    assert.equal(superseded.options.signal.aborted, true)
    await h.settle(second)
    superseded.reject(new Error('superseded'))
    await operation
    assertResult(h.query, second)
    assert.deepEqual([...selectedIds.value], ['acct_test', 'acct_other_page'])
    assert.deepEqual(warnings, [])
  })
}

test('failed writes preserve rows; failed rereads retain confirmed scheduling and selection', async (t) => {
  const h = createHarness(t)
  const initial = accountResponse()
  const row = { ...initial.items[0], enabled: true, groups: [], weight: 100, concurrencyLimit: null }
  initial.items = [row]
  await mountLoaded(h, initial)
  const { state, writes, selectedIds, warnings } = toggleHarness(h, row)
  const failedWrite = state.handleToggleEnabled(row, false)
  writes.at(-1).reject(new Error('write failed'))
  await failedWrite
  assert.equal(h.requests.length, 1)
  assertResult(h.query, initial)
  assert.equal(selectedIds.value.size, 2)

  const failedRead = state.handleToggleEnabled(row, false)
  writes.at(-1).resolve({})
  await flushRequests()
  h.requests.at(-1).reject(new Error('read failed'))
  await failedRead
  assert.deepEqual({ ...h.query.accounts.value[0] }, { ...row, enabled: false })
  assert.equal(h.query.accountSummary.value, initial.summary)
  assert.equal(warnings.length, 1)
  assert.equal(selectedIds.value.size, 2)

  const success = state.handleToggleEnabled(row, false)
  writes.at(-1).resolve({})
  await flushRequests()
  const paused = {
    ...initial,
    items: [{ ...row, enabled: false, status: 'disabled' }],
    summary: { ...initial.summary, normal: 0, disabled: 1 },
  }
  await h.settle(paused)
  await success
  assertResult(h.query, paused)
  assert.equal(selectedIds.value.size, 2, 'all-status view keeps a still-visible row selected')
})
