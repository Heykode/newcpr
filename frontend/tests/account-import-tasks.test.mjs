/* eslint-disable test/no-import-node-test -- these regressions use Node's built-in runner. */
import assert from 'node:assert/strict'
import { webcrypto } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'
import { renderToString } from 'vue/server-renderer'
import * as translations from './helpers/i18n.mjs'

const require = createRequire(import.meta.url)
const sourceRoot = new URL('../src/', import.meta.url)
const taskPath = 'views/accounts/composables/useAccountImportTasks.ts'
const onboardingPath = 'views/accounts/composables/useAccountOnboarding.ts'
const taskComponentPath = 'views/accounts/components/AccountImportTasks/'

function loader(dependencies = {}, globals = {}) {
  dependencies = { '@/i18n': translations, ...dependencies }
  const modules = new Map()
  function load(path) {
    const filename = path instanceof URL ? path : new URL(path, sourceRoot)
    if (modules.has(filename.href))
      return modules.get(filename.href)
    const exports = {}
    modules.set(filename.href, exports)
    const source = readFileSync(filename, 'utf8')
    const content = filename.pathname.endsWith('.vue')
      ? compileScript(parse(source, { filename: filename.pathname }).descriptor, {
        id: filename.pathname,
        inlineTemplate: true,
      }).content
      : source
    const { outputText } = ts.transpileModule(content, {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
    })
    runInNewContext(outputText, {
      exports,
      AbortController,
      TextEncoder,
      crypto: webcrypto,
      setTimeout,
      clearTimeout,
      ...globals,
      require(name) {
        if (name in dependencies)
          return dependencies[name]
        if (name.startsWith('@/') || name.startsWith('.')) {
          const path = name.endsWith('.vue') ? name : `${name}.ts`
          return load(name.startsWith('@/') ? new URL(path.slice(2), sourceRoot) : new URL(path, filename))
        }
        return require(name)
      },
    }, { filename: filename.pathname })
    return exports
  }
  return load
}

function deferred() {
  let resolve
  let reject
  const promise = new Promise((yes, no) => {
    resolve = yes
    reject = no
  })
  return { promise, resolve, reject }
}

async function flush() {
  for (let i = 0; i < 12; i++)
    await Promise.resolve()
  await vue.nextTick()
}

function task(taskId = 'task-a', overrides = {}) {
  return {
    taskId,
    createdAt: '2026-09-16T04:00:00Z',
    finishedAt: null,
    stopRequested: false,
    total: 2,
    counts: { pending: 1, running: 1, succeeded: 0, failed: 0, unknown: 0, skipped: 0, importedAccounts: 0 },
    items: [],
    ...overrides,
  }
}

function completed(taskId = 'task-a', overrides = {}) {
  return task(taskId, {
    finishedAt: '2026-09-16T04:00:01Z',
    counts: { pending: 0, running: 0, succeeded: 2, failed: 0, unknown: 0, skipped: 0, importedAccounts: 3 },
    ...overrides,
  })
}

function messages() {
  const errors = []
  const successes = []
  const warnings = []
  return {
    errors,
    successes,
    warnings,
    toast: { error: text => errors.push(text), success: text => successes.push(text), warning: text => warnings.push(text) },
  }
}

function mountOnboarding(t, api = {}, globals = {}) {
  const notifications = messages()
  const submissions = []
  const created = []
  const oauthStarts = []
  const oauthCompletions = []
  const enrollments = []
  const qualityApplications = []
  let reloads = 0
  const load = loader({
    '@/api': {
      async createAccountImportTask(input) {
        submissions.push(structuredClone(input))
        return api.create ? api.create(input) : task()
      },
      async startAccountOAuth(input, options) {
        oauthStarts.push(structuredClone(input))
        if (api.startOAuth)
          return api.startOAuth(input, options)
        return { flowId: 'flow-a', authorizationUrl: 'https://example.com/oauth', expiresAt: new Date(Date.now() + 60000).toISOString() }
      },
      async completeAccountOAuth(input, options) {
        oauthCompletions.push(structuredClone(input))
        if (api.completeOAuth)
          return api.completeOAuth(input, options)
        return { accountId: 'account-existing' }
      },
    },
    '@/api/request': { ApiError: class ApiError extends Error {} },
    '@/api/modules/relogin': {
      async enrollRelogin(input) {
        enrollments.push(structuredClone(input))
        return api.enroll ? api.enroll(input) : { ids: ['relogin-new'] }
      },
    },
    '@/api/modules/quality-ops': {
      async applyQualityTemplate(input) {
        qualityApplications.push(structuredClone(input))
        return [{ accountId: input.targets[0].accountId, ruleId: 'quality-rule', success: true, message: null }]
      },
    },
    '@/components/base/BaseToast': notifications,
  }, globals)
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load(onboardingPath).useAccountOnboarding({
    reload: async () => { reloads++ },
    onImportTaskCreated: result => created.push(result),
  }))
  function input(provider, mode, value) {
    state.openCreateAccount()
    state.createForm.value.provider = provider
    state.createForm.value.mode = mode
    state.createForm.value.step = 'import'
    if (mode !== 'oauth')
      state.createForm.value.importTexts[mode] = value
  }
  return { state, input, submissions, created, oauthStarts, oauthCompletions, enrollments, qualityApplications, notifications, reloads: () => reloads }
}

test('selecting Codex keeps the deployment exit for new imports and respects explicit template exits', async (t) => {
  const h = mountOnboarding(t)
  const { prefillAccountTemplate } = loader()('views/accounts/components/AccountCreateModal/template.ts')
  const form = h.state.createForm
  for (const [index, egressMode] of [undefined, 'unchanged', null, 'random_ipv6_fresh'].entries()) {
    h.state.openCreateAccount()
    if (egressMode !== undefined) {
      form.value = prefillAccountTemplate(form.value, {
        id: 'template-egress',
        revision: 1,
        config: { name: 'Exit', enabled: true, weight: 1, groupIds: [], requestProxySource: 'account', outboundProxyId: null, preserveOutboundProxy: false, egressMode },
      })
    }
    const exit = form.value.proxyMode
    form.value.provider = 'openai'
    assert.equal(form.value.proxyMode, exit)
    form.value.step = 'import'
    form.value.mode = 'access_token'
    form.value.importTexts.access_token = 'synthetic-input'
    await h.state.handleCreate()
    const [item] = h.submissions[index].items
    if (egressMode === undefined) {
      assert.equal(item.settings.defaultExitForNewOnly, true)
      for (const key of ['egressMode', 'requestProxySource', 'clearOutboundProxy'])
        assert.equal(key in item.settings, false)
    }
    else {
      assert.equal(item.settings.egressMode, egressMode)
      assert.equal(item.settings.requestProxySource, 'account')
      assert.equal(item.settings.clearOutboundProxy, true)
      assert.equal('defaultExitForNewOnly' in item.settings, false)
    }
    assert.equal(item.outboundProxyId, undefined)
  }
})

test('explicitly selecting deployment default remains an explicit route change', () => {
  const load = loader()
  const { emptyAccountCreateForm, accountImportSettings } = load('views/accounts/components/AccountCreateModal/model.ts')
  const form = { ...emptyAccountCreateForm(), provider: 'openai', outboundEdited: true }
  const settings = accountImportSettings(form, 'openai', { defaultExitForNewOnly: true })
  assert.equal(settings.clearOutboundProxy, true)
  assert.equal(settings.requestProxySource, 'account')
  assert.equal(settings.egressMode, 'unchanged')
  assert.equal('defaultExitForNewOnly' in settings, false)
})

test('Google RT wraps every line in its provider document and retains cost, template and proxy settings', async (t) => {
  const h = mountOnboarding(t)
  h.input('antigravity', 'refresh_token', ' synthetic-google-a \r\n\n synthetic-google-b ')
  Object.assign(h.state.createForm.value, {
    purchaseAmount: '12.50',
    salePrice: '0.375',
    purchaseCycleStart: '2026-11-01',
    importTemplate: { id: 'template-google', revision: 2, config: {} },
    proxyMode: 'proxy',
    proxyId: 'proxy-google',
    concurrencyLimit: '6',
    groupIds: ['group-google'],
  })
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 1)
  assert.equal(h.enrollments.length, 0)
  const body = h.submissions[0]
  assert.deepEqual(body.items.map(item => item.data), ['synthetic-google-a', 'synthetic-google-b'].map(refreshToken => ({
    provider: 'antigravity',
    version: 1,
    accounts: [{ refreshToken }],
  })))
  for (const item of body.items) {
    assert.equal(item.provider, 'antigravity')
    assert.equal(item.outboundProxyId, 'proxy-google')
    assert.deepEqual(item.template, { id: 'template-google', revision: 2 })
    assert.deepEqual(item.settings.purchaseCost, { amountCny: '12.50', salePriceCnyPerUsd: '0.375', cycleStart: '2026-11-01' })
    assert.equal(item.settings.concurrencyLimit, 6)
    assert.equal(item.settings.credentialProxyId, undefined)
    assert.equal(item.settings.egressMode, undefined)
  }
  h.state.clearCreate()
  assert.equal(h.state.createForm.value.importTexts.refresh_token, '')
})

test('Google RT rejects an empty or excessive batch before contacting the backend', async (t) => {
  for (const value of ['  \n', Array.from({ length: 201 }).fill('synthetic').join('\n')]) {
    const h = mountOnboarding(t)
    h.input('antigravity', 'refresh_token', value)
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 0)
    assert.equal(h.notifications.errors.length, 1)
  }
})

test('Google profile authorization only carries a local hint and clears it when changing platform', async (t) => {
  const h = mountOnboarding(t)
  h.state.openGoogleProfileAccount({ id: 'profile-synthetic', email: 'profile@example.invalid' })
  assert.equal(h.state.createForm.value.provider, 'antigravity')
  assert.equal(h.state.createForm.value.step, 'settings')
  h.state.createForm.value.step = 'import'
  await h.state.handleAuthorizeOAuth()
  assert.equal('googleProfile' in h.oauthStarts[0], false)
  h.state.createForm.value.provider = 'openai'
  assert.equal(h.state.createForm.value.googleProfile, undefined)
  h.state.openCreateAccount()
  assert.equal(h.state.createForm.value.googleProfile, undefined)
})

