import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { accounts } from '../fixtures/relogin-count-data.mjs'

const base = process.env.QA_BASE_URL || 'http://127.0.0.1:5398'
const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-outbound-privacy'
const list = items => ({ items, page: { page: 1, pageSize: 20, total: items.length, totalPages: 1 } })
const endpoint = 'http://proxy.example:8080'
const exits = { exitIpv4: '192.0.2.1', exitIpv6: '2001:db8::1' }
const detectedLocation = { ...exits, location: { country: 'JP', city: 'Tokyo', timezone: 'Asia/Tokyo' } }
const lastTest = { ...exits, success: true, latencyMs: 35 }
const first = { id: 'proxy-a', revision: 3, name: 'Primary', enabled: true, accountCount: 0, endpoint, detectedLocation, lastTest }
const commonName = `Secondary-${'long'.repeat(35)}`
const second = { ...first, id: 'proxy-b', name: `${commonName}-east`, accountCount: 1234, lastTest: { ...lastTest, latencyMs: 78 } }
const similar = { ...second, id: 'proxy-c', name: `${commonName}-west` }
const options = [
  first,
  { ...first, id: 'inactive', name: 'Disabled', enabled: false },
  second,
  similar,
  { ...first, id: 'changed', name: 'Changed', lastTest: { ...lastTest, exitIpv6: null } },
  { ...first, id: 'conflict', name: 'Conflict', lastTest: { ...lastTest, location: { status: 'conflict' } } },
  { ...first, id: 'failed', name: 'Failed', lastTest: { ...lastTest, success: false } },
  { ...first, id: 'manual', name: 'Manual', detectedLocation: null, requestLocation: detectedLocation.location, lastTest: null },
]
const account = { ...accounts[0], outboundProxyId: first.id, outboundProxyEndpoint: endpoint, credentialProxyId: first.id }
const settings = {
  configRevision: 1,
  rotationStrategy: 'smart',
  quotaResetWindowWeights: { fiveHour: 0, weekly: 1, monthly: 0, toleranceMinutes: 30 },
  quotaResetWindowWeightsDefaults: { fiveHour: 0, weekly: 1, monthly: 0, toleranceMinutes: 0 },
  refreshMarginSeconds: 300,
  refreshConcurrency: 2,
  maxConcurrentPerAccount: 3,
  requestIntervalMs: 0,
  usageRetentionDays: 31,
  opsEventRetentionDays: 30,
  auditRetentionDays: 90,
  requestTuning: {},
  modelMappings: {},
  openaiRequestSettings: { requestCountry: { mode: 'follow_location' }, correlationScope: 'client_account', oauthGuardianReviewModel: true, residency: 'us' },
  openaiWebsocketPool: { enabled: true, maxAgeMs: 3300000, fastPathBudgetMs: 800, idleTimeoutMs: 300000, streamIdleTimeoutMs: 300000 },
}

