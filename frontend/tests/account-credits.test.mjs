/* eslint-disable test/no-import-node-test -- Node's built-in regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'
import { renderToString } from 'vue/server-renderer'
import { accounts } from './fixtures/relogin-count-data.mjs'
import * as translations from './helpers/i18n.mjs'

const components = '../src/views/accounts/components/'
const stub = { __esModule: true, default: { render: () => null } }
const testRequire = translations.createTestRequire(import.meta.url)
function loadModule(path, require = testRequire) {
  const exports = {}
  const source = readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8')
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  })
  runInNewContext(outputText, { exports, require })
  return exports
}

function component(path, dependencies = {}) {
  const filename = new URL(components + path, import.meta.url)
  const { descriptor } = parse(readFileSync(filename, 'utf8'), { filename: filename.pathname })
  const script = compileScript(descriptor, { id: path, inlineTemplate: true })
  const { outputText } = ts.transpileModule(script.content, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  })
  const exports = {}
  runInNewContext(outputText, {
    exports,
    require: name => name === '@/i18n' ? translations : name === 'vue' ? vue : dependencies[name] ?? stub,
  })
  return { __esModule: true, default: exports.default }
}
const credits = component('AccountQuotaPanel/Credits.vue', {
  '@/composables/useAsyncAction': { useAsyncAction: () => ({ loading: vue.ref(false), run: task => task() }) },
})
const panel = component('AccountQuotaPanel/index.vue', {
  '@/composables/useRefreshSpin': loadModule('composables/useRefreshSpin.ts'),
  '@/utils/relative-time': loadModule('utils/relative-time.ts'),
  './Credits.vue': credits,
  '../../constants': loadModule('views/accounts/constants.ts', name =>
    name === '@/components/base/BaseTable/columns' ? { defineTableColumns: columns => columns } : testRequire(name)),
  './Entry.vue': {
    __esModule: true,
    default: { props: ['windows'], setup: props => () => vue.h('div', props.windows.map(window => window.key).join(',')) },
  },
})
const summary = component('AccountQuotaSummaryCell/index.vue', {
  '../AccountQuotaPanel/Credits.vue': credits,
  '../../constants': { groupedAccountQuotaWindows: () => [], visibleSummaryQuotaWindows: () => [], panelQuotaWindows: () => [] },
  '@/composables/useUiClock': { useUiClock: () => vue.ref(new Date()) },
  './forecast': { weeklyForecastPresentation: () => ({ amount: '-', title: '' }) },
  './presenter': { recentlyUsedQuotaEntry: () => null, representativeQuotaWindow: () => undefined },
})

test('Codex balance is visible in both account list and normal quota panel without any reset card', async () => {
  const account = structuredClone(accounts[0])
  for (const [value, expected] of [
    [{ hasCredits: true, unlimited: false, balance: '123.45' }, '123.45'],
    [{ hasCredits: false, unlimited: false, balance: '0' }, '0'],
    [{ hasCredits: false, unlimited: false, balance: null }, '暂无可用点数'],
    [{ hasCredits: true, unlimited: false, balance: null }, '未提供余额'],
    [{ hasCredits: true, unlimited: true, balance: '0' }, '无限'],
    [{ hasCredits: true, unlimited: false, balance: '12345678901234567890.125' }, '12,345,678,901,234,567,890.125'],
    [null, '未提供余额'],
    [undefined, '未提供余额'],
  ]) {
    account.quota.credits = value
    for (const view of [panel, summary]) {
      const html = await renderToString(vue.createSSRApp(view.default, { account, refreshing: false }))
      assert.ok(html.includes('Codex 点数'))
      assert.ok(html.includes(`>${expected}</strong>`), expected)
    }
  }
})

test('other providers do not display a Codex credit balance', async () => {
  const account = { ...structuredClone(accounts[0]), provider: 'xai' }
  account.quota.credits = { hasCredits: true, unlimited: false, balance: '123.45' }
  for (const view of [panel, summary]) {
    const html = await renderToString(vue.createSSRApp(view.default, { account, refreshing: false }))
    assert.ok(!html.includes('Codex 点数'))
    assert.ok(!html.includes('123.45'))
  }
})

test('embedded mobile quota panel removes only the desktop frame and uses the available width', async () => {
  const account = structuredClone(accounts[0])
  account.quota.credits = { hasCredits: true, unlimited: false, balance: '123.45' }
  account.planType = 'plus'
  for (const mobile of [false, true]) {
    const html = await renderToString(vue.createSSRApp(panel.default, { account, refreshing: false, mobile }))
    assert.equal(html.includes('rounded-lg bg-cp-bg-container p-4 shadow-cp-tertiary'), !mobile)
    assert.equal(html.includes('flex-wrap break-all'), mobile)
    assert.equal(html.includes('max-sm:w-[calc(100vw-5.5rem)]'), !mobile)
    assert.ok(html.includes('123.45'))
  }
})

test('quota panel prefers observed account-wide windows and otherwise exposes model groups without mutating data', async () => {
  for (const mobile of [false, true]) {
    for (const mode of ['mixed', 'unknown-account', 'model-only', 'empty']) {
      const account = structuredClone(accounts[0])
      const windows = [
        { key: 'account-week', accountWide: true, group: 'longTerm', usedPercent: mode === 'unknown-account' ? null : 0 },
        { key: 'model-week', accountWide: false, group: 'longTerm', usedPercent: 25 },
        { key: 'unattributed-week', group: 'longTerm' },
      ]
      account.quota.windows = mode === 'mixed' || mode === 'unknown-account' ? windows : mode === 'model-only' ? windows.slice(1) : []
      const before = structuredClone(account.quota.windows)
      const html = await renderToString(vue.createSSRApp(panel.default, { account, refreshing: false, mobile }))
      assert.equal(html.includes('account-week'), mode === 'mixed' || mode === 'unknown-account')
      assert.equal(html.includes('model-week'), mode === 'model-only' || mode === 'unknown-account')
      assert.equal(html.includes('unattributed-week'), mode === 'model-only' || mode === 'unknown-account')
      assert.equal(html.includes(translations.t('accounts.quota.unobserved')), mode === 'empty')
      assert.deepEqual(account.quota.windows, before)
      assert.ok(html.includes('Codex 点数'))
    }
  }
})