test('Google profile secrets ignore late responses after close, switch and scope disposal', async (t) => {
  const pending = []
  const timers = new Set()
  const load = loader({
    '@/api/modules/google-profiles': {
      getGoogleProfileMaterial(id, options) {
        const request = deferred()
        pending.push({ id, options, ...request })
        return request.promise
      },
      async getGoogleProfileTotp() { return { code: '123456', serverTime: 60, expiresAt: 90 } },
    },
  }, { performance: { now: () => 0 }, setInterval: (fn) => {
    timers.add(fn)
    return fn
  }, clearInterval: fn => timers.delete(fn) })
  const active = vue.ref(true)
  const id = vue.ref('a')
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load('views/accounts/composables/useGoogleProfileMaterial.ts').useGoogleProfileMaterial(() => id.value, () => active.value, () => {}))
  assert.equal(pending.length, 1)
  id.value = 'b'
  assert.equal(pending[0].options.signal.aborted, true)
  pending[0].resolve({ id: 'a', password: 'old' })
  await flush()
  assert.equal(state.material.value, null)
  pending[1].resolve({ id: 'b', password: 'current' })
  await flush()
  assert.equal(state.material.value.id, 'b')
  assert.equal(timers.size, 1)
  active.value = false
  assert.equal(timers.size, 0)
  assert.equal(state.material.value.password, 'current', 'exit content survives until actual unmount')
  active.value = true
  assert.equal(state.material.value, null, 'reopen clears old secrets before reading')
  scope.stop()
  pending[2].resolve({ id: 'b', password: 'late-after-unmount' })
  await flush()
  assert.equal(state.material.value, null)
  assert.equal(state.code.value, '')
})

test('Google profile stale-save conflicts preserve drafts and do not silently refresh revisions', async (t) => {
  let reads = 0
  const writes = []
  const load = loader({
    '@/api/modules/google-profiles': {
      async getGoogleProfileMaterial() {
        reads++
        return { id: 'a', email: 'test@example.invalid', revision: 3, password: 'saved', mfaSecret: 'fixture', notes: '' }
      },
      async getGoogleProfileTotp() { return { code: '123456', serverTime: 60, expiresAt: 90 } },
      async updateGoogleProfile(input) {
        writes.push(structuredClone(input))
        throw new Error('资料已修改')
      },
    },
  }, { performance: { now: () => 0 }, setInterval: () => 1, clearInterval: () => {} })
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load('views/accounts/composables/useGoogleProfileMaterial.ts').useGoogleProfileMaterial(() => 'a', () => true, () => assert.fail('failed save must not publish a change')))
  await flush()
  state.material.value.password = 'unsaved'
  await state.save()
  assert.equal(reads, 1)
  assert.equal(state.material.value.password, 'unsaved')
  assert.equal(state.material.value.revision, 3)
  assert.equal(writes[0].email, undefined)
  assert.equal(state.saving.value, false)
  assert.match(state.failure.value, /资料已修改/)
})

test('Google profile code copy cannot complete against a reopened or different profile', async (t) => {
  let now = 0
  const pendingCode = deferred()
  let codes = 0
  const load = loader({
    '@/api/modules/google-profiles': {
      async getGoogleProfileMaterial(id) { return { id, password: 'synthetic' } },
      getGoogleProfileTotp() {
        codes++
        if (codes === 2)
          return pendingCode.promise
        return Promise.resolve({ code: codes === 1 ? '123456' : '654321', serverTime: 60, expiresAt: 90 })
      },
    },
  }, { performance: { now: () => now }, setInterval: () => 1, clearInterval: () => {} })
  const id = vue.ref('a')
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load('views/accounts/composables/useGoogleProfileMaterial.ts').useGoogleProfileMaterial(() => id.value, () => true, () => {}))
  await flush()
  now = 31000
  const oldCopy = state.currentCode()
  id.value = 'b'
  await flush()
  assert.equal(state.code.value, '654321')
  pendingCode.resolve({ code: '222222', serverTime: 90, expiresAt: 120 })
  assert.equal(await oldCopy, '', 'a copy started for another profile must not copy its replacement code')
  assert.equal(await state.currentCode(), '654321')
})

test('Google profile expired codes refresh on copy and a failed refresh cannot copy the old code', async (t) => {
  let now = 0
  let codes = 0
  const load = loader({
    '@/api/modules/google-profiles': {
      async getGoogleProfileMaterial() { return { id: 'a', password: 'synthetic' } },
      async getGoogleProfileTotp() {
        codes++
        if (codes === 3)
          throw new Error('Temporary failure')
        return { code: codes === 1 ? '123456' : '654321', serverTime: 60, expiresAt: 90 }
      },
    },
  }, { performance: { now: () => now }, setInterval: () => 1, clearInterval: () => {} })
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load('views/accounts/composables/useGoogleProfileMaterial.ts').useGoogleProfileMaterial(() => 'a', () => true, () => {}))
  await flush()
  assert.equal(await state.currentCode(), '123456')
  now = 31000
  assert.equal(await state.currentCode(), '654321')
  now = 62000
  assert.equal(await state.currentCode(), '')
  assert.equal(state.code.value, '')
  assert.match(state.codeFailure.value, /Temporary failure/)
})

test('2FA enrollment submits one durable intent and clears secrets after acceptance', async (t) => {
  const h = mountOnboarding(t)
  h.input('openai', 'two_fa', 'test@example.invalid----test-password----JBSWY3DPEHPK3PXP')
  h.state.createForm.value.importTemplate = { id: 'ignored-template', revision: 1, config: { enabled: false } }
  h.state.createForm.value.qualityTemplate = { id: 'quality-template', revision: 4, name: '监测模板', config: {} }
  Object.assign(h.state.createForm.value, { applyExcel: true, excelEnabled: true, excel403Action: 'disable_excel', proxyMode: 'proxy', proxyId: 'proxy-fixture', replaceExisting2fa: true })
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 0)
  assert.equal(h.enrollments.length, 1)
  assert.equal(h.enrollments[0].outboundProxyId, 'proxy-fixture')
  assert.equal(h.enrollments[0].replaceExisting, true)
  assert.equal('template' in h.enrollments[0], false)
  assert.deepEqual(h.enrollments[0].qualityTemplate, { id: 'quality-template', revision: 4 })
  assert.equal(h.enrollments[0].settings.enabled, true)
  assert.deepEqual([...h.state.enrollmentIds.value], ['relogin-new'])
  assert.equal(h.state.showCreateModal.value, false)
  assert.notEqual(h.state.createForm.value.importTexts.two_fa, '')
  h.state.clearCreate()
  assert.equal(h.state.createForm.value.importTexts.two_fa, '')
})

test('2FA import keeps cost entered before template and provider selection', async (t) => {
  const { prefillAccountTemplate } = loader()('views/accounts/components/AccountCreateModal/template.ts')
  for (const amount of ['50.125', '0', '']) {
    const h = mountOnboarding(t)
    h.state.openCreateAccount()
    Object.assign(h.state.createForm.value, { purchaseAmount: amount, purchaseCycleStart: '2026-01-31' })
    h.state.createForm.value = prefillAccountTemplate(h.state.createForm.value, {
      id: 'template-cost',
      revision: 1,
      config: { name: 'Cost import', enabled: false, concurrencyLimit: 3, weight: 7, groupIds: [], preserveOutboundProxy: true, outboundProxyId: null },
    })
    h.state.createForm.value.provider = 'openai'
    h.state.createForm.value.step = 'import'
    h.state.createForm.value.mode = 'two_fa'
    h.state.createForm.value.importTexts.two_fa = 'test@example.invalid----test-password----JBSWY3DPEHPK3PXP'
    await h.state.handleCreate()
    assert.equal(h.enrollments.length, 1)
    const settings = h.enrollments[0].settings
    if (amount)
      assert.deepEqual(settings.purchaseCost, { amountCny: amount, cycleStart: '2026-01-31' })
    else
      assert.equal('purchaseCost' in settings, false)
    assert.equal(settings.enabled, false)
    assert.equal(settings.concurrencyLimit, 3)
    assert.equal(settings.weight, 7)
  }
})

test('failed enrollment preserves the form without assuming the account was created', async (t) => {
  const h = mountOnboarding(t, {
    enroll: async () => {
      throw new Error('queue paused')
    },
  })
  h.input('openai', 'two_fa', 'test@example.invalid----test-password----JBSWY3DPEHPK3PXP')
  await h.state.handleCreate()
  assert.equal(h.state.showCreateModal.value, true)
  assert.equal(h.state.enrollmentIds.value.length, 0)
  assert.equal(h.reloads(), 0)
})

test('credential imports freeze template revision while submitting the final editable settings', async (t) => {
  const h = mountOnboarding(t)
  h.input('openai', 'access_token', 'first-token\nsecond-token')
  const template = { id: 'shared-template', revision: 7, config: { enabled: false, groupIds: ['group-a'] } }
  h.state.createForm.value.importTemplate = template
  Object.assign(h.state.createForm.value, { customName: 'Batch name', weight: '31', proxyMode: 'proxy', proxyId: 'edited-proxy' })
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 1)
  for (const item of h.submissions[0].items) {
    assert.deepEqual(item.template, { id: 'shared-template', revision: 7 })
    assert.equal('config' in item.template, false)
    assert.equal(item.outboundProxyId, 'edited-proxy')
    assert.equal(item.templateSettingsOverride, true)
    assert.equal(item.settings.weight, 31)
    assert.equal('overwrite' in item, false)
    assert.equal(item.settings.customName, 'Batch name')
  }
  template.revision = 8
  assert.equal(h.submissions[0].items[0].template.revision, 7)
  h.state.clearCreate()
  assert.equal(h.state.createForm.value.importTemplate, null)
})

