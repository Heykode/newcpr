/* eslint-disable test/no-import-node-test -- this suite uses Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'

function load(path, dependencies = {}) {
  const exports = {}
  const { outputText } = ts.transpileModule(readFileSync(new URL(path, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, { exports, TextEncoder, require: name => dependencies[name] })
  return exports
}
const { importPreview } = load('../src/views/relogin/import-preview.ts')
const { processingStatus, recoveryCountdown, retryProgress, credentialLabel, poolPresentation, matchesPool, workspaceChoices, shortWorkspace, reloginDisplayName, reloginPlanDisplay, reloginPlanOptions } = load('../src/views/relogin/presentation.ts')

test('maintenance names follow saved enrollment settings only before joining the pool', () => {
  const row = { email: 'pending@example.invalid', poolStatus: 'absent', poolAccountIds: [] }
  assert.equal(reloginDisplayName(row), row.email)
  for (const state of ['draft', 'scheduled', 'waiting_quota', 'queued', 'running', 'failed']) {
    row.enrollmentPlan = { state, customName: '  备用账号  ' }
    assert.equal(reloginDisplayName(row), '备用账号')
  }
  row.enrollmentPlan.customName = '   '
  assert.equal(reloginDisplayName(row), row.email)
  row.displayName = '原名称'
  row.enrollmentPlan.customName = null
  assert.equal(reloginDisplayName(row), '原名称')
  row.enrollmentPlan.customName = '新安排名称'
  assert.equal(reloginDisplayName(row), '新安排名称')

  row.poolAccountIds = ['pool-one']
  row.poolStatus = 'synced'
  row.displayName = '池内名称'
  assert.equal(reloginDisplayName(row), '池内名称')
  row.displayName = null
  assert.equal(reloginDisplayName(row), row.email)
})

test('relogin plans use provider labels and group aliases without changing raw values', () => {
  const rows = [
    { planType: 'self_serve_business_prolite', planTypeDisplay: 'Business' },
    { planType: 'self_serve_business_usage_based', planTypeDisplay: 'Business' },
    { planType: 'team', planTypeDisplay: 'Business' },
    { planType: 'business', planTypeDisplay: 'Enterprise' },
    { planType: 'free', planTypeDisplay: 'Free' },
    { planType: 'future-plan' },
    { planType: null },
  ]
  const original = structuredClone(rows)
  assert.deepEqual(Array.from(reloginPlanOptions(rows), item => item.label), ['全部 PLAN', 'BUSINESS', 'ENTERPRISE', 'FREE', 'FUTURE-PLAN'])
  assert.equal(rows.filter(row => reloginPlanDisplay(row) === 'BUSINESS').length, 3)
  assert.equal(reloginPlanDisplay(rows[6]), '待识别')
  assert.equal(reloginPlanDisplay(undefined, '未知套餐'), '未知套餐')
  assert.equal(reloginPlanDisplay({ planType: 'plus' }), 'PLUS')
  assert.equal(workspaceChoices({ status: 'ready', poolAccounts: [{ ...rows[0], workspaceId: 'pool-business' }] })[0].label, 'BUSINESS · pool-business')
  assert.deepEqual(rows, original)
})

test('awaiting workspace choices supersede retry labels and exclude pool/preferences', () => {
  const row = {
    status: 'awaiting_workspace',
    message: '请选择工作区',
    recovery: { state: 'cooldown' },
    poolAccounts: [{ workspaceId: 'old-free', planType: 'free' }],
    preferredWorkspaceId: 'unverified',
    workspaceChoices: [
      { id: 'team-a', name: 'Research', planType: 'business' },
      { id: 'team-b', name: '', planType: 'business' },
    ],
  }
  assert.equal(processingStatus(row).label, '待选择工作区')
  const choices = workspaceChoices(row)
  assert.deepEqual(Array.from(choices, item => item.value), ['team-a', 'team-b'])
  assert.equal(choices[0].label, 'Research · BUSINESS')
  assert.equal(choices[0].description, 'team-a')
  assert.equal(choices[1].label, '未命名工作区 · BUSINESS')
})

test('workspace continuation sends one frozen choice and revision, never push permission', async () => {
  const calls = []
  const { resumeReloginWorkspace } = load('../src/api/modules/relogin.ts', {
    '../request': async config => calls.push(config),
  })
  await resumeReloginWorkspace('entry-a', 7, 'team-b')
  assert.equal(calls.length, 1)
  assert.equal(calls[0].url, '/api/admin/relogin/workspace/resume')
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].data)), { id: 'entry-a', revision: 7, workspaceId: 'team-b' })
})

test('terminal relogin failures show manual handling and retries never hide uncertain pushes', () => {
  const row = {
    status: 'failed',
    message: '原工作区不可访问',
    recovery: { state: 'manual_required', message: '自动重登已停止', retryAt: null, retriesUsed: 0, maxRetries: 2 },
  }
  assert.equal(processingStatus(row).label, '需人工处理')
  assert.match(processingStatus(row).detail, /原工作区不可访问/)
  assert.equal(retryProgress(row), '已重试 0/2')
  row.recovery.state = 'retry_limit'
  row.recovery.maxRetries = 0
  assert.equal(retryProgress(row), '已重试 0/0')
  row.status = 'uncertain'
  assert.equal(processingStatus(row).label, '推送待核实')
  assert.equal(retryProgress(row), '')
  row.status = 'pushing'
  assert.equal(retryProgress(row), '')
  row.status = 'failed'
  delete row.recovery.maxRetries
  assert.equal(retryProgress(row), '')
})

test('relogin settings preserve explicit zero and omit retry fields on legacy concurrency updates', async () => {
  const calls = []
  const { configureRelogin } = load('../src/api/modules/relogin.ts', {
    '../request': async config => calls.push(config),
  })
  await configureRelogin({ concurrency: 1, paused: false, maxRetries: 0, retryIntervalSeconds: 17 })
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].data)), {
    concurrency: 1,
    paused: false,
    maxRetries: 0,
    retryIntervalSeconds: 17,
  })
  await configureRelogin({ concurrency: 2, paused: true })
  assert.equal(Object.hasOwn(calls[1].data, 'maxRetries'), false)
  assert.equal(Object.hasOwn(calls[1].data, 'retryIntervalSeconds'), false)
})

test('recovery diagnostics supersede old sync messages but never an active or uncertain push', () => {
  const row = {
    status: 'ready',
    poolStatus: 'synced',
    message: '凭据已同步到号池',
    recovery: { state: 'cooldown', message: '等待重试', retryAt: '2026-01-01T00:05:00Z' },
  }
  assert.equal(processingStatus(row).key, 'cooldown')
  assert.equal(recoveryCountdown(row, Date.parse('2026-01-01T00:03:59Z')), '剩余 1分01秒')
  assert.equal(recoveryCountdown(row, Date.parse('2026-01-01T00:05:00Z')), '等待下一轮检查')
  row.recovery.retryAt = 'invalid'
  assert.equal(recoveryCountdown(row, 0), '')
  for (const status of ['running', 'pushing', 'uncertain', 'queued']) {
    row.status = status
    assert.equal(processingStatus(row).key, status)
  }
  row.status = 'ready'
  for (const state of ['waiting', 'loop_guard', 'retry_limit', 'workspace_required', 'disabled', 'paused', 'account_disabled']) {
    row.recovery.state = state
    assert.equal(processingStatus(row).key, state)
  }
  row.recovery.state = 'idle'
  assert.equal(processingStatus(row).key, 'synced')
  delete row.recovery
  assert.equal(processingStatus(row).key, 'synced')
})

test('relogin view never treats cached verification or previous push as current pool health', () => {
  const row = {
    status: 'uncertain',
    credentialStatus: 'verified',
    poolStatus: 'pending_push',
    poolAccountIds: ['account'],
    reloginAccountId: 'account',
    poolAccounts: [{ id: 'account', workspaceId: 'workspace', enabled: false, status: 'error', errorReason: 'credential_expired' }],
  }
  assert.equal(processingStatus(row).label, '推送待核实')
  assert.equal(credentialLabel(row), '新凭据已验证')
  assert.equal(poolPresentation(row).label, '凭据失效')
  assert.equal(poolPresentation(row).caption, '暂停调度')
  assert.equal(matchesPool(row, 'error'), true)
  assert.equal(matchesPool(row, 'disabled'), true)
  row.status = 'ready'
  row.poolStatus = 'synced'
  assert.equal(processingStatus(row).label, '已同步到号池')
  assert.match(poolPresentation(row).label, /凭据失效/)
  row.poolAccounts[0].enabled = true
  row.poolAccounts[0].status = 'normal'
  assert.equal(poolPresentation(row).label, '正常')
  delete row.poolAccounts
  assert.equal(poolPresentation(row).label, '状态未知')
  assert.equal(credentialLabel({ credentialStatus: 'none' }), '尚未获取')
})

test('unresolved workspaces expose every matching pool status without claiming one is normal', () => {
  const row = {
    poolAccountIds: ['a', 'b'],
    poolAccounts: [
      { id: 'a', enabled: true, status: 'normal' },
      { id: 'b', enabled: false, status: 'error', errorReason: 'credential_expired' },
    ],
    reloginAccountId: null,
  }
  assert.equal(poolPresentation(row).label, '2 个池中账号')
  assert.equal(matchesPool(row, 'error'), true)
  assert.equal(matchesPool(row, 'disabled'), true)
  row.reloginAccountId = 'a'
  assert.equal(matchesPool(row, 'error'), false)
  assert.equal(poolPresentation(row).label, '正常')
})

test('relogin workspace choices are deduplicated known IDs, not arbitrary preferred text', () => {
  const row = {
    poolAccounts: [{ workspaceId: 'known', planType: 'team' }, { workspaceId: 'known', planType: 'team' }],
    workspaceId: 'cached',
    planType: 'free',
    preferredWorkspaceId: 'unverified',
  }
  assert.deepEqual(Array.from(workspaceChoices(row), item => item.value), ['known', 'cached'])
  assert.equal(shortWorkspace('12345678-1234-5678-9012-123456789012'), '12345678…789012')
})

test('relogin preview retains source line numbers, normalizes email and never returns secrets', () => {
  const rows = importPreview('\uFEFFTest@Example.invalid----p%----ss----jbsw y3dp-ehpk3pxp\n\nsecond@example.invalid----p----JBSWY3DPEHPK3PXP')
  assert.equal(rows.length, 2)
  assert.equal(rows[0].email, 'test@example.invalid')
  assert.equal(rows[0].valid, true)
  assert.equal(rows[1].line, 3)
  assert.equal(JSON.stringify(rows).includes('JBSWY'), false)
  assert.equal(JSON.stringify(rows).includes('p%'), false)
})

test('relogin preview rejects malformed secrets, empty passwords and case-folded duplicates', () => {
  const invalid = [
    'bad----p----JBSWY3DPEHPK3PXP',
    'test@example.invalid--------JBSWY3DPEHPK3PXP',
    'test@example.invalid----p----JBSWY3DPEHPK3PXP0',
    'test@example.invalid----p----JBSWY3DPEHPK3P',
  ]
  for (const text of invalid)
    assert.equal(importPreview(text)[0].valid, false)
  const repeated = importPreview('test@example.invalid----p----JBSWY3DPEHPK3PXP\nTEST@example.invalid----p----JBSWY3DPEHPK3PXP')
  assert.equal(repeated[1].valid, false)
})

test('relogin preview accepts clipboard line endings and padding with backend line numbering', () => {
  for (const separator of ['\n', '\r\n', '\r', '\u0085', '\u2028', '\u2029']) {
    const first = ' \uFEFF First@Example.invalid ---- p----ass\u00A0 ----jbsw\u00A0y3dp\u3000ehpk3pxp'
    const second = '\uFEFFsecond@example.invalid----\uFEFF pass ----JBSWY3DPEHPK3PXP'
    const rows = importPreview(`${first}${separator} \uFEFF ${separator}${second}`)
    assert.deepEqual(Array.from(rows, row => ({ ...row })), [
      { line: 1, email: 'first@example.invalid', valid: true },
      { line: 3, email: 'second@example.invalid', valid: true },
    ])
    const duplicate = importPreview(`${first}${separator}${separator}${first}`)
    assert.equal(duplicate[1].line, 3)
    assert.equal(duplicate[1].valid, false)
    assert.equal(JSON.stringify(rows).includes('JBSWY'), false)
    assert.equal(JSON.stringify(rows).includes('pass'), false)
  }
})

test('relogin preview never rejoins credentials split across physical lines', () => {
  for (const separator of ['\n', '\r\n', '\r', '\u0085', '\u2028', '\u2029']) {
    for (const text of [
      `test@example.invalid----test-only-${separator}password----JBSWY3DPEHPK3PXP`,
      `test@example.invalid----test-only-password----JBSWY3DP${separator}EHPK3PXP`,
    ]) {
      const rows = importPreview(text)
      assert.equal(rows.length, 2)
      assert.equal(rows[0].valid, false)
      assert.equal(rows[1].valid, false)
      assert.equal(JSON.stringify(rows).includes('test-only'), false)
      assert.equal(JSON.stringify(rows).includes('JBSWY'), false)
    }
  }
})

test('relogin preview rejects mailbox formats but accepts Outlook accounts with TOTP', () => {
  for (const text of [
    'person@outlook.com----test-only-password----123e4567-e89b-12d3-a456-426614174000',
    'person@outlook.com----test-only-password----123e4567-e89b-12d3-a456-426614174000----!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!',
    'person@outlook.com----test-only-password----123e4567-e89b-12d3-a456-426614174000----JBSWY3DPEHPK3PXP',
    'person@outlook.com|synthetic-mailbox-token|123e4567-e89b-12d3-a456-426614174000',
  ]) {
    const rows = importPreview(text)
    assert.equal(rows[0].valid, false)
    assert.equal(JSON.stringify(rows).includes('test-only-password'), false)
    assert.equal(JSON.stringify(rows).includes('synthetic-mailbox-token'), false)
  }
  const rows = importPreview('person@outlook.com----p----JBSWY3DPEHPK3PXP')
  assert.equal(rows[0].valid, true)
  assert.equal(rows[0].email, 'person@outlook.com')
})

test('relogin push sends exactly the confirmed row versions and does not replay', async () => {
  const calls = []
  const { pushRelogin } = load('../src/api/modules/relogin.ts', {
    '../request': async (config) => {
      calls.push(config)
      throw new Error('version changed')
    },
  })
  await assert.rejects(pushRelogin([{ id: 'a', revision: 7 }, { id: 'b', revision: 12 }]), /version changed/)
  assert.equal(calls.length, 1)
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].data)), {
    ids: ['a', 'b'],
    revisions: { a: 7, b: 12 },
  })
})

test('highest workspace acquisition and exact push target are explicit opt-ins', async () => {
  const calls = []
  const { queueRelogin, pushRelogin } = load('../src/api/modules/relogin.ts', {
    '../request': async config => calls.push(config),
  })
  await queueRelogin(['a'])
  await queueRelogin(['a'], 'highest')
  assert.equal(calls[0].data.workspaceMode, 'original')
  assert.equal(calls[1].data.workspaceMode, 'highest')
  await pushRelogin([{ id: 'a', revision: 17 }], undefined, undefined, {
    a: { accountId: 'original-free', switchWorkspace: true },
  })
  assert.deepEqual(JSON.parse(JSON.stringify(calls[2].data)), {
    ids: ['a'],
    revisions: { a: 17 },
    selections: { a: { accountId: 'original-free', switchWorkspace: true } },
  })
})

test('manual push carries the complete edited account form with the confirmed versions', async () => {
  const calls = []
  const { pushRelogin } = load('../src/api/modules/relogin.ts', {
    '../request': async config => calls.push(config),
  })
  const form = {
    settings: { enabled: true, customName: 'Edited account', weight: 7, concurrencyLimit: 3, groupIds: ['grp_edited'], modelAccess: { mode: 'allowlist', models: ['model-demo'] }, egressMode: 'unchanged' },
    outboundProxyId: 'proxy-edited',
    qualityTemplate: { id: 'quality-demo', revision: 2 },
  }
  await pushRelogin([{ id: 'a', revision: 17 }], { id: 'template-demo', revision: 4 }, undefined, undefined, form)
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].data)), {
    ids: ['a'],
    revisions: { a: 17 },
    template: { id: 'template-demo', revision: 4 },
    newAccount: form,
  })
  await pushRelogin([{ id: 'existing', revision: 9 }])
  assert.equal('newAccount' in calls[1].data, false)
})

test('queue availability explains active work and pause without blocking idle failed accounts', () => {
  const { queueDisabledReason, queueButtonLabel } = load('../src/views/relogin/maintenance.ts')
  assert.equal(queueDisabledReason({ status: 'failed' }, false, false), undefined)
  assert.equal(queueButtonLabel({ status: 'failed' }, false), '立即重登')
  for (const status of ['queued', 'running', 'pushing']) {
    assert.ok(queueDisabledReason({ status }, false, false))
    assert.notEqual(queueButtonLabel({ status }, false), '立即重登')
  }
  assert.match(queueDisabledReason({ status: 'ready' }, false, true), /暂停/)
  assert.match(queueDisabledReason({ status: 'ready', maintenance: { state: 'running' } }, false, false), /维护/)
})

test('queued task state takes precedence over older completed maintenance', () => {
  const { maintenanceResult, queueButtonLabel, maintenanceBusy } = load('../src/views/relogin/maintenance.ts', {
    './presentation': { processingStatus },
  })
  const row = { status: 'queued', message: '等待重登', maintenance: { state: 'succeeded', checkedAt: '2026-01-01T00:00:00Z' } }
  assert.equal(maintenanceResult(row).label, '排队中')
  assert.equal(maintenanceBusy(row), true)
  row.status = 'failed'
  row.maintenance.state = 'cancelled'
  assert.equal(maintenanceResult(row).label, '已取消')
  assert.equal(queueButtonLabel(row, false), '立即重登')
  assert.equal(maintenanceBusy(row), false)
})

test('queue workspace cards use the observed directory without inventing names or plans', () => {
  const { knownMaintenanceWorkspaces } = load('../src/views/relogin/maintenance.ts', {
    './presentation': { processingStatus },
  })
  const row = { workspaceId: 'pool-only', planType: 'business' }
  assert.equal(knownMaintenanceWorkspaces(row).length, 0)
  row.maintenance = { workspaces: [
    { id: 'team-a', name: 'Research', planType: 'business', available: true },
    { id: 'team-a', name: 'Alias', planType: 'business', available: true },
    { id: 'team-b', name: '', planType: null, available: false },
  ] }
  const choices = knownMaintenanceWorkspaces(row)
  assert.deepEqual(Array.from(choices, item => item.id), ['team-a', 'team-b'])
  assert.equal(choices[0].name, 'Research')
  assert.equal(choices[1].planType, null)
  assert.equal(choices[1].available, false)
})
