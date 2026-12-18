/* eslint-disable test/no-import-node-test -- these regressions use Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { createTestRequire as createRequire } from './helpers/i18n.mjs'

const require = createRequire(import.meta.url)
const settingsKey = 'cpr.accounts.connection-test-settings'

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

function mountTest(storage, options = {}) {
  const scope = vue.effectScope()
  let send
  let end
  const requests = []
  let reloads = 0
  let storageRef
  let serializer
  const module = loadModule(new URL('../src/views/accounts/composables/useAccountConnectionTest.ts', import.meta.url), {
    'vue': { ...vue, onBeforeUnmount: vue.onScopeDispose },
    '@vueuse/core': {
      useLocalStorage: (key, defaults, options) => {
        serializer = options.serializer
        storageRef = vue.ref(storage.has(key) ? serializer.read(storage.get(key)) : defaults)
        vue.watch(storageRef, value => storage.set(key, serializer.write(value)), { deep: true, flush: 'sync' })
        return storageRef
      },
    },
    '@/api': {
      getAccountModels: options.getAccountModels ?? (async () => ({ models: [{ id: 'test-model', label: 'Test Model' }] })),
      refreshAccountModels: options.refreshAccountModels ?? (async () => ({ models: [{ id: 'test-model' }] })),
    },
    '@/api/modules/account-connection-test': {
      streamAccountConnectionTest: (payload, signal, onMessage) => new Promise((resolve) => {
        requests.push(payload)
        const deliver = event => onMessage(JSON.stringify(event))
        send = deliver
        end = resolve
        signal.addEventListener('abort', () => options.delayClose ? options.delayClose(resolve) : resolve(), { once: true })
        if (options.autoComplete !== false)
          queueMicrotask(() => deliver({ type: 'test_complete', success: true }))
      }),
    },
    '@/providers/antigravity/accounts': loadModule(new URL('../src/providers/antigravity/accounts.ts', import.meta.url), {}),
    '@/components/base/BaseToast': { toast: { success: () => {}, error: assert.fail } },
    '@/utils/async': { errorMessage: error => error.message },
    '@/utils/date': { formatDateTime: () => 'now', formatTime: () => 'now' },
  }, { AbortController, TextEncoder, queueMicrotask })
  const state = scope.run(() => module.useAccountConnectionTest({
    reload: async () => { reloads += 1 },
  }))
  return {
    state,
    requests,
    stop: () => scope.stop(),
    reloads: () => reloads,
    send: event => send(event),
    currentSender: () => send,
    end: () => end(),
    // Model the serializer path used by VueUse for a cross-tab storage event.
    receiveStorage: (raw) => { storageRef.value = serializer.read(raw) },
  }
}

test('connection test normalizes corrupt and legacy settings before rendering', () => {
  for (const raw of ['null', '[]', 'false', '"old"', '{bad', '{"prompt":17,"stream":"false","endpoint":"completions"}']) {
    const query = mountTest(new Map([[settingsKey, raw]]))
    try {
      assert.equal(query.state.connectionTestPrompt.value, 'Reply with exactly OK.')
      assert.equal(query.state.connectionTestStream.value, true)
      query.receiveStorage('null')
      assert.equal(query.state.connectionTestPrompt.value, 'Reply with exactly OK.')
      query.receiveStorage('{"prompt":"新的提示","stream":false,"endpoint":"completions"}')
      assert.equal(query.state.connectionTestPrompt.value, '新的提示')
      assert.equal(query.state.connectionTestStream.value, false)
    }
    finally {
      query.stop()
    }
  }
})

test('new test selects an available Astra model in the actual request, not just a placeholder', async () => {
  const query = mountTest(new Map(), {
    getAccountModels: async () => ({ models: [{ id: 'test-model' }, { id: 'gpt-6-astra' }] }),
  })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    await query.state.handleTestConnection()
    assert.equal(query.requests[0].modelId, 'gpt-6-astra')
  }
  finally {
    query.stop()
  }
})

test('connection test persists preferences across accounts and reloads and sends exact Unicode input', async () => {
  const storage = new Map([[settingsKey, '{"endpoint":"completions","prompt":"old","stream":true}']])
  const query = mountTest(storage)
  const prompt = '请只回答 OK\n保留 + & ? # 和空格\t'
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    query.state.connectionTestPrompt.value = prompt
    query.state.connectionTestStream.value = false
    await query.state.handleTestConnection()
    assert.equal(query.requests.length, 1, query.state.connectionTestError.value)
    assert.equal(query.requests[0].prompt, prompt)
    assert.equal(query.requests[0].stream, false)
    assert.equal(query.requests[0].interface, 'responses')
    assert.equal(query.reloads(), 1)
    query.state.openConnectionTest({ id: 'account-b' })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(query.state.connectionTestPrompt.value, prompt)
    await query.state.handleTestConnection()
    assert.equal(query.requests[1].accountId, 'account-b')
  }
  finally {
    query.stop()
  }
  const reopened = mountTest(storage)
  try {
    assert.equal(reopened.state.connectionTestPrompt.value, prompt)
    assert.equal(reopened.state.connectionTestStream.value, false)
  }
  finally {
    reopened.stop()
  }
})

test('legacy model fields are ignored and completion remains fenced across accounts', async () => {
  const query = mountTest(new Map(), { autoComplete: false })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    const first = query.state.handleTestConnection()
    const oldSender = query.currentSender()
    query.send({ type: 'test_complete', success: true, upstreamResponseModel: 'declared-model-a' })
    await first
    assert.equal(query.state.connectionTestModel.value, 'test-model')
    assert.equal('connectionTestUpstreamResponseModel' in query.state, false)
    assert.equal(query.requests.length, 1)

    query.state.openConnectionTest({ id: 'account-b' })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal('connectionTestUpstreamResponseModel' in query.state, false)
    const second = query.state.handleTestConnection()
    oldSender({ type: 'test_complete', success: true, upstreamResponseModel: 'stale-model' })
    assert.equal('connectionTestUpstreamResponseModel' in query.state, false)
    assert.equal(query.state.connectionTestStatus.value, 'running')
    query.send({ type: 'test_complete', success: true })
    await second
    assert.equal('connectionTestUpstreamResponseModel' in query.state, false)
    assert.equal(query.requests.length, 2)
    assert.equal(query.requests[1].accountId, 'account-b')
    assert.equal(query.requests[1].interface, 'responses')
  }
  finally {
    query.stop()
  }
})

test('invalid prompts never open an upstream test; byte boundaries and multiline input are accepted', async () => {
  const query = mountTest(new Map())
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    for (const [prompt, expected] of [
      [' \n\t', '请先填写'],
      ['中'.repeat(1366), '4096 字节'],
      ['hello\x00world', '控制字符'],
      ['hello\x85world', '控制字符'],
    ]) {
      query.state.connectionTestPrompt.value = prompt
      await query.state.handleTestConnection()
      assert.ok(query.state.connectionTestError.value.includes(expected), query.state.connectionTestError.value)
      assert.equal(query.requests.length, 0)
    }
    for (const prompt of [`${'中'.repeat(1365)}a`, 'a'.repeat(4096), 'a\nb\rc\td']) {
      query.state.connectionTestPrompt.value = prompt
      await query.state.handleTestConnection()
      assert.equal(query.state.connectionTestStatus.value, 'success')
      assert.equal(query.state.connectionTestError.value, '')
      assert.equal(query.requests.at(-1).prompt, prompt)
    }
  }
  finally {
    query.stop()
  }
})

test('saved column choices migrate once, adding new columns without revealing old hidden columns', () => {
  const columns = loadModule(new URL('../src/views/accounts/constants.ts', import.meta.url), {
    '@/components/base/BaseTable/columns': { defineTableColumns: value => value },
  })
  const read = raw => Array.from(columns.readAccountColumnKeys(raw))
  assert.deepEqual(read('["identity","addedAtDisplay","provider","accountId","health",null]'), ['identity', 'addedAt', 'health', 'weight', 'reloginCount', 'purchaseCost', 'resetCredits'])
  assert.deepEqual(read('["identity"]'), ['identity', 'weight', 'reloginCount', 'purchaseCost', 'resetCredits'])
  assert.deepEqual(read('[]'), ['weight', 'reloginCount', 'purchaseCost', 'resetCredits'])
  assert.deepEqual(read('["addedAt","addedAtDisplay"]'), ['addedAt', 'weight', 'reloginCount', 'purchaseCost', 'resetCredits'])
  for (const keys of [[], ['identity'], ['identity', 'reloginCount'], ['weight', 'weight']]) {
    const migrated = read(JSON.stringify({ version: 2, keys }))
    assert.deepEqual(migrated, [...new Set([...keys, 'weight', 'purchaseCost', 'resetCredits'])])
    assert.deepEqual(read(columns.writeAccountColumnKeys(migrated)), migrated)
  }
  assert.equal(JSON.parse(columns.writeAccountColumnKeys([])).version, 5)
  assert.deepEqual(read('{"version":3,"keys":["identity"]}'), ['identity', 'purchaseCost', 'resetCredits'])
  assert.deepEqual(read('{"version":4,"keys":["identity"]}'), ['identity', 'resetCredits'])
  assert.deepEqual(read(columns.writeAccountColumnKeys(['identity'])), ['identity'])
  assert.deepEqual(read(columns.writeAccountColumnKeys([])), [])
  assert.deepEqual(read(columns.writeAccountColumnKeys(['identity', 'reloginCount'])), ['identity', 'reloginCount'])
  assert.deepEqual(read(columns.writeAccountColumnKeys(['identity', 'weight'])), ['identity', 'weight'])
  for (const raw of ['null', '{}', '"old"', 'broken', '{"version":2,"keys":null}', '{"version":6,"keys":[]}']) {
    assert.ok(read(raw).includes('addedAt'))
    assert.ok(read(raw).includes('weight'))
    assert.ok(!read(raw).includes('accountId'))
  }
})

test('an old model request cannot replace the newly selected account model list', async () => {
  const pending = new Map()
  const query = mountTest(new Map(), {
    getAccountModels: ({ accountId }) => new Promise(resolve => pending.set(accountId, resolve)),
  })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    query.state.openConnectionTest({ id: 'account-b' })
    pending.get('account-b')({ models: [{ id: 'model-b' }] })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(query.state.connectionTestSelectedModel.value, 'model-b')
    pending.get('account-a')({ models: [{ id: 'model-a' }] })
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(query.state.connectionTestSelectedModel.value, 'model-b')
  }
  finally {
    query.stop()
  }
})

test('finishing a cancelled test cannot fail or close the next account test', async () => {
  const completions = []
  const query = mountTest(new Map(), {
    autoComplete: false,
    delayClose: resolve => completions.push(resolve),
  })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    const previous = query.state.handleTestConnection()
    query.state.openConnectionTest({ id: 'account-b' })
    await new Promise(resolve => setImmediate(resolve))
    const current = query.state.handleTestConnection()
    completions.shift()()
    await previous
    assert.equal(query.state.connectionTestStatus.value, 'running')
    query.send({ type: 'test_complete', success: true })
    await new Promise(resolve => setImmediate(resolve))
    completions.shift()()
    await current
    assert.equal(query.state.connectionTestStatus.value, 'success')
  }
  finally {
    query.stop()
    for (const resolve of completions)
      resolve()
  }
})

test('premature stream closure and malformed events cannot produce an empty success', async () => {
  for (const malformed of [false, true]) {
    const query = mountTest(new Map(), { autoComplete: false })
    try {
      query.state.openConnectionTest({ id: 'account-a' })
      await new Promise(resolve => setImmediate(resolve))
      const result = query.state.handleTestConnection()
      if (malformed)
        query.send({ unexpected: 'not an event' })
      else
        query.end()
      await result
      assert.equal(query.state.connectionTestStatus.value, 'error')
      assert.match(query.state.connectionTestStatusView.value.description, malformed ? /解析失败/ : /未返回完成事件/)
      assert.equal(query.state.testingAccountId.value, undefined)
    }
    finally {
      query.stop()
    }
  }
})

test('upstream authentication failures tell the administrator how to recover', async () => {
  const query = mountTest(new Map(), { autoComplete: false })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    const result = query.state.handleTestConnection()
    query.send({
      type: 'error',
      source: 'upstream',
      gatewayErrorCode: 'unauthorized',
      upstreamStatus: 401,
    })
    await result
    assert.match(query.state.connectionTestStatusView.value.description, /刷新 Token/)
    assert.match(query.state.connectionTestStatusView.value.description, /重新授权/)
  }
  finally {
    query.stop()
  }
})

test('model catalog failures are visible before the connection test starts', async () => {
  const query = mountTest(new Map(), {
    getAccountModels: async () => {
      throw new Error('OpenAI 拒绝了用于获取模型列表的账号凭据。请先刷新 Token；仍失败再重新授权。')
    },
  })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    assert.match(query.state.connectionTestError.value, /模型列表加载失败/)
    assert.match(query.state.connectionTestError.value, /刷新 Token/)
    assert.equal(query.state.connectionTestStatus.value, 'idle')
    assert.equal(query.requests.length, 0)
  }
  finally {
    query.stop()
  }
})

test('only an explicit true completes a successful test', async () => {
  for (const success of [false, 'true', undefined]) {
    const query = mountTest(new Map(), { autoComplete: false })
    try {
      query.state.openConnectionTest({ id: 'account-a' })
      await new Promise(resolve => setImmediate(resolve))
      const pending = query.state.handleTestConnection()
      query.send({ type: 'test_complete', success })
      await pending
      assert.equal(query.state.connectionTestStatus.value, 'error')
    }
    finally { query.stop() }
  }
})

test('proxy diagnostics describe only provider failures before sending and appear once', async () => {
  for (const [event, expected] of [
    [{ source: 'provider', sendState: 'not_sent', proxyHint: 'invalid_configuration' }, '账号代理配置无效'],
    [{ source: 'provider', sendState: 'not_sent', proxyHint: 'unreachable' }, '无法连接账号代理'],
    [{ source: 'provider', sendState: 'not_sent', proxyHint: 'tunnel_failed' }, '未能通过账号代理建立隧道'],
    [{ source: 'provider', sendState: 'not_sent', proxyHint: 'check_proxy' }, '可在「代理管理」中测试账号代理'],
    [{ source: 'provider', sendState: 'not_sent' }, '请求未能发往上游'],
    [{ source: 'upstream', sendState: 'sent', proxyHint: 'check_proxy' }, '上游服务暂时不可用'],
    [{ source: 'gateway', proxyHint: 'unreachable' }, '上游服务暂时不可用'],
    [{ source: 'provider', sendState: 'ambiguous', proxyHint: 'check_proxy' }, '上游服务暂时不可用'],
  ]) {
    const query = mountTest(new Map(), { autoComplete: false })
    try {
      query.state.openConnectionTest({ id: 'account-proxy' })
      await new Promise(resolve => setImmediate(resolve))
      const completed = query.state.handleTestConnection()
      query.send({ type: 'request', payload: { prompt: 'test' } })
      query.send({ type: 'error', gatewayErrorCode: 'upstream_unavailable', upstreamStatus: 503, ...event })
      await completed
      assert.equal(query.state.connectionTestStatus.value, 'error')
      assert.ok(query.state.connectionTestStatusView.value.description.includes(expected))
      assert.equal(query.state.connectionTestError.value, '')
      const failures = query.state.connectionTestLogs.value.filter(log => log.tone === 'danger')
      assert.equal(failures.length, 1)
      assert.equal(failures[0].failureMessage, query.state.connectionTestStatusView.value.description)
      assert.ok(!failures[0].text.includes(expected))
      assert.equal(JSON.parse(failures[0].detail).proxyHint, event.proxyHint ?? null)
      assert.equal(query.state.connectionTestLogs.value.find(log => log.key === 'request').text, '准备请求')
    }
    finally {
      query.stop()
    }
  }
})

test('completion allows immediate same-account retest without accepting old events', async () => {
  const completions = []
  const query = mountTest(new Map(), { autoComplete: false, delayClose: resolve => completions.push(resolve) })
  try {
    query.state.openConnectionTest({ id: 'account-a' })
    await new Promise(resolve => setImmediate(resolve))
    const previous = query.state.handleTestConnection()
    const oldSender = query.currentSender()
    query.send({ type: 'test_complete', success: true })
    assert.equal(query.state.testingAccountId.value, undefined)
    const current = query.state.handleTestConnection()
    assert.equal(query.requests.length, 2)
    oldSender({ type: 'test_complete', success: false })
    completions.shift()()
    await previous
    assert.equal(query.state.connectionTestStatus.value, 'running')
    assert.equal(query.state.testingAccountId.value, 'account-a')
    query.send({ type: 'test_complete', success: true })
    completions.shift()()
    await current
    assert.equal(query.state.connectionTestStatus.value, 'success')
    assert.equal(query.state.testingAccountId.value, undefined)
  }
  finally {
    query.stop()
    for (const resolve of completions)
      resolve()
  }
})

test('connection model refresh uses the selected platform and aborts on replacement, close and disposal', async () => {
  const pending = []
  const hold = (params, options) => new Promise((resolve) => {
    pending.push({ params, signal: options.signal, resolve })
  })
  const query = mountTest(new Map(), { getAccountModels: hold, refreshAccountModels: hold })
  try {
    query.state.openConnectionTest({ id: 'account-a', provider: 'openai' })
    assert.equal(pending[0].signal.aborted, false)
    query.state.openConnectionTest({ id: 'account-b', provider: 'antigravity' })
    assert.equal(pending[0].signal.aborted, true)
    pending[1].resolve({ models: [{ id: 'model-b' }] })
    await new Promise(resolve => setImmediate(resolve))
    const refreshed = query.state.handleRefreshConnectionTestModels()
    assert.equal(pending[2].params.accountId, 'account-b')
    assert.equal(pending[2].params.provider, 'antigravity')
    query.state.showConnectionTestModal.value = false
    assert.equal(pending[2].signal.aborted, true)
    pending[2].resolve({ models: [{ id: 'stale-model' }] })
    await refreshed
    assert.equal(query.state.connectionTestSelectedModel.value, 'model-b')
    query.state.openConnectionTest({ id: 'account-a', provider: 'openai' })
    query.stop()
    assert.equal(pending[3].signal.aborted, true)
  }
  finally {
    query.stop()
    for (const request of pending)
      request.resolve({ models: [] })
  }
})