test('first-step template prefill copies present settings and later edits win', () => {
  const load = loader()
  const { emptyAccountCreateForm, accountImportSettings, accountCreateEgress } = load('views/accounts/components/AccountCreateModal/model.ts')
  const { prefillAccountTemplate } = load('views/accounts/components/AccountCreateModal/template.ts')
  const base = emptyAccountCreateForm()
  Object.assign(base, { provider: 'openai', customName: 'Keep name', purchaseAmount: '12', salePrice: '0.40', excelRecoveryInterval: '37' })
  const selected = vue.reactive({
    id: 'template-prefill',
    revision: 3,
    config: {
      name: 'Not an account name',
      platformIcon: 'DeepSeek',
      enabled: false,
      concurrencyLimit: 4,
      weight: 8,
      groupIds: ['group-a'],
      modelAccess: { mode: 'denylist', models: ['model-a'] },
      responsesUpstream: 'excel',
      excelModels: ['model-b'],
      excelCacheCreationAsInput: false,
      excelIgnoreEncryptedContent: true,
      excel403Action: 'disable_excel',
      preserveOutboundProxy: false,
      outboundProxyId: 'template-proxy',
      requestProxySource: 'account',
      egressMode: 'unchanged',
    },
  })
  const form = prefillAccountTemplate(base, selected)
  assert.equal(form.step, 'settings')
  assert.equal(form.customName, 'Keep name')
  assert.equal(form.purchaseAmount, '12')
  assert.equal(form.salePrice, '0.40')
  assert.equal(form.platformIcon, 'DeepSeek')
  assert.equal(form.enabled, false)
  assert.equal(form.concurrencyLimit, '4')
  assert.equal(form.weight, '8')
  assert.deepEqual([...form.groupIds], ['group-a'])
  assert.equal(form.proxyMode, 'proxy')
  assert.equal(form.proxyId, 'template-proxy')
  form.groupIds.push('group-b')
  form.modelAccess.models.push('model-c')
  assert.equal(selected.config.groupIds.length, 1)
  assert.equal(selected.config.modelAccess.models.length, 1)
  Object.assign(form, { weight: '17', concurrencyLimit: '6', proxyId: 'manual-proxy', excelIgnoreEncryptedContent: false })
  const settings = accountImportSettings(form)
  assert.equal(settings.weight, 17)
  assert.equal(settings.concurrencyLimit, 6)
  assert.equal(accountCreateEgress(form, true).outboundProxyId, 'manual-proxy')
  assert.equal(settings.platformIcon, 'DeepSeek')
  form.platformIcon = undefined
  assert.equal('platformIcon' in accountImportSettings(form), false)
  const cleared = prefillAccountTemplate(form, null)
  assert.equal(cleared.importTemplate, null)
  assert.equal(cleared.weight, '17')
  assert.equal(cleared.proxyId, 'manual-proxy')
})

test('template blanks survive import prefill and explicit edits win, including weight one', () => {
  const load = loader()
  const { emptyAccountCreateForm, accountImportSettings } = load('views/accounts/components/AccountCreateModal/model.ts')
  const { prefillAccountTemplate } = load('views/accounts/components/AccountCreateModal/template.ts')
  const base = { ...emptyAccountCreateForm(), provider: 'openai' }
  const template = { id: 'blank', revision: 1, config: { name: 'Blank', enabled: true, concurrencyLimit: null, weight: null, groupIds: [], preserveOutboundProxy: true } }
  const form = prefillAccountTemplate({ ...base, concurrencyLimit: '50', weight: '20' }, template)
  assert.equal(form.concurrencyLimit, '')
  assert.equal(form.weight, '')
  assert.equal(accountImportSettings(form).preserveBlankScheduling, true)
  assert.equal(accountImportSettings(form).weight, null)
  assert.equal(accountImportSettings(form).concurrencyLimit, null)
  const cleared = prefillAccountTemplate(form, null)
  assert.equal(accountImportSettings(cleared).weight, 1)
  assert.equal('preserveBlankScheduling' in accountImportSettings(cleared), false)
  form.weight = '1'
  assert.equal(accountImportSettings(form).weight, 1)
  assert.equal(accountImportSettings(form).concurrencyLimit, null)
  form.weight = ''
  form.concurrencyLimit = '50'
  assert.equal(accountImportSettings(form).weight, null)
  assert.equal(accountImportSettings(form).concurrencyLimit, 50)
  assert.throws(() => accountImportSettings({ ...base, weight: '' }))
})

test('partial and legacy templates preserve optional settings and exact exits until edited', () => {
  const load = loader()
  const { emptyAccountCreateForm, accountImportSettings, accountCreateEgress } = load('views/accounts/components/AccountCreateModal/model.ts')
  const { prefillAccountTemplate } = load('views/accounts/components/AccountCreateModal/template.ts')
  const base = emptyAccountCreateForm()
  Object.assign(base, { provider: 'openai', applyExcel: true, excelEnabled: true, excelModels: 'existing-model', modelAccess: { mode: 'allowlist', models: ['existing-model'] } })
  const template = { id: 'legacy', revision: 1, config: { name: 'Legacy', enabled: true, concurrencyLimit: null, weight: 1, groupIds: [], outboundProxyId: null } }
  const legacy = prefillAccountTemplate(base, template)
  assert.equal(legacy.excelModels, 'existing-model')
  assert.equal(legacy.modelAccess, base.modelAccess)
  assert.equal(legacy.proxyMode, 'legacy')
  assert.equal(accountImportSettings(legacy).clearOutboundProxy, true)
  assert.equal('egressMode' in accountImportSettings(legacy), false)
  assert.equal('requestProxySource' in accountImportSettings(legacy), false)
  legacy.proxyMode = 'direct'
  assert.equal(accountImportSettings(legacy).egressMode, 'unchanged')
  const preserve = prefillAccountTemplate(base, { ...template, config: { ...template.config, preserveOutboundProxy: true } })
  assert.equal(preserve.proxyMode, 'preserve')
  assert.equal('clearOutboundProxy' in accountImportSettings(preserve), false)
  const pool = prefillAccountTemplate(base, { ...template, config: { ...template.config, preserveOutboundProxy: true, requestProxySource: 'proxy_pool' } })
  assert.equal(pool.proxyMode, 'proxy_pool')
  assert.equal(accountImportSettings(pool).requestProxySource, 'proxy_pool')
  assert.equal('clearOutboundProxy' in accountImportSettings(pool), false)
  assert.throws(() => accountCreateEgress(pool, false), /仅支持/)
  pool.proxyMode = 'direct'
  assert.equal(accountCreateEgress(pool, false).outboundProxyId, '')
})

test('batch imports retain compatible template exits and scope maintenance proxy to OpenAI items', async (t) => {
  const h = mountOnboarding(t)
  const { prefillAccountTemplate } = loader()('views/accounts/components/AccountCreateModal/template.ts')
  h.state.openCreateAccount()
  h.state.createForm.value = prefillAccountTemplate({
    ...h.state.createForm.value,
    provider: 'openai',
  }, {
    id: 'preserve-template',
    revision: 1,
    config: { name: 'Preserve', enabled: true, weight: 1, groupIds: [], preserveOutboundProxy: true },
  })
  h.state.createForm.value.provider = 'batch'
  await flush()
  assert.equal(h.state.createForm.value.proxyMode, 'preserve')
  h.state.createForm.value.mode = 'json'
  h.state.createForm.value.step = 'import'
  h.state.createForm.value.importTexts.json = JSON.stringify({ documents: [
    { provider: 'openai', document: {} },
    { provider: 'xai', document: {} },
  ] })
  h.state.createForm.value.credentialProxyId = 'maintenance-proxy'
  await h.state.handleCreate()
  const [openai, xai] = h.submissions[0].items
  assert.equal(openai.settings.credentialProxyId, 'maintenance-proxy')
  assert.equal('credentialProxyId' in xai.settings, false)
  for (const item of [openai, xai]) {
    assert.equal('clearOutboundProxy' in item.settings, false)
    assert.equal('defaultExitForNewOnly' in item.settings, false)
  }

  h.input('batch', 'json', JSON.stringify({ documents: [
    { provider: 'openai', document: {} },
    { provider: 'xai', document: {} },
  ] }))
  await h.state.handleCreate()
  const [newOpenai, newXai] = h.submissions[1].items
  assert.equal(newOpenai.settings.defaultExitForNewOnly, true)
  for (const key of ['clearOutboundProxy', 'egressMode', 'requestProxySource'])
    assert.equal(key in newXai.settings, false)
  assert.equal('defaultExitForNewOnly' in newXai.settings, false)
})

test('batch import keeps an incompatible explicit template exit and rejects affected documents', async (t) => {
  const h = mountOnboarding(t)
  const { prefillAccountTemplate } = loader()('views/accounts/components/AccountCreateModal/template.ts')
  h.state.openCreateAccount()
  h.state.createForm.value = prefillAccountTemplate({
    ...h.state.createForm.value,
    provider: 'openai',
  }, {
    id: 'ipv6-template',
    revision: 1,
    config: {
      name: 'IPv6',
      enabled: true,
      weight: 1,
      groupIds: [],
      preserveOutboundProxy: false,
      egressMode: 'random_ipv6_reuse',
    },
  })
  h.state.createForm.value.provider = 'batch'
  await flush()
  assert.equal(h.state.createForm.value.proxyMode, 'ipv6')
  h.state.createForm.value.mode = 'json'
  h.state.createForm.value.step = 'import'
  h.state.createForm.value.importTexts.json = JSON.stringify({ documents: [
    { provider: 'openai', document: {} },
    { provider: 'xai', document: {} },
  ] })
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 0)
  assert.equal(h.notifications.errors.length, 1)
})

