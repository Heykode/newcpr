/* eslint-disable test/no-import-node-test -- project Node regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { watchDebounced } from '@vueuse/core'
import ts from 'typescript'
import * as vue from 'vue'
import { createTestRequire } from './helpers/i18n.mjs'

const baseRequire = createTestRequire(import.meta.url)
function load(path, dependencies = {}) {
  const exports = {}
  const source = readFileSync(new URL(`../src/${path}.ts`, import.meta.url), 'utf8')
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, { exports, AbortController, require: name => dependencies[name] ?? baseRequire(name) })
  return exports
}

test('wide pager keeps seven numeric targets with distinct five-page jumps', () => {
  const { getPagerItems, PAGE_JUMP } = load('components/base/BaseTable/pagination')
  assert.equal(PAGE_JUMP, 5)
  assert.deepEqual([...getPagerItems(20, 10)], [1, 'prev', 8, 9, 10, 11, 12, 'next', 20])
  assert.deepEqual([...getPagerItems(8, 1)], [1, 2, 3, 4, 5, 6, 'next', 8])
  assert.deepEqual([...getPagerItems(8, 8)], [1, 'prev', 3, 4, 5, 6, 7, 8])
  assert.deepEqual([...getPagerItems(3, 2)], [1, 2, 3])
})

function pagedQuery() {
  const request = load('composables/useRequestState', {
    '@/api/request': { ApiError: Error },
    '@/utils/async': { errorMessage: e => e.message },
  })
  return load('composables/useStablePagedQuery', { './useRequestState': request })
}

test('stable pages select immediately, roll back failure and cancellation, and discard stale filter data', async (t) => {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const { useStablePagedQuery } = pagedQuery()
  const pending = []
  const query = scope.run(() => useStablePagedQuery({
    initialPageSize: 10,
    load({ currentPage }, { signal }) {
      const task = Promise.withResolvers()
      pending.push({ ...task, signal, currentPage })
      return task.promise
    },
  }))
  const result = currentPage => ({ currentPage, total: 60, pageSize: 10, items: [currentPage] })
  const initial = query.execute(2)
  pending[0].resolve(result(2))
  await initial
  const failed = query.execute(3)
  assert.equal(query.currentPage.value, 3)
  pending[1].reject(new Error('offline'))
  assert.equal(await failed, false)
  assert.equal(query.currentPage.value, 2)
  const late = query.execute(4)
  query.invalidate()
  assert.equal(pending[2].signal.aborted, true)
  assert.equal(query.currentPage.value, 2)
  const fresh = query.reloadFromStart()
  assert.equal(query.items.value.length, 0)
  pending[3].reject(new Error('offline'))
  await fresh
  pending[2].resolve(result(4))
  assert.equal(await late, false)
  assert.equal(query.items.value.length, 0)
  assert.equal(query.currentPage.value, 1)
  assert.equal(query.loading.value, false)
})

test('ops errors reload once after undoing a filter, even within the same tick', async (t) => {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const calls = []
  const { useOpsErrorsTable } = load('views/usage/composables/useOpsErrorsTable', {
    '@vueuse/core': { watchDebounced },
    '@/api': {
      async getOpsErrors({ search, currentPage, pageSize }) {
        calls.push([search, currentPage])
        return { currentPage, pageSize, total: 37, items: [currentPage] }
      },
    },
    '@/composables/useStablePagedQuery': pagedQuery(),
    '@/utils/async': { withMinimumDuration: fn => fn() },
    '../utils/search': load('views/usage/utils/search'),
  })
  const { useUsageFilters } = load('views/usage/composables/useUsageFilters', {
    'vue-router': {
      useRoute: () => ({ query: {} }),
      useRouter: () => ({ replace: async () => {} }),
    },
    '../utils/filters': load('views/usage/utils/filters'),
  })
  const { draft, errorFilters } = scope.run(useUsageFilters)
  const table = scope.run(() => useOpsErrorsTable({
    filters: errorFilters,
    active: vue.ref(true),
    timeRangeParams: vue.ref({}),
    latestTimeRangeParams: () => ({}),
    provider: vue.ref(''),
  }))
  const debounce = () => new Promise(resolve => setTimeout(resolve, 330))
  await new Promise(resolve => setImmediate(resolve))
  table.handlePageChange(2)
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual([...table.records.value], [2])
  draft.value = { search: 'abc' }
  await vue.nextTick()
  draft.value = {}
  await vue.nextTick()
  assert.equal(table.pagination.value.total, 0)
  assert.equal(table.pagination.value.currentPage, 1)
  assert.equal(table.records.value.length, 0)
  await debounce()
  assert.deepEqual([...table.records.value], [1])
  assert.equal(table.pagination.value.total, 37)
  assert.equal(calls.length, 3)
  table.searchQuery.value = 'temp'
  table.searchQuery.value = ''
  await debounce()
  assert.equal(calls.length, 4)
  assert.deepEqual(calls.at(-1), [undefined, 1])
  draft.value = { search: 'final' }
  await vue.nextTick()
  table.handlePageChange(3)
  await debounce()
  assert.equal(calls.length, 5)
  assert.deepEqual(calls.at(-1), ['final', 1])
})

test('only disabling a referenced group reads key names, with cursor, cancellation and fallback', async (t) => {
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const requests = []
  const action = () => ({ loading: vue.ref(false), run: fn => fn() })
  const { useAccountGroups } = load('views/account-groups/composables/useAccountGroups', {
    'vue': { ...vue, onMounted: fn => fn() },
    '@vueuse/core': { watchDebounced: () => {} },
    '@/api': {
      createAccountGroup: async () => {},
      getApiKeyOptions: (params, options) => {
        const task = Promise.withResolvers()
        requests.push({ ...task, ...params, ...options })
        return task.promise
      },
    },
    '@/components/base/BaseToast': { toast: { success() {} } },
    '@/composables/useAsyncAction': { useAsyncAction: action },
    '@/composables/useIdSet': { useIdSet: () => ({ ids: vue.ref(new Set()) }) },
    '@/composables/usePagedQuery': { usePagedQuery: () => ({ execute: async () => {}, items: vue.ref([]) }) },
    '@/utils/async': {},
    '@/utils/color': { normalizeRgbaHexColor: v => v },
    '@/utils/date': {},
    '@/views/accounts/utils/modelAccess': { accountModelAccessError: () => '' },
    '../constants': { DEFAULT_ACCOUNT_GROUP_COLOR: '#123456FF' },
  })
  const state = scope.run(() => useAccountGroups())
  const group = { enabled: true, id: 'g', clientKeyCount: 2 }
  state.form.value.name = 'Group'
  await state.save()
  state.requestDelete(group)
  state.requestToggle({ ...group, clientKeyCount: 0 })
  assert.equal(requests.length, 0)
  state.requestToggle(group)
  assert.equal(requests.length, 1)
  state.showDisableModal.value = false
  assert.equal(requests[0].signal.aborted, true)
  state.requestToggle(group)
  assert.equal(requests[1].groupId, 'g')
  const key = { id: 'key', enabled: false, name: 'First' }
  requests[1].resolve({ items: [key], nextCursor: 'next' })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(requests[2].cursor, 'next')
  requests[2].resolve({ items: [{ ...key, name: '', prefix: 'Second' }] })
  requests[0].resolve({ items: [{ ...key, name: 'Old' }] })
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual([...state.referencedKeyNames.value], ['First', 'Second'])
  state.requestToggle({ ...group, id: 'other' })
  assert.equal(state.referencedKeyNames.value.length, 0)
  assert.equal(requests[3].groupId, 'other')
  requests[3].reject(new Error('offline'))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(state.referencedKeyNames.value.length, 0)
  assert.equal(state.pendingDisableGroup.value.clientKeyCount, 2)
  state.requestToggle(group)
  requests[4].resolve({ items: [key], nextCursor: 'repeated' })
  await new Promise(resolve => setImmediate(resolve))
  requests[5].resolve({ items: [key], nextCursor: 'repeated' })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(requests.length, 6)
  assert.equal(state.referencedKeyNames.value.length, 0)
  assert.equal(state.pendingDisableGroup.value.clientKeyCount, 2)
  assert.equal(state.repeatedKeyCursor.value, true)
  state.showDisableModal.value = false
  assert.equal(state.repeatedKeyCursor.value, false)
})
