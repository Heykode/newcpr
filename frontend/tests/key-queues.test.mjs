/* eslint-disable test/no-import-node-test -- Matches the account concurrency composable tests. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'

const source = readFileSync(new URL('../src/views/api-keys/composables/useKeyQueues.ts', import.meta.url), 'utf8')
const code = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 } }).outputText
const flush = () => new Promise(resolve => setImmediate(resolve))

test('key queues batch visible keys, discard stale pages and stop when hidden', async (t) => {
  const visibility = vue.ref('visible')
  const keys = vue.shallowRef(Array.from({ length: 201 }, (_, i) => `key-${i}`))
  const requests = []
  const exports = {}
  runInNewContext(code, {
    exports,
    AbortController,
    require: name => ({
      'vue': vue,
      '@vueuse/core': { useDocumentVisibility: () => visibility },
      '@/api/modules/queues': { getQueues: ({ clientKeyIds }, { signal }) => new Promise((resolve, reject) => requests.push({ clientKeyIds, signal, resolve, reject })) },
    })[name],
  })
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const query = scope.run(() => exports.useKeyQueues(() => keys.value))
  assert.deepEqual(requests[0].clientKeyIds, keys.value.slice(0, 200))
  const first = { clientKeyId: 'key-0', inFlight: null, waiting: 0 }
  requests[0].resolve({ clientKeys: [first] })
  await flush()
  assert.deepEqual(requests[1].clientKeyIds, ['key-200'])
  assert.equal(query.counts.value.size, 0)
  requests[1].resolve({ clientKeys: [{ clientKeyId: 'key-200', inFlight: 1, waiting: 3 }] })
  await flush()
  assert.equal(query.counts.value.get('key-0'), first)
  assert.equal(query.counts.value.get('key-200').waiting, 3)

  query.reload()
  await vue.nextTick()
  keys.value = ['key-next']
  await vue.nextTick()
  assert.equal(requests[2].signal.aborted, true)
  requests[3].resolve({ clientKeys: [{ clientKeyId: 'key-next', inFlight: 0, waiting: null }] })
  requests[2].resolve({ clientKeys: [first] })
  await flush()
  assert.deepEqual([...query.counts.value.keys()], ['key-next'])
  assert.equal(query.loading.value, false)
  assert.equal(requests.length, 4)

  query.reload()
  await vue.nextTick()
  visibility.value = 'hidden'
  await vue.nextTick()
  assert.equal(requests[4].signal.aborted, true)
  assert.equal(query.counts.value.size, 0)
  query.reload()
  await vue.nextTick()
  assert.equal(requests.length, 5)
  visibility.value = 'visible'
  await vue.nextTick()
  requests[5].reject(new Error('unavailable'))
  await flush()
  assert.equal(query.loading.value, false)
  assert.equal(query.counts.value.size, 0)
  keys.value = []
  await vue.nextTick()
  query.reload()
  await vue.nextTick()
  assert.equal(requests.length, 6)
})