test('omitted template retains manual settings and template-only changes get a new submission ID', async (t) => {
  const h = mountOnboarding(t, {
    create: async () => {
      throw new Error('response unavailable')
    },
  })
  h.input('openai', 'access_token', 'synthetic-input')
  Object.assign(h.state.createForm.value, { weight: '29', proxyMode: 'proxy', proxyId: 'proxy-input' })
  await h.state.handleCreate()
  assert.equal('template' in h.submissions[0].items[0], false)
  assert.equal(h.submissions[0].items[0].settings.weight, 29)
  assert.equal(h.submissions[0].items[0].outboundProxyId, 'proxy-input')
  h.state.createForm.value.importTemplate = { id: 'shared-template', revision: 1, config: {} }
  await h.state.handleCreate()
  await h.state.handleCreate()
  assert.notEqual(h.submissions[0].submissionId, h.submissions[1].submissionId)
  assert.equal(h.submissions[1].submissionId, h.submissions[2].submissionId)
  h.state.createForm.value.importTemplate.revision = 2
  await h.state.handleCreate()
  assert.notEqual(h.submissions[2].submissionId, h.submissions[3].submissionId)
})

test('mixed imports reject OpenAI-only template State before submitting any items', async (t) => {
  const h = mountOnboarding(t)
  h.input('batch', 'json', JSON.stringify({ documents: [
    { provider: 'openai', document: {} },
    { provider: 'xai', document: {} },
  ] }))
  h.state.createForm.value.importTemplate = { id: 'state-template', revision: 1, config: { turnStateInjectionEnabled: true } }
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 0)
  assert.equal(h.state.showCreateModal.value, true)
  assert.equal(h.notifications.errors.length, 1)
  h.state.createForm.value.importTemplate.config.turnStateInjectionEnabled = false
  await h.state.handleCreate()
  assert.equal(h.submissions[0].items.length, 2)
})

function mountTasks(t, api = {}) {
  const mounted = []
  const timers = new Map()
  const requests = { list: [], detail: [], stop: [] }
  const notifications = messages()
  let nextTimer = 0
  let reloads = 0
  const load = loader({
    'vue': { ...vue, onMounted: fn => mounted.push(fn) },
    '@/api': {
      getAccountImportTasks(options) {
        const entry = { ...deferred(), options }
        requests.list.push(entry)
        return entry.promise
      },
      getAccountImportTask(input, options) {
        const entry = { ...deferred(), input, options }
        requests.detail.push(entry)
        return entry.promise
      },
      stopAccountImportTask(input) {
        const entry = { ...deferred(), input }
        requests.stop.push(entry)
        return entry.promise
      },
    },
    '@/api/request': { ApiError: class ApiError extends Error {} },
    '@/components/base/BaseToast': notifications,
  }, {
    setTimeout(callback, delay) {
      const id = ++nextTimer
      timers.set(id, { callback, delay })
      return id
    },
    clearTimeout: id => timers.delete(id),
  })
  const scope = vue.effectScope()
  t.after(() => scope.stop())
  const state = scope.run(() => load(taskPath).useAccountImportTasks({
    reload: async () => {
      reloads++
      await api.reload?.()
    },
  }))
  return {
    state,
    scope,
    timers,
    requests,
    notifications,
    reloads: () => reloads,
    mount: () => mounted.forEach(fn => fn()),
    async list(items) {
      requests.list.at(-1).resolve({ items })
      await flush()
    },
    async detail(result) {
      requests.detail.at(-1).resolve(result)
      await flush()
    },
    tick() {
      assert.equal(timers.size, 1)
      const [id, timer] = [...timers][0]
      timers.delete(id)
      timer.callback()
      return timer.delay
    },
  }
}

test('account task APIs match upstream methods, body/query fields and read cancellation', async () => {
  const requests = []
  const request = async (config) => {
    requests.push(config)
    return {}
  }
  const load = loader({
    '../constants': { API_BASE_URL: '' },
    '../request': request,
    '../../request': request,
  })
  const api = load('api/modules/accounts.ts')
  const signal = new AbortController().signal
  const payload = { submissionId: '11111111-1111-4111-8111-111111111111', items: [{ provider: 'openai', data: {} }] }
  await api.createAccountImportTask(payload)
  await api.getAccountImportTasks({ silent: true, signal })
  await api.getAccountImportTask({ taskId: 'task-a' }, { silent: true, signal })
  await api.stopAccountImportTask({ taskId: 'task-a' })
  await api.importAccounts({ provider: 'openai', data: { accounts: [] } })
  assert.deepEqual(requests.map(({ url, method }) => [url, method]), [
    ['/api/admin/accounts/import-tasks', 'POST'],
    ['/api/admin/accounts/import-tasks', 'GET'],
    ['/api/admin/accounts/import-tasks/detail', 'GET'],
    ['/api/admin/accounts/import-tasks/stop', 'POST'],
    ['/api/admin/accounts/import', 'POST'],
  ])
  assert.equal(requests[0].data, payload)
  assert.equal(requests[0].params, undefined)
  assert.deepEqual(requests[2].params, { taskId: 'task-a' })
  assert.deepEqual(requests[3].data, { taskId: 'task-a' })
  for (const request of requests.slice(1, 3)) {
    assert.equal(request.silent, true)
    assert.equal(request.signal, signal)
  }
})

for (const mode of ['access_token', 'refresh_token']) {
  test(`${mode} submits one document per nonempty line with existing settings and no client token loop`, async (t) => {
    const h = mountOnboarding(t)
    h.input('openai', mode, ' synthetic-a \r\n \n synthetic-b\nsynthetic-a ')
    Object.assign(h.state.createForm.value, {
      customName: '  Import batch  ',
      enabled: false,
      turnStateInjectionEnabled: true,
      concurrencyLimit: '7',
      rpmLimit: '0',
      weight: '23',
      groupIds: ['group-a', 'group-a', 'group-b'],
      proxyMode: 'proxy',
      proxyId: ' proxy-a ',
    })
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 1)
    const body = h.submissions[0]
    assert.match(body.submissionId, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)
    const key = mode === 'access_token' ? 'accessToken' : 'refreshToken'
    assert.deepEqual(body.items, ['synthetic-a', 'synthetic-b', 'synthetic-a'].map(value => ({
      provider: 'openai',
      data: { accounts: [{ [key]: value }] },
      settings: { customName: 'Import batch', enabled: false, concurrencyLimit: 7, rpmLimit: 0, weight: 23, groupIds: ['group-a', 'group-b'], requestProxySource: 'account', egressMode: 'unchanged' },
      outboundProxyId: 'proxy-a',
    })))
    assert.equal(h.created.length, 1)
    assert.equal(h.state.showCreateModal.value, false)
    assert.notEqual(h.state.createForm.value.importTexts[mode], '')
    h.state.clearCreate()
    assert.equal(h.state.createForm.value.importTexts[mode], '')
    assert.equal(Object.hasOwn(h.state.createForm.value, 'turnStateInjectionEnabled'), false)
    assert.equal(h.state.createForm.value.customName, '')
    assert.equal(h.reloads(), 0, 'creation is not proof of account persistence')
    assert.deepEqual(h.notifications.errors, [])
  })
}

test('JSON documents retain metadata and provider filtering while splitting OpenAI accounts', async (t) => {
  const openai = { version: 1, metadata: { keep: true }, accounts: [{ accessToken: 'synthetic-a' }, { refreshToken: 'synthetic-b' }] }
  const xai = { provider: 'xai', accounts: [{ refreshToken: 'synthetic-c' }] }
  const mixed = { documents: [{ provider: 'openai', document: openai }, { provider: 'xai', document: xai }] }
  const split = openai.accounts.map(account => ({ ...openai, accounts: [account] }))
  for (const [provider, input, documents] of [
    ['openai', openai, split],
    ['xai', xai, [xai]],
    ['openai', mixed, split],
    ['xai', mixed, [xai]],
    ['batch', mixed, [...split, xai]],
  ]) {
    const h = mountOnboarding(t)
    h.input(provider, 'json', JSON.stringify(input))
    h.state.createForm.value.customName = '  JSON batch  '
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 1)
    assert.deepEqual(h.submissions[0].items.map(entry => entry.data), documents)
    assert.deepEqual(h.submissions[0].items.map(entry => entry.provider), provider === 'batch' ? ['openai', 'openai', 'xai'] : documents.map(() => provider))
    assert.ok(h.submissions[0].items.every(entry => entry.outboundProxyId === undefined))
    assert.ok(h.submissions[0].items.every(entry => entry.settings.customName === 'JSON batch'))
  }
})

test('versioned CPR files preserve registration and reject invalid envelopes before submitting', async (t) => {
  const entry = { authenticationKind: 'siwc', credentials: { clientId: 'fixture', schemaVersion: 2 } }
  const document = { provider: 'openai', accounts: [entry] }
  for (const data of [
    { version: 2, documents: [document] },
    { version: 1, documents: [{ ...document, document: {} }] },
    { version: 1, documents: [{ ...document, accounts: [entry, { ...entry, credentials: { schemaVersion: 3 } }] }] },
    { version: 1, documents: [{ ...document, accounts: [] }] },
  ]) {
    const h = mountOnboarding(t)
    h.input('batch', 'json', JSON.stringify(data))
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 0)
    assert.equal(h.notifications.errors.length, 1)
  }
  for (const provider of ['batch', 'openai']) {
    const h = mountOnboarding(t)
    h.input(provider, 'json', JSON.stringify({ version: 1, documents: [document] }))
    await h.state.handleCreate()
    assert.deepEqual(h.submissions[0].items[0].data, { accounts: [entry] })
  }
})

test('blank batch import names are omitted from every account setting', async (t) => {
  for (const name of ['', '   ']) {
    const h = mountOnboarding(t)
    h.input('openai', 'access_token', 'synthetic-a\nsynthetic-b')
    h.state.createForm.value.customName = name
    await h.state.handleCreate()
    assert.equal(h.submissions[0].items.length, 2)
    assert.ok(h.submissions[0].items.every(entry => !Object.hasOwn(entry.settings, 'customName')))
  }
})

