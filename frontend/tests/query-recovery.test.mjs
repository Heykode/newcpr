/* eslint-disable test/no-import-node-test -- Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { clamp } from 'es-toolkit'
import ts from 'typescript'
import * as vue from 'vue'

function harness(api) {
  const scope = vue.effectScope()
  const polling = vue.ref(false)
  const visibility = vue.ref('visible')
  let tick
  const mocks = {
    'vue': { ...vue, onMounted() {} },
    'es-toolkit': { clamp },
    '@vueuse/core': {
      useStorage: (_, initial) => vue.shallowRef(initial),
      watchDebounced: vue.watch,
      refDebounced: value => value,
      useDocumentVisibility: () => visibility,
      useTimeoutPoll(callback) {
        tick = callback
        return {
          resume() { polling.value = true },
          pause() { polling.value = false },
        }
      },
    },
    '@/api': api,
    '@/api/request': { ApiError: class extends Error {} },
    '@/utils/date': { formatDateTime: value => value },
    '@/utils/async': { errorMessage: cause => cause.message },
    '@/components/base/BaseToast': { toast: { success() {} } },
    '@/composables/useTableSort': { useTableSort: () => vue.ref() },
    '../constants': {},
  }
  function load(path) {
    const exports = {}
    const { outputText } = ts.transpileModule(readFileSync(new URL(`../src/${path}.ts`, import.meta.url), 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
    })
    runInNewContext(outputText, {
      exports,
      AbortController,
      document: { addEventListener() {}, removeEventListener() {} },
      require: name => mocks[name] ?? load(name.replace(/^@\//, '').replace(/^\.\//, 'composables/')),
    })
    return exports
  }
  return { scope, load, polling, visibility, tick: () => tick() }
}

const settle = () => new Promise(resolve => setImmediate(resolve))

test('key pagination rolls back on failure and discards obsolete cursors and failed filters', async () => {
  const cursors = []
  let boundary = 'b'
  let fail = false
  const { load, scope } = harness({
    async getApiKeys({ cursor, search }) {
      cursors.push(cursor)
      if (fail || search)
        throw new Error('unavailable')
      return { total: 60, items: [{ id: cursor ?? 'a' }], nextCursor: cursor ? 'c' : boundary }
    },
  })
  const state = scope.run(() => load('views/api-keys/composables/useApiKeysQuery').useApiKeysQuery())
  try {
    await state.loadApiKeys()
    state.handlePageChange(3)
    await settle()
    fail = true
    state.handlePageSizeChange(50)
    await settle()
    assert.equal(state.apiKeyPagination.value.pageSize, 20)
    assert.equal(state.apiKeyPagination.value.currentPage, 3)
    fail = false
    boundary = 'new'
    state.handlePageChange(1)
    await settle()
    state.handlePageChange(3)
    await settle()
    assert.deepEqual(cursors.slice(-2), ['new', 'c'])
    state.searchQuery.value = 'missing'
    await settle()
    assert.equal(state.apiKeys.value.length, 0)
    assert.equal(state.apiKeyPagination.value.total, 0)
  }
  finally {
    scope.stop()
  }
})

test('backup polling survives failed reads, tracks deletion and pauses when hidden', async () => {
  let fail = true
  let creates = 0
  const item = { id: 'sample', status: 'completed' }
  const { load, scope, polling, visibility, tick } = harness({
    async createBackup() {
      creates++
      return { ...item, status: 'queued' }
    },
    async deleteBackup() { return { ...item, status: 'deleting' } },
    async getBackupRecords({ page, pageSize }) {
      if (fail)
        throw new Error('unavailable')
      return { items: [item], page: { page, pageSize, total: 1, totalPages: 1 } }
    },
  })
  const state = scope.run(() => load('views/settings/composables/useBackupRecords').useBackupRecords(() => true))
  try {
    await state.create()
    await state.create()
    assert.equal(creates, 1)
    assert.equal(polling.value, true)
    fail = false
    await tick()
    assert.equal(polling.value, false)
    state.requestDelete(item)
    fail = true
    await state.confirmDelete()
    assert.equal(state.records.value[0].status, 'deleting')
    assert.equal(state.activeBackup.value, false)
    assert.equal(polling.value, true)
    visibility.value = 'hidden'
    await vue.nextTick()
    assert.equal(polling.value, false)
    visibility.value = 'visible'
    await vue.nextTick()
    assert.equal(polling.value, true)
    fail = false
    await tick()
    assert.equal(polling.value, false)
  }
  finally {
    scope.stop()
  }
})

test('a stale key cursor cannot loop on an empty page while the total stays positive', async () => {
  let stale = false
  let reads = 0
  const { load, scope } = harness({
    async getApiKeys({ cursor }) {
      if (++reads > 4)
        throw new Error('cursor loop')
      if (!cursor)
        return { total: 40, items: [{ id: 'a' }], nextCursor: stale ? 'fresh' : 'old' }
      return { total: 40, items: cursor === 'fresh' ? [{ id: 'b' }] : [] }
    },
  })
  const state = scope.run(() => load('views/api-keys/composables/useApiKeysQuery').useApiKeysQuery())
  try {
    await state.loadApiKeys()
    stale = true
    state.handlePageChange(2)
    await settle()
    assert.equal(state.apiKeys.value[0].id, 'b')
    assert.equal(reads, 4)
  }
  finally {
    scope.stop()
  }
})
