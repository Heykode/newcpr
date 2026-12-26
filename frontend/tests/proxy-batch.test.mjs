/* eslint-disable test/no-import-node-test -- project Node regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { setImmediate as flushRequests } from 'node:timers/promises'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { createTestRequire } from './helpers/i18n.mjs'

const baseRequire = createTestRequire(import.meta.url)
function load(path, dependencies = {}) {
  const exports = {}
  const source = readFileSync(new URL(path, import.meta.url), 'utf8')
  runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText, {
    exports,
    URL,
    TextEncoder,
    AbortController,
    require: name => dependencies[name] ?? (name === '@/api/request' ? load('../src/api/error.ts') : baseRequire(name)),
  })
  return exports
}
const { MAX_PROXY_BATCH_SIZE } = load('../src/api/modules/proxies.ts', { '../request': {} })
const exports = load('../src/views/proxies/utils/batch.ts', { '@/api': { MAX_PROXY_BATCH_SIZE } })
const { parseProxyBatch, proxyBatchInputError } = exports

function deletionHarness(t, count, deleteProxies, reload = async () => true, preview = async ids => ({
  business: ids.length,
  maintenance: ids.length * 2,
  pending: 3,
  snapshots: Object.fromEntries(ids.map(id => [id, 'a'.repeat(64)])),
})) {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const notices = []
  const dependencies = {
    '../utils/batch': exports,
    '@/utils/async': { errorMessage: error => error.message },
    '@/api': { deleteProxies, MAX_PROXY_BATCH_SIZE, previewProxyDeletion: preview },
    '@/components/base/BaseToast': { toast: {
      warning: message => notices.push(['warning', message]),
      success: message => notices.push(['success', message]),
    } },
  }
  dependencies['@/composables/useRequestState'] = load('../src/composables/useRequestState.ts', dependencies)
  const selected = vue.ref(new Map(Array.from({ length: count }, (_, i) => [`p${i}`, {
    id: `p${i}`,
    name: `Proxy ${i}`,
    revision: i + 1,
    accountCount: 2,
    businessAccountCount: 1,
    maintenanceAccountCount: 2,
    pendingProfileCount: 3,
  }])))
  const { useProxyDeletion } = load('../src/views/proxies/composables/useProxyDeletion.ts', dependencies)
  const state = scope.run(() => useProxyDeletion({ selected, blocked: () => false, reload }))
  return { scope, selected, notices, ...state }
}

test('proxy deletion freezes revisions and counts, continues after conflicts and retains skipped targets', async (t) => {
  const calls = []
  const h = deletionHarness(t, 201, async (commands) => {
    calls.push(commands)
    return commands.map(({ id }) => {
      if (id === 'p0')
        return { status: 'failed', message: 'stale', httpStatus: 409 }
      if (id === 'p198')
        return { status: 'failed', message: 'unavailable', httpStatus: 503 }
      if (id === 'p199')
        return { status: 'skipped' }
      return { status: 'succeeded', data: { configRevision: 1 } }
    })
  }, async () => false)
  await h.requestDelete()
  Object.assign(h.selected.value.get('p0'), { revision: 88, businessAccountCount: 10 })
  assert.deepEqual({ ...h.linked.value }, { business: 201, maintenance: 402, pending: 3 })
  await Promise.all([h.confirmDelete(), h.confirmDelete()])
  assert.deepEqual(calls.map(group => group.length), [100, 100])
  assert.deepEqual({ ...calls[0][0] }, { id: 'p0', revision: 1, bindingSnapshot: 'a'.repeat(64) })
  assert.deepEqual([...h.selected.value.keys()], ['p0', 'p198', 'p199', 'p200'])
  assert.equal(h.notices[0][0], 'warning')
  assert.match(h.notices[0][1], /197\/201.*刷新失败/)
  assert.equal(h.showDelete.value, false)
})

test('deletion stops on malformed or unknown results and disposal cancels subsequent batches', async (t) => {
  for (const scenario of ['truncated', 'transport', 'disposed']) {
    const pending = Promise.withResolvers()
    const calls = []
    const h = deletionHarness(t, 101, async (commands, options) => {
      calls.push(options)
      await pending.promise
      if (scenario === 'transport')
        throw new Error('lost')
      return commands.slice(0, scenario === 'truncated' ? 1 : 100).map(() => ({ status: 'succeeded', data: { configRevision: 2 } }))
    })
    await h.requestDelete()
    const result = h.confirmDelete()
    if (scenario === 'disposed')
      h.scope.stop()
    pending.resolve()
    await result
    assert.equal(calls.length, 1)
    assert.equal(calls[0].signal.aborted, scenario === 'disposed')
    assert.equal(h.selected.value.size, 101)
    assert.equal(h.notices.length, scenario === 'disposed' ? 0 : 1)
  }
})

test('single deletion sends one target and preserves other selections', async (t) => {
  const calls = []
  const h = deletionHarness(t, 2, async (commands) => {
    calls.push(commands)
    return [{ status: 'succeeded', data: { configRevision: 2 } }]
  })
  await h.requestDelete(h.selected.value.get('p1'))
  await h.confirmDelete()
  assert.equal(calls[0].length, 1)
  assert.deepEqual({ ...calls[0][0] }, { id: 'p1', revision: 2, bindingSnapshot: 'a'.repeat(64) })
  assert.deepEqual([...h.selected.value.keys()], ['p0'])
  assert.equal(h.notices[0][0], 'success')
})

test('invalid, failed and superseded previews never enable unguarded deletion', async (t) => {
  for (const scenario of ['invalid', 'failed', 'cancelled']) {
    const pending = Promise.withResolvers()
    const h = deletionHarness(t, 1, () => assert.fail('unexpected deletion'), undefined, () => pending.promise)
    const action = h.requestDelete()
    assert.equal(h.showDelete.value, false)
    if (scenario === 'cancelled')
      h.cancelPreview()
    if (scenario === 'failed')
      pending.reject(new Error('unavailable'))
    else
      pending.resolve({ business: 1, maintenance: 1, pending: 0, snapshots: scenario === 'invalid' ? {} : { p0: 'a'.repeat(64) } })
    await action
    await h.confirmDelete()
    assert.equal(h.showDelete.value, false)
    assert.equal(h.deleting.value, false)
    assert.equal(h.notices.length, scenario === 'cancelled' ? 0 : 1)
    assert.equal(h.selected.value.size, 1)
  }
})

test('batch tests ignore late results after stop and reject mismatched records', async (t) => {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const { useProxyBatchTest } = load('../src/views/proxies/composables/useProxyBatchTest.ts', { '../utils/batch': exports })
  const pending = Promise.withResolvers()
  let calls = 0
  let signal
  const batch = scope.run(() => useProxyBatchTest(async (_, options) => {
    calls++
    signal = options.signal
    return pending.promise
  }))
  const rows = ['a', 'b', 'c'].map(id => ({ id, name: id }))
  const run = batch.run(rows)
  await batch.run(rows)
  batch.stop()
  pending.resolve(rows.slice(0, 2).reverse().map(row => ({ status: 'succeeded', data: { ...row, lastTest: { success: true } } })))
  await run
  assert.equal(signal.aborted, true)
  assert.equal(calls, 1)
  assert.equal(batch.items.value[0].status, 'unknown')
  assert.equal(batch.items.value[2].status, 'skipped')
  await batch.run(rows.slice(0, 2))
  assert.equal(calls, 2)
  assert.ok(batch.items.value.every(item => item.status === 'unknown' && !item.record))
})

test('official proxy catalog cancels disposed reads and respects the returned page size', async (t) => {
  const dependencies = { '@/utils/async': { errorMessage: error => error.message } }
  dependencies['./useRequestState'] = load('../src/composables/useRequestState.ts', dependencies)
  dependencies.vue = { ...vue, onMounted: () => {} }
  const calls = []
  const pending = Promise.withResolvers()
  dependencies['@/api'] = { getProxies: async (query, options) => {
    calls.push({ query, options })
    return pending.promise
  } }
  const { useProxyCatalog } = load('../src/composables/useProxyCatalog.ts', dependencies)
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const catalog = scope.run(() => useProxyCatalog())
  const loading = catalog.loadProxies()
  scope.stop()
  assert.equal(calls[0].options.signal.aborted, true)
  pending.resolve({ items: [{ id: 'stale' }], page: { pageSize: 50, totalPages: 2 } })
  await loading
  assert.equal(calls.length, 1)
  assert.equal(catalog.proxies.value.length, 0)

  dependencies['@/api'] = { getProxies: async (query) => {
    calls.push({ query })
    return { items: [{ id: `page-${query.page}` }], page: { pageSize: 50, totalPages: query.page === 1 ? 2 : 500 } }
  } }
  const nextScope = vue.effectScope()
  t.after(() => nextScope.stop())
  const nextCatalog = nextScope.run(() => load('../src/composables/useProxyCatalog.ts', dependencies).useProxyCatalog())
  await nextCatalog.loadProxies()
  assert.equal(nextCatalog.proxies.value.length, 2)
  assert.equal(calls.at(-1).query.pageSize, 50)
  assert.equal(calls.length, 3)
})

test('proxy account dialogs invalidate late pages and fence actions until search finishes', async (t) => {
  for (const assigning of [true, false]) {
    const scope = vue.effectScope()
    t.after(() => scope.stop())
    const pages = []
    const writes = []
    const read = (query, { signal }) => {
      const pending = Promise.withResolvers()
      pages.push({ query, signal, finish: id => pending.resolve({
        items: [{ id, businessBound: true }],
        page: { ...query, total: 21, totalPages: 2 },
      }) })
      return pending.promise
    }
    const write = async (payload) => {
      writes.push(payload)
      return payload
    }
    let searchNow
    const deps = {
      '@/api': { getAccounts: read, getProxyAccounts: read, batchUpdateAccounts: write, removeProxyAccount: write, MAX_ACCOUNT_BATCH_UPDATE: 100 },
      '@/components/base/BaseToast': { toast: { success() {} } },
      '@/utils/async': { errorMessage: error => error.message },
      './useTablePageSize': {},
      '@vueuse/core': { useTimeoutFn(reload) {
        const isPending = vue.ref(false)
        function stop() {
          isPending.value = false
        }
        function start() {
          isPending.value = true
        }
        searchNow = () => {
          stop()
          reload()
        }
        return { isPending, start, stop }
      } },
    }
    deps['./useRequestState'] = load('../src/composables/useRequestState.ts', deps)
    for (const name of ['useAsyncAction', 'usePageSelection', 'usePagedQuery'])
      deps[`@/composables/${name}`] = load(`../src/composables/${name}.ts`, deps)
    deps['./useProxySearch'] = load('../src/views/proxies/composables/useProxySearch.ts', deps)
    const name = assigning ? 'useProxyAccountAssignment' : 'useProxyAccounts'
    const useDialog = load(`../src/views/proxies/composables/${name}.ts`, deps)[name]
    const dialog = scope.run(() => useDialog({
      isOpen: () => true,
      proxy: () => ({ id: 'proxy', enabled: true }),
      proxyId: () => 'proxy',
      onAssigned() {},
      onRemoved() {},
    }))
    pages[0].finish('initial')
    await flushRequests()
    assert.equal(dialog.loading.value, false)
    if (assigning)
      dialog.toggleSelection('initial')
    dialog.setPage(2)
    dialog.search.value = 'filtered'
    assert.equal(pages[1].signal.aborted, true)
    pages[1].finish('stale')
    await flushRequests()
    assert.equal(dialog.accounts.value[0].id, 'initial')
    const checkBlocked = async () => {
      assert.equal(dialog.loading.value, true)
      const count = pages.length
      dialog.setPage(2)
      dialog.setPageSize(50)
      assert.equal(pages.length, count)
      if (assigning) {
        dialog.toggleSelection('initial')
        assert.deepEqual([...dialog.selectedIds.value], ['initial'])
        dialog.toggleAll()
        assert.deepEqual([...dialog.selectedIds.value], ['initial'])
        assert.equal(await dialog.assign(), false)
      }
      else {
        assert.equal(await dialog.removeAccount('initial'), false)
      }
      assert.equal(writes.length, 0)
    }
    await checkBlocked()
    searchNow()
    await checkBlocked()
    assert.equal(pages[2].query.page, 1)
    pages[2].finish('filtered')
    await flushRequests()
    assert.equal(dialog.loading.value, false)
    if (assigning) {
      dialog.toggleAll()
      assert.equal(await dialog.assign(), true)
      assert.deepEqual([...writes[0].accountIds], ['initial', 'filtered'])
    }
    else {
      assert.equal(await dialog.removeAccount('initial'), false)
      const removed = dialog.removeAccount('filtered')
      await flushRequests()
      pages[3].finish('after-removal')
      assert.equal(await removed, true)
      assert.equal(writes[0].accountId, 'filtered')
    }
  }
})

function batchHarness(t, create, testProxy = async () => []) {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const dependencies = { '../utils/batch': exports }
  dependencies['./useProxyBatchTest'] = load('../src/views/proxies/composables/useProxyBatchTest.ts', dependencies)
  dependencies['@/api/modules/proxies'] = { createProxyBatch: create }
  const { useProxyBatchCreate } = load('../src/views/proxies/composables/useProxyBatchCreate.ts', dependencies)
  const reloads = []
  const batch = scope.run(() => useProxyBatchCreate({ test: testProxy, reload: reason => reloads.push(reason) }))
  return { batch, scope, reloads }
}

test('invalid and rejected batches do not reset the active proxy list', async (t) => {
  const { batch, reloads } = batchHarness(t, async rows => rows.map(() => ({
    status: 'failed',
    httpStatus: 409,
    code: 40901,
    message: 'conflict',
  })))
  for (const text of ['invalid', 'proxy.example:8080']) {
    batch.text.value = text
    await batch.submit(false)
    assert.equal(batch.canEditFailures.value, true)
    assert.deepEqual(reloads, [])
    batch.clear()
  }
})

test('batch create skips malformed rows, clears successful credentials and tests saved records', async (t) => {
  const calls = []
  const checked = []
  const { batch, reloads } = batchHarness(t, async (rows) => {
    calls.push(rows)
    return rows.map((row, index) => ({ status: 'succeeded', data: { record: { id: `proxy-${index}`, name: row.name, endpoint: 'http://proxy.example:8080', revision: 1 } } }))
  }, async (rows, options, detectLocation) => {
    checked.push({ rows, options, detectLocation })
    return rows.map(record => ({ status: 'succeeded', data: { ...record, lastTest: { success: true, message: 'ok' } } }))
  })
  batch.text.value = 'invalid\nproxy.example:8080:user:secret'
  await batch.submit(true)
  assert.equal(calls[0].length, 1)
  assert.equal(batch.items.value[0].status, 'failed')
  assert.equal(batch.items.value[1].status, 'succeeded')
  assert.equal(batch.items.value[1].input, '')
  assert.equal(batch.items.value[1].proxyUrl, '')
  assert.equal(batch.text.value, '')
  assert.equal(checked[0].detectLocation, true)
  assert.deepEqual(reloads, ['created'])
  await batch.testCreated()
  assert.deepEqual(reloads, ['created', 'refresh'])
  batch.editFailures()
  assert.equal(batch.text.value, 'invalid')
})

test('batch unknown outcome stops later groups and cannot be resubmitted via edit failures', async (t) => {
  const calls = []
  const { batch, reloads } = batchHarness(t, async (rows) => {
    calls.push(rows)
    throw new Error('transport lost')
  })
  batch.text.value = Array.from({ length: 12 }, (_, index) => `proxy.example:${8000 + index}`).join('\n')
  await batch.submit(false)
  assert.equal(calls.length, 1)
  assert.equal(calls[0].length, 10)
  assert.equal(batch.items.value.filter(item => item.status === 'unknown').length, 10)
  assert.equal(batch.items.value.filter(item => item.status === 'skipped').length, 2)
  assert.deepEqual(reloads, ['refresh'])
  batch.editFailures()
  assert.equal(batch.text.value.split('\n').length, 2)
})

test('explicit stop completes current batch only and disposal clears retained credentials', async (t) => {
  const pending = Promise.withResolvers()
  const { batch, scope } = batchHarness(t, async (rows) => {
    await pending.promise
    return rows.map(row => ({ status: 'failed', httpStatus: 409, code: 40901, message: row.name }))
  })
  batch.text.value = Array.from({ length: 12 }, (_, index) => `proxy.example:${8000 + index}:user:secret`).join('\n')
  const submitting = batch.submit(false)
  batch.stop()
  pending.resolve()
  await submitting
  assert.equal(batch.items.value.filter(item => item.status === 'conflict').length, 10)
  assert.equal(batch.items.value.filter(item => item.status === 'skipped').length, 2)
  scope.stop()
  assert.ok(batch.items.value.every(item => !item.input && !item.proxyUrl))
})

test('official shorthand parser preserves protocols and encodes credentials without exposing them', () => {
  for (const protocol of ['http', 'https', 'socks5', 'socks5h']) {
    const rows = parseProxyBatch('proxy.example:8080\r\n[2001:db8::1]:1080:u:p:a@ss\nhttps://proxy.example:9443', 'Test', protocol)
    assert.equal(rows.length, 3)
    assert.equal(new URL(rows[0].proxyUrl).protocol, `${protocol}:`)
    assert.equal(new URL(rows[1].proxyUrl).password, 'p%3Aa%40ss')
    assert.equal(rows[1].endpoint.includes('@'), false)
    assert.equal(rows[2].proxyUrl, 'https://proxy.example:9443')
    assert.equal(rows[2].name, 'Test-003')
    assert.ok(rows.every(row => !row.error))
  }
})

test('official parser reports duplicates and malformed shorthand with safe fixed messages', () => {
  const rows = parseProxyBatch('\nproxy.example:8080\rproxy.example:8080\nsecret-invalid-input', '', 'http')
  assert.equal(rows[0].line, 2)
  assert.ok(rows[1].error)
  assert.ok(rows[2].error)
  assert.equal(rows[2].error.includes('secret-invalid-input'), false)
  assert.equal(proxyBatchInputError('a'.repeat(512 * 1024), 100), '')
  assert.ok(proxyBatchInputError('a'.repeat(512 * 1024 + 1), 1))
  assert.ok(proxyBatchInputError('', 101))
})

test('batch test notifications share connectivity and location counts with result rows', async (t) => {
  const notifications = []
  const dependencies = {
    '../utils/batch': exports,
    '@/utils/async': { errorMessage: error => error.message },
    '@/api': { getProxies: async () => ({ items: [{ id: 'proxy-one', name: 'One' }, { id: 'proxy-two', name: 'Two' }], page: { totalPages: 1 } }) },
    '@/components/base/BaseToast': { toast: {
      warning: message => notifications.push(['warning', message]),
      success: message => notifications.push(['success', message]),
      error: message => notifications.push(['error', message]),
    } },
  }
  dependencies['@/composables/useRequestState'] = load('../src/composables/useRequestState.ts', dependencies)
  dependencies['./useProxyBatchTest'] = load('../src/views/proxies/composables/useProxyBatchTest.ts', dependencies)
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  let reloads = 0
  const batch = scope.run(() => load('../src/views/proxies/composables/useProxyBatchTesting.ts', dependencies).useProxyBatchTesting({
    test: async rows => rows.map(record => ({ status: 'succeeded', data: { ...record, lastTest: { success: true, message: 'connected' } } })),
    reload: async () => reloads++,
  }))
  await batch.start(['proxy-one', 'proxy-two', 'missing'])
  assert.equal(reloads, 1)
  assert.equal(notifications.length, 1)
  assert.equal(notifications[0][0], 'warning')
  assert.match(notifications[0][1], /连接正常 2 条/)
  assert.match(notifications[0][1], /地区待处理 2 条/)
  assert.match(notifications[0][1], /1 条代理已不存在/)
  assert.doesNotMatch(notifications[0][1], /未成功/)
})