test('imports omit retired State and never reset the existing Excel route', async (t) => {
  for (const enabled of [false, true]) {
    const h = mountOnboarding(t)
    h.input('batch', 'json', JSON.stringify({
      documents: ['openai', 'xai'].map(provider => ({ provider, document: { accounts: [] } })),
    }))
    assert.equal(Object.hasOwn(h.state.createForm.value, 'turnStateInjectionEnabled'), false)
    h.state.createForm.value.turnStateInjectionEnabled = enabled
    await h.state.handleCreate()
    const [openai, xai] = h.submissions[0].items
    assert.equal(Object.hasOwn(openai.settings, 'turnStateInjectionEnabled'), false)
    assert.equal(Object.hasOwn(openai.settings, 'responsesUpstream'), false)
    assert.equal(Object.hasOwn(xai.settings, 'turnStateInjectionEnabled'), false)
  }
})

test('double submit is blocked and an uncertain POST keeps the same ID until form changes or closes', async (t) => {
  const replies = []
  const h = mountOnboarding(t, { create: () => {
    const reply = deferred()
    replies.push(reply)
    return reply.promise
  } })
  h.input('openai', 'refresh_token', 'synthetic-a')
  const first = h.state.handleCreate()
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 1)
  assert.equal(h.state.creatingAccount.value, true)
  replies[0].reject(new Error('response lost'))
  await first
  assert.equal(h.state.showCreateModal.value, true)
  assert.equal(h.state.creatingAccount.value, false)
  await flush()
  assert.equal(h.submissions.length, 1, 'no automatic token replay after timeout')
  const retry = h.state.handleCreate()
  assert.equal(h.submissions[1].submissionId, h.submissions[0].submissionId)
  replies[1].reject(new Error('still unavailable'))
  await retry
  h.state.createForm.value.groupIds.push('group-new')
  const changed = h.state.handleCreate()
  assert.notEqual(h.submissions[2].submissionId, h.submissions[1].submissionId)
  replies[2].reject(new Error('unavailable'))
  await changed
  h.state.showCreateModal.value = false
  h.input('openai', 'refresh_token', 'synthetic-a')
  const reopened = h.state.handleCreate()
  assert.notEqual(h.submissions[3].submissionId, h.submissions[2].submissionId)
  replies[3].resolve(task())
  await reopened
  assert.equal(h.created.length, 1)
})

test('uncertain token submission survives back/continue, normalized whitespace and unused form changes on HTTP', async (t) => {
  const storage = new Proxy({}, {
    get() {
      throw new Error('must not persist submission material')
    },
  })
  const h = mountOnboarding(t, {
    create: async () => {
      throw new Error('accepted response lost')
    },
  }, {
    crypto: { getRandomValues: bytes => webcrypto.getRandomValues(bytes) },
    localStorage: storage,
    sessionStorage: storage,
  })
  h.input('openai', 'refresh_token', 'synthetic-a\nsynthetic-b')
  Object.assign(h.state.createForm.value, { groupIds: ['group-a'], concurrencyLimit: '2', weight: '3' })
  await h.state.handleCreate()
  const original = h.submissions[0]
  const changes = [
    (form) => {
      form.step = 'settings'
    },
    (form) => {
      form.step = 'import'
    },
    (form) => {
      form.importTexts.refresh_token = '\n synthetic-a \r\n \n synthetic-b \n'
    },
    (form) => {
      form.importTexts.access_token = 'unused-synthetic-token'
    },
    (form) => {
      form.importTexts.json = '{invalid unused JSON'
    },
    (form) => {
      form.oauthCallback = 'unused-callback'
    },
    (form) => {
      form.proxyId = 'unused-proxy'
    },
    (form) => {
      form.weight = ' 03 '
    },
    (form) => {
      form.concurrencyLimit = ' 02 '
    },
    (form) => {
      form.groupIds.push('group-a')
    },
  ]
  for (const change of changes) {
    change(h.state.createForm.value)
    await h.state.handleCreate()
    assert.deepEqual(h.submissions.at(-1), original)
  }
  h.state.createForm.value.weight = 'invalid'
  const count = h.submissions.length
  await h.state.handleCreate()
  assert.equal(h.submissions.length, count)
  h.state.createForm.value.weight = '3'
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.at(-1), original, 'temporary invalid edits cannot discard uncertain submission identity')
  assert.equal(h.created.length, 0)
})

test('semantic JSON retries preserve IDs through formatting, key order, mode and filtered documents', async (t) => {
  const h = mountOnboarding(t, {
    create: async () => {
      throw new Error('response lost')
    },
  })
  h.input('openai', 'json', '{"meta":{"a":1,"b":2},"accounts":[{"refreshToken":"synthetic-a"}]}')
  await h.state.handleCreate()
  const first = h.submissions[0]
  h.state.createForm.value.importTexts.json = `{
    "accounts": [{"refreshToken": "synthetic-a"}],
    "meta": {"b": 2, "a": 1}
  }`
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.at(-1), first)
  h.state.createForm.value.importTexts.json = JSON.stringify({
    documents: [
      { provider: 'xai', document: { accounts: [{ refreshToken: 'unused-synthetic-token' }] } },
      { provider: 'openai', document: { meta: { b: 2, a: 1 }, accounts: [{ refreshToken: 'synthetic-a' }] } },
    ],
  })
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.at(-1), first, 'unselected providers do not affect the effective request')

  h.input('openai', 'refresh_token', 'synthetic-a')
  await h.state.handleCreate()
  const token = h.submissions.at(-1)
  h.state.createForm.value.mode = 'json'
  h.state.createForm.value.importTexts.json = '{"accounts":[{"refreshToken":"synthetic-a"}]}'
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.at(-1), token, 'mode changes alone do not change an equivalent wire payload')
})

test('every effective payload change renews the submission ID while proxy trimming does not', async (t) => {
  const h = mountOnboarding(t, {
    create: async () => {
      throw new Error('response lost')
    },
  })
  h.input('openai', 'refresh_token', 'synthetic-a')
  await h.state.handleCreate()
  const changes = [
    (form) => {
      form.importTexts.refresh_token = 'synthetic-b'
    },
    (form) => {
      form.enabled = false
    },
    (form) => {
      form.weight = '7'
    },
    (form) => {
      form.concurrencyLimit = '4'
    },
    (form) => {
      form.groupIds = ['group-a']
    },
    (form) => {
      Object.assign(form, { proxyMode: 'proxy', proxyId: 'proxy-a' })
    },
    (form) => {
      form.proxyId = 'proxy-b'
    },
    (form) => {
      form.proxyMode = 'direct'
    },
    (form) => {
      form.mode = 'json'
      form.importTexts.json = '{"accounts":[{"refreshToken":"synthetic-b"}],"metadata":"new"}'
    },
    (form) => {
      form.provider = 'xai'
      // Provider changes replace the form through its synchronous watcher.
      h.state.createForm.value.mode = 'json'
      h.state.createForm.value.importTexts.json = '{"accounts":[{"refreshToken":"synthetic-b"}],"metadata":"new"}'
    },
  ]
  for (const change of changes) {
    const before = h.submissions.at(-1).submissionId
    change(h.state.createForm.value)
    await h.state.handleCreate()
    assert.notEqual(h.submissions.at(-1).submissionId, before)
  }
  Object.assign(h.state.createForm.value, { proxyMode: 'proxy', proxyId: 'proxy-a' })
  await h.state.handleCreate()
  const proxy = h.submissions.at(-1)
  h.state.createForm.value.proxyId = ' proxy-a '
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.at(-1), proxy)
})

test('invalid input never submits and JSON accounts are submitted in bounded batches', async (t) => {
  const invalid = [
    ['openai', 'access_token', ' \n '],
    ['openai', 'refresh_token', Array.from({ length: 201 }).fill('synthetic-a').join('\n')],
    ['openai', 'json', '{'],
    ['openai', 'json', 'null'],
    ['openai', 'json', '[]'],
    ['batch', 'json', '{"accounts":[]}'],
    ['batch', 'json', '{"documents":[]}'],
    ['batch', 'json', '{"documents":[{"provider":"other","document":{}}]}'],
    ['batch', 'json', '{"documents":[{"provider":"xai","document":null}]}'],
    ['openai', 'json', '{"documents":[{"provider":"xai","document":{}}]}'],
  ]
  for (const [provider, mode, input] of invalid) {
    const h = mountOnboarding(t)
    h.input(provider, mode, input)
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 0, `${provider} ${mode}`)
    assert.equal(h.notifications.errors.length, 1)
    assert.equal(h.state.showCreateModal.value, true)
  }
  const h = mountOnboarding(t)
  h.input('openai', 'access_token', Array.from({ length: 200 }).fill('synthetic-a').join('\n'))
  await h.state.handleCreate()
  assert.equal(h.submissions[0].items.length, 200)
  h.input('openai', 'json', JSON.stringify({ accounts: Array.from({ length: 201 }, () => ({ accessToken: 'synthetic-a' })) }))
  await h.state.handleCreate()
  assert.equal(h.submissions[1].items.length, 200)
  assert.equal(h.submissions[2].items.length, 1)
  for (const values of [{ proxyMode: 'proxy', proxyId: '' }, { weight: 'invalid' }]) {
    h.input('openai', 'access_token', 'synthetic-a')
    Object.assign(h.state.createForm.value, values)
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 3)
  }
})

test('partial batch submission keeps the retry form and opens progress only after all batches are confirmed', async (t) => {
  let calls = 0
  const h = mountOnboarding(t, { create: async (input) => {
    if (++calls === 2)
      throw new Error('second batch response lost')
    return task(input.submissionId)
  } })
  h.input('openai', 'json', JSON.stringify({
    accounts: Array.from({ length: 201 }, (_, index) => ({ refreshToken: `synthetic-${index}` })),
  }))
  await h.state.handleCreate()
  assert.deepEqual(h.submissions.map(body => body.items.length), [200, 1])
  assert.equal(h.state.showCreateModal.value, true)
  assert.equal(h.created.length, 0, 'do not stack progress over the retry form')
  await h.state.handleCreate()
  assert.equal(h.submissions.length, 3, 'confirmed first batch must not be resubmitted')
  assert.deepEqual(h.submissions[2], h.submissions[1])
  assert.equal(h.state.showCreateModal.value, false)
  assert.equal(h.created.length, 1)
  assert.equal(h.created[0].taskId, h.submissions[1].submissionId)
})