async function setup(page) {
  const updates = []
  const previews = []
  const saves = []
  const probes = []
  const errors = []
  page.on('pageerror', error => errors.push(error.message))
  await page.route('**/*', async (route) => {
    const request = route.request()
    const url = new URL(request.url())
    if (url.origin !== base)
      return route.abort()
    const path = url.pathname.replace(/^\/dev\//, '/')
    if (!path.startsWith('/api/'))
      return route.continue()
    const send = data => route.fulfill({ json: { code: 200, message: 'ok', data } })
    if (path.includes('/auth/'))
      return send({ authenticated: true })
    if (path.endsWith('/accounts'))
      return send({ ...list([account]), summary: { total: 1, normal: 1, error: 0, rateLimited: 0, disabled: 0, quotaExhausted: 0 } })
    if (path.endsWith('/proxies'))
      return send(list(options))
    if (path.endsWith('/proxies/test')) {
      probes.push(request.postDataJSON())
      return send({ ...second, accountCount: 1235, lastTest: { ...lastTest, latencyMs: 99, exitIpv6: null } })
    }
    if (path.endsWith('/accounts/update')) {
      updates.push(request.postDataJSON())
      return send({ account })
    }
    if (path.endsWith('/settings/privacy/preview')) {
      const { policy, ...sample } = request.postDataJSON()
      previews.push(policy)
      return send({ ...sample, outcomes: [] })
    }
    if (path.endsWith('/settings/update')) {
      const body = request.postDataJSON()
      saves.push(body)
      return send({ ...settings, ...body, configRevision: settings.configRevision + saves.length })
    }
    if (path.endsWith('/settings'))
      return send({ ...settings, ...saves.at(-1), configRevision: settings.configRevision + saves.length })
    if (path.endsWith('/notifications/channels')) {
      return send({
        smtp: { enabled: false, host: '', port: 465, security: 'tls', username: null, passwordSet: false, fromName: null, fromEmail: null },
        bark: { enabled: false, serverUrl: 'https://notifications.example.com', deviceKeySet: false, level: 'active', sound: null, volume: 5, call: false },
        lastTest: null,
        updatedAt: '2026-12-13T00:00:00Z',
      })
    }
    if (path.endsWith('/ipv6-egress'))
      return send({ revision: 1, defaultMode: 'unchanged', addresses: [], accountOverrides: {}, fixedBindings: {} })
    if (path.endsWith('/relogin'))
      return send({ items: [], settings: { concurrency: 1, paused: false } })
    if (path.endsWith('/models'))
      return send({ models: [] })
    if (/\/(?:cache|batches|templates|query)$/u.test(path))
      return send([])
    return send({ version: 'synthetic', ...list([]), hasUpdate: false, policy: { channel: 'stable', availableChannels: ['stable'] }, updateSupported: false })
  })
  return { errors, updates, previews, probes, saves }
}

async function fits(locator) {
  const layout = await locator.evaluate((el) => {
    const { left, right } = el.getBoundingClientRect()
    return { left, right, width: innerWidth, overflow: el.scrollWidth - el.clientWidth }
  })
  assert.ok(layout.left >= -1 && layout.right <= layout.width + 1 && layout.overflow <= 1, JSON.stringify(layout))
}

async function verify(page, width, label) {
  const { errors, updates, previews, probes, saves } = await setup(page)
  const press = locator => width < 760 ? locator.tap() : locator.click()
  const button = name => page.getByRole('button', { name, exact: true })
  const option = name => page.getByRole('option').filter({ hasText: name })
  const listbox = page.getByRole('listbox')
  const assertNoErrorToast = async () => assert.deepEqual(await page.locator('article[role="alert"]').allTextContents(), [])
  await page.goto(`${base}/accounts`)
  await press(button('编辑账号').first())
  const trigger = page.getByRole('combobox', { name: '出站隧道', exact: true })
  const selected = trigger.locator('xpath=ancestor::div[contains(@class,"cp-select")][1]')
  const count = button('已绑 0 个账号')
  await count.scrollIntoViewIfNeeded()
  await fits(selected)
  await selected.getByRole('img', { name: '日本' }).evaluate(image => image.decode())
  if (width < 760)
    await count.tap()
  else
    await count.hover()
  await page.getByRole('tooltip').filter({ hasText: '已绑 0 个账号' }).waitFor()
  assert.equal(await trigger.getAttribute('aria-expanded'), 'false')
  await press(trigger)
  await listbox.waitFor()
  await fits(listbox)
  assert.ok(await option('Disabled').isDisabled())
  assert.equal(await listbox.locator('button button').count(), 0)
  for (const name of ['Manual', 'Failed', 'Changed', 'Conflict'])
    assert.equal(await option(name).locator('img').count(), 0)
  for (const name of ['IPv6 地址池', 'Mihomo 会话代理池', '部署默认出口'])
    assert.equal(await option(name).count(), 1)
  for (const proxy of [similar, second]) {
    const row = option(proxy.name)
    await row.scrollIntoViewIfNeeded()
    await fits(row)
    for (const text of [proxy.name, proxy.endpoint]) {
      const field = row.getByText(text, { exact: true })
      await fits(field)
      assert.ok(await field.evaluate(el => el.clientHeight > 0 && el.scrollHeight <= el.clientHeight + 1))
    }
  }
  await page.screenshot({ path: `${output}/${label}-options.png` })
  await press(option(second.name).getByText('1234', { exact: true }))
  await listbox.waitFor({ state: 'hidden' })
  await button('已绑 1234 个账号').waitFor()
  await press(trigger)
  assert.equal(await option(second.name).getAttribute('aria-selected'), 'true')
  assert.equal(await option(similar.name).getAttribute('aria-selected'), 'false')
  await press(option('Primary').getByText('35 ms', { exact: true }))
  await count.waitFor()
  await trigger.press('ArrowDown')
  await listbox.waitFor()
  await trigger.press('ArrowDown')
  await trigger.press('Enter')
  await button('已绑 1234 个账号').waitFor()
  await press(button('出口连通 · 78 ms'))
  await page.getByRole('tooltip').filter({ hasText: exits.exitIpv6 }).waitFor()
  await press(button('测试出口'))
  await button('已绑 1235 个账号').waitFor()
  await button('出口连通 · 99 ms').waitFor()
  assert.equal(await selected.locator('img').count(), 0)
  assert.deepEqual(probes, [{ id: second.id, revision: 3, detectLocation: false }])
  await fits(selected)
  await page.screenshot({ path: `${output}/${label}-selected.png` })
  await press(button('保存账号设置'))
  await trigger.waitFor({ state: 'hidden' })
  assert.equal(updates.length, 1)
  assert.equal(updates[0].outboundProxyId, second.id)
  assert.equal(updates[0].credentialProxyId, undefined)
  assert.equal(updates[0].requestProxySource, 'account')
  await assertNoErrorToast()

  await Promise.all([
    page.waitForResponse(response => response.url().endsWith('/notifications/channels')),
    page.goto(`${base}/settings`),
  ])
  const advanced = button('共享重试与原生连接高级参数')
  const retries = page.getByRole('spinbutton', { name: '同账号重试次数', exact: true })
  const switches = page.getByRole('spinbutton', { name: '最大换号次数', exact: true })
  const attempts = page.getByRole('spinbutton', { name: '单个请求最多路由尝试次数', exact: true })
  const limit = width === 1440 ? '31' : '0'
  await press(advanced)
  await fits(advanced)
  assert.equal(await retries.inputValue(), '3')
  assert.equal(await switches.inputValue(), '31')
  assert.equal(await attempts.inputValue(), '32')
  for (const [name, text] of [['同账号重试次数说明', '普通 503 服务错误直接返回'], ['最大换号次数说明', '不占故障换号次数']]) {
    await press(button(name))
    const help = page.getByRole('dialog', { name, exact: true })
    await help.waitFor()
    assert.ok((await help.textContent()).includes(text))
    await fits(help)
    await page.keyboard.press('Escape')
    await help.waitFor({ state: 'hidden' })
  }
  await retries.fill('')
  await retries.blur()
  assert.equal(await retries.inputValue(), '')
  await retries.fill(limit)
  await switches.fill('0')
  await attempts.fill('8')
  await retries.evaluate(el => el.scrollIntoView({ block: 'center' }))
  for (const field of [retries, switches, attempts])
    await fits(field)
  await page.screenshot({ path: `${output}/${label}-retries.png` })
  await press(page.getByText('工作区隐私', { exact: true }).first())
  async function checkRule(dialog, name, size) {
    const field = dialog.getByRole('textbox', { name: '规则名称', exact: true })
    await field.waitFor()
    assert.equal(await field.inputValue(), name)
    assert.equal(await dialog.locator('[data-step-handle]').count(), size)
  }
  for (const [name, size] of [['清理 Git 元数据', 4], ['按账号与会话匿名化工作区', 6]]) {
    await press(button('从预设添加'))
    await press(page.getByText(name, { exact: true }).last())
    const dialog = page.getByRole('dialog', { name: '添加规则' })
    await dialog.waitFor()
    await checkRule(dialog, name, size)
    const sample = JSON.parse(await dialog.getByRole('textbox', { name: '测试样本', exact: true }).inputValue())
    assert.equal(sample.body.input[1].name, 'codex_git_state')
    await press(dialog.getByRole('button', { name: /^步骤 \d+：Git 快照全部字段/u }))
    assert.equal(await dialog.getByRole('textbox', { name: '字段路径', exact: true }).inputValue(), '$.*')
    await fits(dialog)
    await assertNoErrorToast()
    await page.screenshot({ path: `${output}/${label}-privacy-${size}.png` })
    await press(button('应用到草稿'))
    await dialog.waitFor({ state: 'hidden' })
    const [rule] = previews.at(-1).rules
    assert.equal(rule.name, name)
    assert.equal(rule.enabled, false)
    assert.equal(rule.steps.length, size)
    assert.equal(rule.steps.at(-1).selector, '$.*')
  }
  await press(button('编辑清理 Git 元数据'))
  const edit = page.getByRole('dialog', { name: '编辑规则', exact: true })
  await checkRule(edit, '清理 Git 元数据', 4)
  await press(edit.getByRole('button', { name: '应用到草稿' }))
  await edit.waitFor({ state: 'hidden' })
  assert.deepEqual(previews.at(-1).rules, previews[0].rules)
  assert.equal(saves.length, 0)
  await press(button('保存全部设置'))
  await page.getByText('设置已保存', { exact: true }).waitFor()
  assert.equal(saves.length, 1)
  assert.equal(saves[0].configRevision, 1)
  assert.equal(saves[0].requestTuning.maxSameAccountRetries, Number(limit))
  assert.equal(saves[0].requestTuning.maxAccountSwitches, 0)
  assert.equal(saves[0].requestTuning.maxRequestAttempts, 8)
  assert.equal(saves[0].requestTuning.websocketMaxRetries, 5)
  assert.deepEqual(saves[0].quotaResetWindowWeights, settings.quotaResetWindowWeights)
  assert.deepEqual(saves[0].codexPrivacyPolicy, { enabled: false, onError: 'skip_rule', rules: [previews[0].rules[0], previews[1].rules[0]] })
  await Promise.all([
    page.waitForResponse(response => response.url().endsWith('/settings') && response.request().resourceType() !== 'document'),
    page.reload(),
  ])
  await press(advanced)
  assert.equal(await retries.inputValue(), limit)
  assert.equal(await switches.inputValue(), '0')
  assert.equal(await attempts.inputValue(), '8')
  await press(page.getByText('工作区隐私', { exact: true }).first())
  await press(button('编辑按账号与会话匿名化工作区'))
  await checkRule(edit, '按账号与会话匿名化工作区', 6)
  await edit.getByRole('textbox', { name: '规则名称', exact: true }).fill('Discarded')
  await press(edit.getByRole('button', { name: '取消', exact: true }))
  await edit.waitFor({ state: 'hidden' })
  await press(button('编辑清理 Git 元数据'))
  await checkRule(edit, '清理 Git 元数据', 4)
  await press(edit.getByRole('button', { name: '取消', exact: true }))
  await edit.waitFor({ state: 'hidden' })
  await button('编辑按账号与会话匿名化工作区').waitFor()
  assert.equal(saves.length, 1)
  await assertNoErrorToast()
  assert.deepEqual(errors, [])
}

export async function main() {
  const { chromium, webkit } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  await mkdir(output, { recursive: true })
  for (const engine of [chromium, webkit]) {
    const browser = await engine.launch({ headless: true })
    try {
      for (const width of [1440, 390, 320]) {
        const label = `${engine.name()}-${width}`
        const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 950 }, reducedMotion: 'reduce', hasTouch: width < 760 })
        page.setDefaultTimeout(12000)
        try {
          await verify(page, width, label)
          process.stdout.write(`PASS ${label} outbound and privacy\n`)
        }
        catch (error) {
          await page.screenshot({ path: `${output}/${label}-failure.png` })
          throw error
        }
        finally {
          await page.close()
        }
      }
    }
    finally {
      await browser.close()
    }
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error)
    process.exitCode = 1
  })
}
