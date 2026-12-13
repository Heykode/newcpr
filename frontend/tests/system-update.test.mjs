/* eslint-disable test/no-import-node-test -- Exercise the real store using Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { createPinia, disposePinia } from 'pinia'
import ts from 'typescript'
import * as vue from 'vue'
import * as translations from './helpers/i18n.mjs'

const require = createRequire(import.meta.url)
const filename = new URL('../src/stores/modules/system-update.ts', import.meta.url)
const { outputText } = ts.transpileModule(readFileSync(filename, 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
})

class ApiError extends Error {
  constructor(status) {
    super(`HTTP ${status}`)
    this.status = status
  }
}

function status(state = 'idle', id = null) {
  return {
    currentVersion: state === 'succeeded' ? '3.2.0' : '3.1.0',
    previousVersion: null,
    needRestart: state === 'succeeded',
    operation: { operationId: id, status: state, kind: 'update' },
  }
}

function harness(t, initialStatus = status()) {
  const event = {
    data: vue.shallowRef(null),
    status: vue.shallowRef('CLOSED'),
    error: vue.shallowRef(null),
    eventSource: vue.shallowRef(null),
    open() {
      event.eventSource.value = {}
      event.status.value = 'OPEN'
    },
    close() {
      event.status.value = 'CLOSED'
      event.eventSource.value = null
    },
  }
  const poll = {
    isActive: vue.shallowRef(false),
    resume() { poll.isActive.value = true },
    pause() { poll.isActive.value = false },
  }
  const calls = []
  const network = {
    current: initialStatus,
    post: async () => {
      network.current = status('running', 'new-operation')
      return { operationId: 'new-operation' }
    },
    get: async () => network.current,
    version: async () => ({ version: '3.1.0', instanceId: 'running-instance', restartSupported: true, hasUpdate: true }),
    restart: async () => { throw new Error('No restart is allowed in these tests') },
    reloads: 0,
  }
  const exports = {}
  const dependencies = {
    '@/i18n': translations,
    'es-toolkit': { delay: async () => {} },
    vue,
    '@vueuse/core': {
      useEventSource: () => event,
      useTimeoutPoll: (callback) => {
        poll.tick = callback
        return poll
      },
      until: () => { throw new Error('SSE should open synchronously in this harness') },
    },
    '@/api': {
      getSystemVersion: () => network.version(),
      getSystemUpdateDetail: async () => ({
        hasUpdate: true,
        buildType: 'release',
        updateSupported: true,
        latestVersion: '3.2.0',
        notes: 'Synthetic release notes',
        policy: { channel: 'stable', availableChannels: ['stable', 'preview'] },
        retryAt: null,
      }),
      getSystemUpdateStatus: async () => {
        calls.push('status')
        return network.get()
      },
      performSystemUpdate: async () => {
        calls.push('post')
        return network.post()
      },
      restartSystem: () => network.restart(),
    },
    '@/api/constants': { API_BASE_URL: '' },
    '@/api/request': { ApiError },
    '@/utils/async': { errorMessage: error => error.message },
  }
  runInNewContext(outputText, {
    exports,
    AbortController,
    AbortSignal,
    window: { location: { reload() { network.reloads++ } } },
    require: name => dependencies[name] ?? require(name),
  })
  const pinia = createPinia()
  const store = exports.useSystemUpdateStore(pinia)
  t.after(() => disposePinia(pinia))
  return { store, network, poll, event, calls }
}

test('accepted updates remain busy until persisted success and reject duplicate clicks', async (t) => {
  const h = harness(t)
  await h.store.loadSystem()
  assert.equal(h.store.canUpdate, true)
  await h.store.updateNow('v3.2.0', 'stable')
  assert.equal(h.store.updating, true)
  assert.equal(h.store.phase.kind === 'succeeded', false)
  assert.equal(h.store.needRestart, false)
  assert.equal(h.poll.isActive.value, true)
  assert.equal(await h.store.updateNow('3.2.0', 'stable'), null)
  assert.equal(h.calls.filter(call => call === 'post').length, 1)
  h.network.current = status('succeeded', 'new-operation')
  await h.poll.tick()
  assert.equal(h.store.updating, false)
  assert.equal(h.store.needRestart, true)
  assert.equal(h.store.phase.kind, 'restart_required')
  assert.equal(h.store.canUpdate, false)
  assert.equal(h.poll.isActive.value, false)
})

test('lost POST response is reconciled by status without repeating installation', async (t) => {
  const h = harness(t)
  await h.store.loadSystem()
  h.network.post = async () => {
    h.network.current = status('running', 'accepted-but-disconnected')
    throw new ApiError(0)
  }
  assert.equal(await h.store.updateNow('3.2.0', 'stable'), null)
  assert.equal(h.store.updating, true)
  assert.equal(h.store.updateError, '')
  await h.poll.tick()
  assert.equal(h.calls.filter(call => call === 'post').length, 1)
})

test('uncertain submission with unchanged operation is not reported as started', async (t) => {
  const h = harness(t)
  await h.store.loadSystem()
  h.network.post = async () => {
    throw new ApiError(503)
  }
  await h.store.updateNow('3.2.0', 'stable')
  assert.equal(h.store.updating, false)
  assert.match(h.store.updateError, /尚未确认更新任务/)
  assert.equal(h.poll.isActive.value, false)
  assert.equal(h.calls.filter(call => call === 'post').length, 1)
})

test('reopening recovers existing task, filters other events and queries the terminal state', async (t) => {
  const h = harness(t, status('running', 'existing-operation'))
  await h.store.loadSystem()
  assert.equal(h.store.updating, true)
  h.event.data.value = { raw: JSON.stringify({ id: 'other', operationId: 'other-operation' }) }
  await vue.nextTick()
  assert.equal(h.store.updateLogs.length, 0)
  h.network.current = status('succeeded', 'existing-operation')
  h.event.data.value = { raw: JSON.stringify({
    id: 'done',
    operationId: 'existing-operation',
    terminal: true,
    message: 'Synthetic completed update',
  }) }
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.store.needRestart, true)
  assert.equal(h.store.updateLogs.length, 1)
  assert.equal(h.calls.includes('post'), false)
})

test('temporary status failures retain busy state; revoked admin session stops polling', async (t) => {
  const h = harness(t, status('running', 'existing-operation'))
  await h.store.loadSystem()
  h.network.get = async () => {
    throw new ApiError(503)
  }
  await h.poll.tick()
  assert.equal(h.store.updating, true)
  assert.equal(h.poll.isActive.value, true)
  assert.match(h.store.updateStreamError, /正在重试/)
  h.network.get = async () => {
    throw new ApiError(401)
  }
  await h.poll.tick()
  assert.equal(h.store.phase.kind, 'failed')
  assert.equal(h.poll.isActive.value, false)
  assert.equal(h.event.status.value, 'CLOSED')
  assert.equal(h.calls.includes('post'), false)
})

test('failed persisted task releases busy controls without claiming a successful update', async (t) => {
  const h = harness(t, {
    ...status('failed', 'failed-operation'),
    operation: { ...status('failed', 'failed-operation').operation, error: 'Checksum mismatch' },
  })
  await h.store.loadSystem()
  assert.equal(h.store.updating, false)
  assert.equal(h.store.phase.kind === 'succeeded', false)
  assert.equal(h.store.needRestart, false)
  assert.equal(h.store.updateError, '')
  assert.equal(h.store.lastFailedOperation.error, 'Checksum mismatch')
  assert.equal(h.store.canUpdate, true)
  assert.equal(h.poll.isActive.value, false)
})

test('same-version restart waits for a new instance and submits once after a lost response', async (t) => {
  const h = harness(t)
  await h.store.loadSystem()
  assert.equal(h.store.canRestart, true)
  let requests = 0
  let probes = 0
  h.network.version = async () => {
    probes++
    return { version: '3.1.0', instanceId: probes < 3 ? 'fresh-before-restart' : 'new-instance', restartSupported: true }
  }
  h.network.restart = async () => {
    requests++
    throw new ApiError(0)
  }
  await h.store.restartNow()
  assert.equal(requests, 1)
  assert.equal(probes, 3)
  assert.equal(h.network.reloads, 1)
})

test('disabled restarts and rejected submissions cannot trigger reload', async (t) => {
  const h = harness(t)
  h.network.version = async () => ({ version: '3.1.0', instanceId: 'same', restartSupported: false })
  await h.store.loadSystem()
  assert.equal(h.store.canRestart, false)
  await h.store.restartNow()
  assert.equal(h.network.reloads, 0)
  h.network.version = async () => ({ version: '3.1.0', instanceId: 'same', restartSupported: true })
  await h.store.loadSystem()
  h.network.restart = async () => {
    throw new ApiError(409)
  }
  await assert.rejects(h.store.restartNow(), /409/)
  assert.equal(h.store.restarting, false)
  assert.equal(h.network.reloads, 0)
})

test('restart precheck pins pending version and prevents submitting a changed target', async (t) => {
  const h = harness(t, status('succeeded', 'updated-operation'))
  await h.store.loadSystem()
  assert.equal(h.store.pendingVersion, '3.2.0')
  const plan = await h.store.prepareRestart()
  assert.equal(plan.targetVersion, '3.2.0')
  h.network.current = { ...h.network.current, currentVersion: '3.3.0' }
  let posts = 0
  h.network.restart = async () => {
    posts++
  }
  await assert.rejects(h.store.restartNow(plan), /重启目标已变化/)
  assert.equal(posts, 0)
  assert.equal(h.network.reloads, 0)
  assert.equal(h.store.restarting, false)
})

test('stopping a session cancels polling and discards late status from the old session', async (t) => {
  const h = harness(t, status('running', 'previous'))
  await h.store.loadSystem()
  assert.equal(h.poll.isActive.value, true)
  const late = Promise.withResolvers()
  h.network.get = () => late.promise
  const pending = h.poll.tick()
  h.store.stopTracking()
  assert.equal(h.event.eventSource.value, null)
  assert.equal(h.poll.isActive.value, false)
  h.store.startTracking()
  h.network.get = async () => status()
  await h.store.loadSystem()
  late.resolve(status('succeeded', 'previous'))
  await pending
  assert.equal(h.store.needRestart, false)
  assert.equal(h.store.phase.kind, 'ready')
  assert.equal(h.poll.isActive.value, false)
})

test('closing a session during event connection cannot submit an update', async (t) => {
  const h = harness(t)
  await h.store.loadSystem()
  const pending = h.store.updateNow('3.2.0', 'stable')
  h.store.stopTracking()
  assert.equal(await pending, null)
  assert.equal(h.calls.includes('post'), false)
  assert.equal(h.poll.isActive.value, false)
  assert.equal(h.store.version, null)
})