test('OAuth expiry warns only for the current open flow and clears timers on dismissal', async (t) => {
  const timers = new Map()
  let timerId = 0
  let flowId = 0
  const h = mountOnboarding(t, {
    startOAuth: () => ({ flowId: `flow-${++flowId}`, authorizationUrl: 'https://example.com/oauth', expiresAt: new Date(Date.now() + 60000).toISOString() }),
  }, {
    setTimeout: (callback, delay) => {
      const id = ++timerId
      timers.set(id, { callback, delay })
      return id
    },
    clearTimeout: id => timers.delete(id),
  })
  h.input('openai', 'oauth')
  await h.state.handleAuthorizeOAuth()
  const old = [...timers.values()][0]
  assert.ok(old.delay > 0 && old.delay <= 60000)
  await h.state.handleAuthorizeOAuth()
  assert.equal(timers.size, 1)
  old.callback()
  assert.equal(h.notifications.warnings.length, 0)
  const current = [...timers.values()][0]
  current.callback()
  assert.equal(h.notifications.warnings.length, 1)
  h.state.showCreateModal.value = false
  assert.equal(timers.size, 0)
  current.callback()
  assert.equal(h.notifications.warnings.length, 1)
})

test('changing maintenance egress discards both the current OAuth callback and a late link', async (t) => {
  let finish
  const h = mountOnboarding(t, {
    startOAuth: () => new Promise((resolve) => { finish = resolve }),
  })
  h.input('openai', 'oauth')
  const form = h.state.createForm
  form.value.credentialProxyId = 'route-a'
  const late = h.state.handleAuthorizeOAuth()
  form.value.credentialProxyId = 'route-b'
  finish({ flowId: 'link-a', authorizationUrl: 'https://example.invalid/a', expiresAt: new Date(Date.now() + 60000).toISOString() })
  await late
  assert.equal(form.value.oauthFlowId, '')
  const fresh = h.state.handleAuthorizeOAuth()
  finish({ flowId: 'link-b', authorizationUrl: 'https://example.invalid/b', expiresAt: new Date(Date.now() + 60000).toISOString() })
  await fresh
  assert.equal(form.value.oauthFlowId, 'link-b')
  form.value.oauthCallback = 'old callback'
  form.value.credentialProxyId = null
  await h.state.handleCreate()
  assert.deepEqual([form.value.oauthFlowId, form.value.oauthAuthUrl, form.value.oauthCallback], ['', '', ''])
  assert.equal(h.oauthCompletions.length, 0)
})

test('OAuth creation and existing-account relogin keep their original APIs and settings semantics', async (t) => {
  for (const provider of ['openai', 'xai', 'antigravity']) {
    const h = mountOnboarding(t)
    h.input(provider, 'oauth')
    h.state.createForm.value.importTemplate = { id: 'ignored-template', revision: 1, config: { enabled: false } }
    h.state.createForm.value.qualityTemplate = { id: 'quality-template', revision: 4, name: '监测模板', config: {} }
    h.state.createForm.value.turnStateInjectionEnabled = true
    h.state.createForm.value.customName = '  OAuth batch  '
    await h.state.handleAuthorizeOAuth()
    h.state.createForm.value.oauthCallback = 'https://example.com/callback?code=synthetic-code'
    await h.state.handleCreate()
    assert.equal(h.submissions.length, 0)
    assert.equal(h.oauthStarts[0].accountId, undefined)
    assert.equal(h.oauthStarts[0].name, provider === 'openai' ? '' : `${provider} OAuth`)
    assert.deepEqual(h.qualityApplications[0], {
      id: 'quality-template',
      revision: 4,
      targets: [{ accountId: 'account-existing', ruleId: null, revision: null }],
    })
    assert.deepEqual(h.oauthCompletions[0].settings, {
      clearOutboundProxy: true,
      requestProxySource: 'account',
      ...(provider === 'openai' ? { egressMode: 'unchanged' } : {}),
      customName: 'OAuth batch',
      enabled: true,
      concurrencyLimit: null,
      rpmLimit: null,
      preserveBlankScheduling: true,
      weight: 1,
      groupIds: [],
    })
    assert.equal(h.reloads(), 1)

    h.state.openReauthorizeAccount({ id: 'account-existing', provider, name: 'Existing', enabled: false, capabilities: { reauthorize: true } })
    await flush()
    assert.equal(h.oauthStarts[1].accountId, 'account-existing')
    assert.equal(h.oauthStarts[1].outboundProxyId, undefined)
    h.state.createForm.value.oauthCallback = 'synthetic-authorization-code'
    h.state.createForm.value.customName = 'Must not rename existing account'
    await h.state.handleCreate()
    assert.equal(h.oauthCompletions[1].settings, undefined)
    assert.equal(h.qualityApplications.length, 1, 'reauthorization must not reapply an import template')
    assert.equal(h.submissions.length, 0)
    assert.equal(h.reloads(), 2)
  }
})

test('new OAuth without an exit template uses create-only default semantics', async (t) => {
  const h = mountOnboarding(t)
  h.input('openai', 'oauth')
  await h.state.handleAuthorizeOAuth()
  h.state.createForm.value.oauthCallback = 'synthetic-authorization-code'
  await h.state.handleCreate()
  assert.equal(h.oauthCompletions[0].settings.defaultExitForNewOnly, true)
  for (const key of ['egressMode', 'requestProxySource', 'clearOutboundProxy'])
    assert.equal(key in h.oauthCompletions[0].settings, false)
})

test('mount restores server jobs; reopening discovers terminal/new tasks without reimporting', async (t) => {
  const h = mountTasks(t)
  h.mount()
  assert.equal(h.requests.list.length, 1)
  await h.list([completed()])
  assert.equal(h.state.tasks.value.length, 1)
  assert.equal(h.reloads(), 0)
  assert.equal(h.timers.size, 0)
  h.state.open.value = true
  await flush()
  await h.list([task('task-b'), completed()])
  assert.equal(h.requests.detail.at(-1).input.taskId, 'task-a', 'retain the existing selection')
  await h.detail(completed())
  assert.equal(h.timers.size, 1, 'even all-terminal open panels continue discovery')
  h.state.select('task-b')
  await h.list([task('task-b'), completed()])
  await h.detail(task('task-b'))
  assert.equal(h.state.detail.value.taskId, 'task-b')
  h.state.open.value = false
  await flush()
  assert.equal(h.timers.size, 0, 'closing aborts foreground polling immediately')
  h.state.afterLeave()
  const detailReads = h.requests.detail.length
  await h.list([completed('task-b'), completed()])
  assert.equal(h.requests.detail.length, detailReads, 'closed panels only read summaries')
  assert.equal(h.reloads(), 1)
  assert.equal(h.timers.size, 0)
  h.state.open.value = true
  await flush()
  await h.list([])
  assert.equal(h.state.selectedId.value, '')
  assert.equal(h.state.detail.value, null, 'expired or restart-lost records leave no stale detail')
  assert.equal(h.timers.size, 1)
  assert.deepEqual(h.requests.stop, [])
})

test('only newly observed imported counts refresh account/group data, including fast created tasks', async (t) => {
  const h = mountTasks(t, { reload: async () => {
    throw new Error('list unavailable')
  } })
  h.mount()
  await h.list([task()])
  assert.equal(h.reloads(), 0)
  assert.equal(h.tick(), 1500)
  await h.list([completed()])
  assert.equal(h.reloads(), 1)
  const refresh = h.state.refresh()
  await h.list([completed()])
  await refresh
  assert.equal(h.reloads(), 1, 'unchanged counts do not repeat a reload')
})

test('creation de-duplicates server task IDs and refreshes already-imported results once', async (t) => {
  const h = mountTasks(t)
  h.state.created(completed())
  await flush()
  assert.equal(h.reloads(), 1)
  assert.equal(h.state.open.value, true)
  await h.list([completed()])
  await h.detail(completed())
  h.state.created(completed())
  await h.list([completed()])
  await h.detail(completed())
  assert.equal(h.state.tasks.value.length, 1)
  assert.equal(h.reloads(), 1)
  assert.equal(h.tick(), 1500)
  await h.list([completed()])
  await h.detail(completed())
  assert.equal(h.reloads(), 1)
})

test('a created pending task establishes its baseline before the initial server query', async (t) => {
  const h = mountTasks(t)
  h.state.created(task())
  await flush()
  await h.list([completed()])
  await h.detail(completed())
  assert.equal(h.reloads(), 1)
})

test('failed reads retain data, back off, recover, and never replay a failed or unknown token', async (t) => {
  const h = mountTasks(t)
  h.mount()
  h.requests.list[0].reject(new Error('offline'))
  await flush()
  assert.equal(h.state.error.value, 'offline')
  assert.equal(h.state.loading.value, false)
  assert.equal(h.tick(), 5000, 'initial closed-panel failure must still discover jobs after reconnect')
  const unknown = completed('task-a', {
    counts: { pending: 0, running: 0, succeeded: 0, failed: 1, unknown: 1, skipped: 0, importedAccounts: 0 },
  })
  await h.list([unknown])
  assert.equal(h.state.error.value, '')
  h.state.open.value = true
  await flush()
  await h.list([unknown])
  await h.detail(unknown)
  h.tick()
  h.requests.list.at(-1).reject(new Error('read failed'))
  await flush()
  assert.equal(h.state.tasks.value[0], unknown)
  assert.equal(h.state.detail.value, unknown)
  assert.equal(h.tick(), 5000)
  await h.list([unknown])
  h.requests.detail.at(-1).reject(new Error('detail failed'))
  await flush()
  assert.equal(h.state.error.value, 'detail failed')
  assert.equal(h.state.detail.value, unknown)
  assert.equal(h.tick(), 5000)
  await h.list([unknown])
  await h.detail(unknown)
  assert.equal(h.state.error.value, '')
  assert.deepEqual(h.requests.stop, [])
  assert.equal(h.reloads(), 0)
})

test('superseded details, close and unmount cannot publish stale results or restart polling', async (t) => {
  const h = mountTasks(t)
  h.state.open.value = true
  await flush()
  await h.list([task(), task('task-b')])
  const older = h.requests.detail.at(-1)
  h.state.select('task-b')
  assert.equal(older.options.signal.aborted, true)
  await h.list([task(), task('task-b')])
  await h.detail(task('task-b'))
  older.resolve(task())
  await flush()
  assert.equal(h.state.detail.value.taskId, 'task-b')
  h.tick()
  const oldList = h.requests.list.at(-1)
  h.state.open.value = false
  await flush()
  assert.equal(oldList.options.signal.aborted, true)
  oldList.reject(new Error('late failure'))
  h.state.afterLeave()
  await h.list([task(), task('task-b')])
  assert.equal(h.state.error.value, '')
  h.tick()
  const pending = h.requests.list.at(-1)
  h.scope.stop()
  assert.equal(pending.options.signal.aborted, true)
  assert.equal(h.timers.size, 0)
  pending.resolve({ items: [completed()] })
  await flush()
  assert.equal(h.state.tasks.value.length, 2)
  assert.equal(h.reloads(), 0)
  assert.equal(h.state.loading.value, false)
  assert.equal(h.timers.size, 0)
  const count = h.requests.list.length
  await h.state.refresh()
  assert.equal(h.requests.list.length, count)
})

test('stop only targets queued items, blocks double clicks and preserves errors through polling', async (t) => {
  const h = mountTasks(t)
  h.state.open.value = true
  await flush()
  await h.list([task()])
  await h.detail(task())
  const stopped = h.state.stop()
  await h.state.stop()
  assert.equal(h.requests.stop.length, 1)
  assert.equal(h.requests.stop[0].input.taskId, 'task-a')
  h.requests.stop[0].reject(new Error('stop unavailable'))
  await stopped
  assert.equal(h.state.stopping.value, false)
  assert.equal(h.state.stopError.value, 'stop unavailable')
  h.tick()
  await h.list([task()])
  await h.detail(task())
  assert.equal(h.state.stopError.value, 'stop unavailable', 'successful reads do not erase failed actions')
  const retry = h.state.stop()
  const stopping = task('task-a', { stopRequested: true })
  h.requests.stop[1].resolve(stopping)
  await flush()
  await h.list([stopping])
  await h.detail(stopping)
  await retry
  assert.equal(h.state.stopError.value, '')
  for (const nonStoppable of [
    stopping,
    completed(),
    task('task-a', { counts: { ...task().counts, pending: 0 } }),
    null,
  ]) {
    h.state.detail.value = nonStoppable
    await h.state.stop()
    assert.equal(h.requests.stop.length, 2)
  }
})

test('late stop responses cannot replace the selected task or revive a disposed page', async (t) => {
  const h = mountTasks(t)
  h.state.open.value = true
  await flush()
  await h.list([task(), task('task-b')])
  await h.detail(task())
  const stopping = h.state.stop()
  h.state.select('task-b')
  await h.list([task(), task('task-b')])
  await h.detail(task('task-b'))
  h.requests.stop[0].reject(new Error('old task stop failed'))
  await stopping
  assert.equal(h.state.detail.value.taskId, 'task-b')
  assert.equal(h.state.stopError.value, '')
  const next = h.state.stop()
  h.scope.stop()
  const count = h.requests.list.length
  h.requests.stop[1].resolve(completed('task-b'))
  await next
  assert.equal(h.requests.list.length, count)
  assert.equal(h.timers.size, 0)
})

for (const confirmed of [
  task('task-a', { stopRequested: true }),
  completed(),
]) {
  test(`lost stop response converges after authoritative ${confirmed.stopRequested ? 'stopRequested' : 'terminal'} detail`, async (t) => {
    const h = mountTasks(t)
    h.state.open.value = true
    await flush()
    await h.list([task()])
    await h.detail(task())
    const stopping = h.state.stop()
    h.requests.stop[0].reject(new Error('stop response lost'))
    await stopping
    assert.equal(h.state.stopError.value, 'stop response lost')
    h.tick()
    await h.list([confirmed])
    assert.equal(h.state.stopError.value, 'stop response lost', 'a summary alone does not confirm selected detail')
    await h.detail(confirmed)
    assert.equal(h.state.stopError.value, '')
    assert.equal(h.requests.stop.length, 1, 'read convergence does not resend stop')
    await h.state.stop()
    assert.equal(h.requests.stop.length, 1)
  })

  test(`confirmed ${confirmed.stopRequested ? 'stopRequested' : 'terminal'} detail suppresses a later lost-stop error`, async (t) => {
    const h = mountTasks(t)
    h.state.open.value = true
    await flush()
    await h.list([task()])
    await h.detail(task())
    const stopping = h.state.stop()
    h.tick()
    await h.list([confirmed])
    await h.detail(confirmed)
    h.requests.stop[0].reject(new Error('late stop response lost'))
    await stopping
    assert.equal(h.state.stopError.value, '')
    assert.equal(h.state.detail.value, confirmed)
  })
}

test('stale or wrong-task confirmations cannot clear the selected task stop error', async (t) => {
  const h = mountTasks(t)
  h.state.open.value = true
  await flush()
  await h.list([task(), task('task-b')])
  await h.detail(task())
  h.tick()
  await h.list([task(), task('task-b')])
  const staleDetail = h.requests.detail.at(-1)
  h.state.select('task-b')
  assert.equal(staleDetail.options.signal.aborted, true)
  await h.list([task(), task('task-b')])
  await h.detail(task('task-b'))
  const stopping = h.state.stop()
  h.requests.stop[0].reject(new Error('task-b stop failed'))
  await stopping
  staleDetail.resolve(completed())
  await flush()
  assert.equal(h.state.detail.value.taskId, 'task-b')
  assert.equal(h.state.stopError.value, 'task-b stop failed')
  h.tick()
  await h.list([task(), task('task-b')])
  await h.detail(completed())
  assert.equal(h.state.detail.value.taskId, 'task-b', 'wrong-task response must not publish')
  assert.equal(h.state.stopError.value, 'task-b stop failed')
  h.tick()
  await h.list([task(), task('task-b')])
  await h.detail(task('task-b'))
  assert.equal(h.state.stopError.value, 'task-b stop failed', 'unconfirmed successful reads still retain the action error')
})

for (const outcome of ['success', 'failure']) {
  test(`stop ${outcome} from an old A-to-B-to-A selection cannot mutate the new selection`, async (t) => {
    const h = mountTasks(t)
    h.state.open.value = true
    await flush()
    await h.list([task(), task('task-b')])
    await h.detail(task())
    const stopping = h.state.stop()
    h.state.select('task-b')
    await h.list([task(), task('task-b')])
    await h.detail(task('task-b'))
    h.state.select('task-a')
    await h.list([task(), task('task-b')])
    const selected = task()
    await h.detail(selected)
    const reads = h.requests.list.length
    if (outcome === 'success')
      h.requests.stop[0].resolve(completed())
    else
      h.requests.stop[0].reject(new Error('old selection stop failed'))
    await stopping
    assert.equal(h.state.detail.value, selected)
    assert.equal(h.state.stopError.value, '')
    assert.equal(h.requests.list.length, reads, 'stale actions must not supersede current polling')
  })
}

function componentLoader() {
  const passthrough = tag => vue.defineComponent({
    setup: (_, { slots }) => () => vue.h(tag, [slots.default?.(), slots.footer?.()]),
  })
  const button = vue.defineComponent({
    props: ['disabled', 'loading'],
    setup: (props, { slots }) => () => vue.h('button', { disabled: props.disabled || props.loading }, slots.default?.()),
  })
  const empty = vue.defineComponent({
    props: ['title'],
    setup: props => () => vue.h('p', props.title),
  })
  const icons = Object.fromEntries(['ArrowUpRight', 'Check', 'CircleAlert', 'Square', 'X', 'ListTodo']
    .map(name => [name, vue.defineComponent({ setup: () => () => vue.h('svg', { 'data-icon': name }) })]))
  return loader({
    '@lucide/vue': icons,
    '@/components/base/BaseButton.vue': button,
    '@/components/base/BaseModal/index.vue': passthrough('section'),
    '@/components/base/BaseScrollbar.vue': passthrough('div'),
    '@/components/base/BaseSegmented.vue': passthrough('nav'),
    '@/components/base/BaseSelect.vue': passthrough('select'),
    '@/components/base/BaseEmpty.vue': empty,
    '@/components/ProviderIconGroup.vue': passthrough('i'),
  })
}

test('real task SFCs render all outcomes, safe errors, accessible progress and no credential retry', async () => {
  const load = componentLoader()
  const component = load(`${taskComponentPath}TaskDetail.vue`).default
  const summary = task('task-a', {
    total: 6,
    counts: { pending: 1, running: 1, succeeded: 1, failed: 1, unknown: 1, skipped: 1, importedAccounts: 3 },
    items: ['pending', 'running', 'succeeded', 'failed', 'unknown', 'skipped'].map((status, index) => ({
      index: index + 1,
      provider: 'openai',
      status,
      accountIds: status === 'succeeded' ? ['acct_saved_example'] : [],
      message: status === 'failed' ? 'Error <script> & detail.' : null,
    })),
  })
  const html = await renderToString(vue.createSSRApp(component, { task: summary, stopping: false }))
  for (const label of ['等待中', '处理中', '已入库', '失败', '待核对', '未执行', '不要直接重试原 Token', '停止未开始条目', '返回账号列表', '已导入账号', 'acct_saved_example'])
    assert.ok(html.includes(label), label)
  assert.match(html, /role="progressbar"[^>]*aria-label="条目处理进度"[^>]*aria-valuenow="4"[^>]*aria-valuemax="6"/)
  assert.match(html, /已入库 3 个账号/)
  assert.match(html, /Error &lt;script&gt; &amp; detail/)
  assert.doesNotMatch(html, /<script>|重试失败条目|重新导入<\/button>/)
  const waiting = await renderToString(vue.createSSRApp(component, {
    task: task('task-a', { counts: { ...task().counts, pending: 0 } }),
    stopping: false,
  }))
  assert.match(waiting, /<button disabled[^>]*>\s*等待当前条目结束<\/button>/)
  const done = await renderToString(vue.createSSRApp(component, { task: completed(), stopping: false }))
  assert.doesNotMatch(done, /停止未开始条目|等待当前条目结束/)
  assert.match(done, /结束/)
  const zero = await renderToString(vue.createSSRApp(component, {
    task: task('task-a', { total: 0, counts: { pending: 0, running: 0, succeeded: 0, failed: 0, unknown: 0, skipped: 0, importedAccounts: 0 } }),
    stopping: false,
  }))
  assert.doesNotMatch(zero, /NaN|Infinity/)

  const panel = load(`${taskComponentPath}index.vue`).default
  const panelHtml = await renderToString(vue.createSSRApp(panel, {
    modelValue: true,
    tasks: [summary],
    selectedId: 'task-a',
    detail: summary,
    loading: false,
    stopping: false,
    error: 'offline <error>',
    stopError: 'stop <failed>',
  }))
  assert.match(panelHtml, /role="alert"/)
  assert.match(panelHtml, /offline &lt;error&gt;/)
  assert.match(panelHtml, /stop &lt;failed&gt;/)
  assert.match(panelHtml, /刷新进度/)
  assert.match(panelHtml, /近期批次（1）/)
  assert.match(panelHtml, /完成后保留 1 小时/)
  assert.doesNotMatch(panelHtml, /<error>|<failed>/)
  const unread = await renderToString(vue.createSSRApp(panel, {
    modelValue: true,
    tasks: [],
    selectedId: '',
    detail: null,
    loading: false,
    stopping: false,
    error: 'offline',
    stopError: '',
  }))
  assert.match(unread, /导入任务读取失败/)
  assert.doesNotMatch(unread, /暂无导入任务/)
})

test('task presenters distinguish stopping, terminal attention and per-document account counts', () => {
  const presenter = loader()(`${taskComponentPath}presenter.ts`)
  assert.equal(presenter.taskLabel(task('task-a', { counts: { ...task().counts, running: 0 } })), '排队中')
  assert.equal(presenter.taskLabel(task()), '导入中')
  assert.equal(presenter.taskLabel(task('task-a', { stopRequested: true })), '正在停止')
  assert.equal(presenter.taskLabel(completed('task-a', { stopRequested: true })), '已停止')
  assert.equal(presenter.taskLabel(completed()), '全部完成')
  assert.equal(presenter.taskLabel(completed('task-a', { counts: { ...completed().counts, unknown: 1 } })), '已结束 · 有待处理项')
  assert.equal(presenter.itemDescription({ status: 'succeeded', message: null, accountIds: ['account-a', 'account-b'] }), '已保存 2 个账号')
  assert.equal(presenter.itemDescription({ status: 'unknown', message: null, accountIds: [] }), '请检查账号列表，确认是否已入库')
})

test('imported accounts show their own email, retain duplicates, and safely fall back for missing emails', async () => {
  const component = componentLoader()(`${taskComponentPath}TaskDetail.vue`).default
  const html = await renderToString(vue.createSSRApp(component, {
    task: completed('email-batch', {
      total: 1,
      items: [{
        index: 1,
        provider: 'openai',
        status: 'succeeded',
        accountIds: ['acct_second', 'acct_first', 'acct_first', 'acct_missing', 'acct_null', 'acct_blank', 'acct_escaped'],
        accountEmails: {
          acct_first: ' first@example.com ',
          acct_second: 'second+workspace@example.com',
          acct_null: null,
          acct_blank: '  ',
          acct_escaped: '<script>@example.com',
          acct_unrelated: 'unrelated@example.com',
        },
        message: null,
      }],
    }),
    stopping: false,
  }))
  assert.match(html, /已导入账号（7）/)
  assert.equal(html.match(/first@example\.com/g)?.length, 2)
  assert.ok(html.indexOf('second+workspace@example.com') < html.indexOf('first@example.com'))
  for (const id of ['acct_missing', 'acct_null', 'acct_blank'])
    assert.ok(html.includes(id), id)
  assert.match(html, /&lt;script&gt;@example\.com/)
  assert.doesNotMatch(html, /acct_first|acct_second|acct_escaped|unrelated@example|<script>/)
})

test('Codex OAuth creation omits retired registration fields', async (t) => {
  const h = mountOnboarding(t)
  h.input('openai', 'oauth')
  await h.state.handleAuthorizeOAuth()
  h.state.createForm.value.oauthCallback = 'synthetic'
  await h.state.handleCreate()
  assert.equal(h.oauthCompletions.length, 1)
  assert.equal(h.oauthStarts[0].agentName, undefined)
  assert.equal(h.oauthStarts[0].authenticationKind, undefined)
  assert.equal(h.notifications.successes.at(-1), 'Codex OAuth 账号已添加')
})

test('Codex reauthorization binds the original account without registration or template settings', async (t) => {
  const h = mountOnboarding(t)
  h.state.openReauthorizeAccount({ id: 'acct_test', provider: 'openai', name: 'Local', authenticationKind: 'oauth', capabilities: { reauthorize: true } })
  await flush()
  assert.equal(h.state.createForm.value.mode, 'oauth')
  assert.equal(h.oauthStarts[0].accountId, 'acct_test')
  assert.equal(h.oauthStarts[0].agentName, undefined)
  assert.equal(h.oauthStarts[0].authenticationKind, undefined)
  h.state.createForm.value.oauthCallback = 'synthetic'
  await h.state.handleCreate()
  assert.equal(h.oauthCompletions.length, 1)
  assert.equal(h.oauthCompletions[0].settings, undefined)
})

test('Google and Codex OAuth freeze template settings and purchase inputs when generating the link', async (t) => {
  for (const provider of ['antigravity', 'openai']) {
    const h = mountOnboarding(t)
    h.input(provider, 'oauth')
    const form = h.state.createForm.value
    form.importTemplate = { id: 'template-a', revision: 3, config: { enabled: true } }
    form.qualityTemplate = { id: 'quality-a', revision: 2, name: 'Quality' }
    form.purchaseAmount = '25.50'
    form.salePrice = '0.45'
    form.purchaseCycleStart = '2026-11-01'
    form.groupIds = ['group-original']
    await h.state.handleAuthorizeOAuth()
    h.state.createForm.value.purchaseAmount = '999'
    h.state.createForm.value.salePrice = '9'
    h.state.createForm.value.groupIds.push('group-later')
    h.state.createForm.value.qualityTemplate = { id: 'quality-later', revision: 9, name: 'Later' }
    h.state.createForm.value.oauthCallback = 'http://localhost/callback?code=synthetic'
    await h.state.handleCreate()
    assert.equal(h.oauthCompletions.length, 1)
    assert.equal(h.oauthCompletions[0].provider, provider)
    assert.deepEqual(h.oauthCompletions[0].settings.purchaseCost, { amountCny: '25.50', salePriceCnyPerUsd: '0.45', cycleStart: '2026-11-01' })
    assert.deepEqual(h.oauthCompletions[0].settings.groupIds, ['group-original'])
    assert.equal(h.qualityApplications[0].id, 'quality-a')
    if (provider === 'antigravity') {
      assert.equal(h.oauthCompletions[0].settings.credentialProxyId, undefined)
      assert.equal(h.oauthCompletions[0].settings.egressMode, undefined)
      assert.equal(h.oauthCompletions[0].settings.turnStateInjectionEnabled, undefined)
    }
  }
})

test('closing OAuth cancels its request and a late completion cannot close a newly opened form', async (t) => {
  const completion = deferred()
  let signal
  const h = mountOnboarding(t, { completeOAuth: (_input, options) => {
    signal = options.signal
    return completion.promise
  } })
  h.input('antigravity', 'oauth')
  await h.state.handleAuthorizeOAuth()
  h.state.createForm.value.oauthCallback = 'http://localhost/callback?code=synthetic'
  const pending = h.state.handleCreate()
  await flush()
  h.state.showCreateModal.value = false
  assert.equal(signal.aborted, true)
  h.state.openCreateAccount()
  completion.resolve({ accountId: 'account-existing' })
  await pending
  assert.equal(h.state.showCreateModal.value, true)
  assert.equal(h.reloads(), 0)
  assert.equal(h.qualityApplications.length, 0)
})

test('returning to account settings resets OAuth so edited purchase inputs require a fresh link', async (t) => {
  const h = mountOnboarding(t)
  h.input('antigravity', 'oauth')
  h.state.createForm.value.step = 'import'
  h.state.createForm.value.purchaseAmount = '25'
  await h.state.handleAuthorizeOAuth()
  h.state.createForm.value.oauthCallback = 'synthetic callback'
  h.state.createForm.value.step = 'settings'
  assert.equal(h.state.createForm.value.oauthFlowId, '')
  assert.equal(h.state.createForm.value.oauthCallback, '')
  h.state.createForm.value.purchaseAmount = '30'
  h.state.createForm.value.step = 'import'
  await h.state.handleCreate()
  assert.equal(h.oauthCompletions.length, 0)
  await h.state.handleAuthorizeOAuth()
  h.state.createForm.value.oauthCallback = 'synthetic callback'
  await h.state.handleCreate()
  assert.equal(h.oauthCompletions[0].settings.purchaseCost.amountCny, '30')
})
