/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const playwright = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const browser = await playwright.chromium.launch({ headless: true, ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}) })
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-post-release-settings-qa'
  await mkdir(output, { recursive: true })
  const now = new Date().toISOString()
  const originalUa = 'codex_cli_rs/0.146.0 (Linux 6.8.0; x86_64) unknown'
  let settings = {
    configRevision: 1,
    quotaResetWindowWeights: { fiveHour: 0, weekly: 1, monthly: 0, toleranceMinutes: 30 },
    quotaResetWindowWeightsDefaults: { fiveHour: 0, weekly: 1, monthly: 0, toleranceMinutes: 0 },
    overloadWaitAction: 'switch_account',
    overloadRetryDelaysSeconds: [30, 60, 120],
    openaiRequestSettings: { requestCountry: { mode: 'follow_location' }, correlationScope: 'client_account', oauthGuardianReviewModel: true, residency: 'us', accountRoutingOverride: null },
    openaiWebsocketPool: { enabled: true, maxAgeMs: 3300000, fastPathBudgetMs: 800, idleTimeoutMs: 300000, streamIdleTimeoutMs: 300000 },
    modelMappings: {},
    refreshMarginSeconds: 300,
    refreshConcurrency: 4,
    maxConcurrentPerAccount: 5,
    requestIntervalMs: 0,
    sessionAffinityTtlHours: 24,
    rotationStrategy: 'smart',
    minCodexDesktopVersion: null,
    minCodexCliVersion: null,
    usageRetentionDays: 31,
    opsEventRetentionDays: 30,
    auditRetentionDays: 90,
    updatedAt: now,
  }
  let ua = {
    mode: 'custom',
    customUserAgent: originalUa,
    defaultUserAgent: originalUa,
    effectiveUserAgent: originalUa,
    effectiveDesktopUserAgent: 'Codex Desktop/26.901.51231 (Linux; x86_64)',
    coreVersion: '0.146.0',
    desktopVersion: '26.901.51231',
    osType: 'Linux',
    osVersion: '6.8.0',
    arch: 'x86_64',
    terminal: 'unknown',
    verified: false,
    defaultVerifiedAt: now,
  }
  const errors = []
  const writes = []
  const unexpected = []
  let pendingSave
  try {
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } })
    page.on('pageerror', error => errors.push(error.message))
    await page.route('**/dev/api/**', async (route) => {
      const request = route.request()
      const path = new URL(request.url()).pathname.replace('/dev', '')
      let data
      if (path === '/api/admin/auth/refresh' || path === '/api/admin/auth/status') {
        data = { authenticated: true, expiresAt: new Date(Date.now() + 3600000).toISOString() }
      }
      else if (path === '/api/admin/settings') {
        data = settings
      }
      else if (path === '/api/admin/settings/update') {
        const body = request.postDataJSON()
        assert.equal(body.configRevision, settings.configRevision)
        writes.push(body)
        if (pendingSave)
          await pendingSave.promise
        settings = { ...settings, ...body, configRevision: settings.configRevision + 1, updatedAt: now }
        data = settings
      }
      else if (path === '/api/admin/settings/admin-api-key') {
        data = { exists: false }
      }
      else if (path === '/api/admin/settings/pricing') {
        data = { defaults: {}, synced: {}, overrides: {}, supportedBands: {}, syncedAt: null, syncedAtDisplay: null }
      }
      else if (path === '/api/admin/settings/openai-user-agent') {
        if (request.method() === 'POST') {
          const body = request.postDataJSON()
          writes.push(body)
          ua = { ...ua, ...body, customUserAgent: body.userAgent, effectiveUserAgent: body.userAgent, osVersion: '6.12.8' }
        }
        data = ua
      }
      else if (path === '/api/admin/system/update/detail') {
        data = { enabled: false, status: 'idle', currentVersion: 'isolated-test' }
      }
      else if (path === '/api/admin/system/version') {
        data = { version: 'local-test', buildType: 'test' }
      }
      else if (path === '/api/admin/notifications/channels') {
        data = {
          smtp: { enabled: false, host: '', port: 465, security: 'tls', username: null, passwordSet: false, fromName: null, fromEmail: null },
          bark: { enabled: false, serverUrl: 'https://notifications.example.com', deviceKeySet: false, level: 'active', sound: null, volume: 5, call: false },
          lastTest: null,
          updatedAt: now,
        }
      }
      else {
        unexpected.push(`${request.method()} ${path}`)
        data = null
      }
      await route.fulfill({ json: { code: 200, message: 'ok', data } })
    })
    await page.goto(`${process.env.QA_BASE_URL || 'http://127.0.0.1:5177'}/settings`)
    const ttl = page.getByRole('spinbutton', { name: '会话账号绑定时长（小时）', exact: true })
    await ttl.waitFor()
    await page.waitForFunction(input => input.value !== '', await ttl.elementHandle())
    const guardian = page.getByRole('spinbutton', { name: 'Guardian 独立并发', exact: true })
    assert.equal(await guardian.inputValue(), '0')
    await guardian.fill('3')
    assert.equal(await ttl.inputValue(), '24')
    const affinity = page.getByRole('radiogroup', { name: '账号亲和模式', exact: true })
    assert.equal(await affinity.getByRole('radio').count(), 2)
    assert.equal(await affinity.getByRole('radio', { name: '严格', exact: true }).getAttribute('aria-checked'), 'true')
    await affinity.getByRole('radio', { name: '优先', exact: true }).click()
    await ttl.fill('48')
    await page.getByRole('button', { name: '保存全部设置', exact: true }).click()
    await page.getByText('设置已保存', { exact: true }).waitFor()
    assert.equal(writes[0].sessionAffinityTtlHours, 48)
    assert.equal(writes[0].accountAffinity, 'preferred')
    assert.equal(writes[0].rotationStrategy, 'smart')
    assert.equal(writes[0].openaiGuardianReservedConcurrency, 3)
    const os = page.getByRole('textbox', { name: 'OpenAI 出站系统版本', exact: true })
    await os.fill('6.12.8')
    await page.getByRole('region', { name: '平台客户端身份', exact: true }).getByRole('button', { name: '保存设置', exact: true }).click()
    await page.getByText('出站设置已保存', { exact: true }).waitFor()
    assert.equal(writes[1].userAgent, originalUa.replace('6.8.0', '6.12.8'))
    assert.equal(writes[1].mode, 'custom')
    assert.equal(Object.hasOwn(writes[1], 'tlsProfile'), false)
    assert.equal(Object.hasOwn(writes[1], 'sessionPolicy'), false)
    await page.reload()
    await ttl.waitFor()
    await page.waitForFunction(input => input.value !== '', await ttl.elementHandle())
    assert.equal(await ttl.inputValue(), '48')
    assert.equal(await guardian.inputValue(), '3')
    assert.equal(await affinity.getByRole('radio', { name: '优先', exact: true }).getAttribute('aria-checked'), 'true')
    assert.equal(await os.inputValue(), '6.12.8')
    await page.getByRole('button', { name: '共享重试与原生连接高级参数', exact: true }).click()
    const retryAfter = page.getByRole('spinbutton', { name: '上游建议等待上限（秒）', exact: true })
    assert.equal(await retryAfter.inputValue(), '240')
    await retryAfter.fill('400')
    const sameAccount = page.getByRole('radio', { name: '同账号重试', exact: true })
    const returnError = page.getByRole('radio', { name: '返回错误', exact: true })
    const switchAccount = page.getByRole('radio', { name: '尝试换号', exact: true })
    const delays = page.getByRole('textbox', { name: '过载时同账号重试间隔', exact: true })
    const save = page.getByRole('button', { name: '保存全部设置', exact: true })
    assert.equal(await switchAccount.getAttribute('aria-checked'), 'true')
    assert(await delays.isEnabled())
    await sameAccount.click()
    await delays.fill('1.5')
    await delays.press('Enter')
    await returnError.click()
    await save.click()
    await page.getByText('重试间隔只能填写非负整数秒', { exact: true }).waitFor()
    assert.equal(writes.length, 2)
    assert(await delays.isEnabled())
    await delays.press('Backspace')
    await delays.fill('0')
    await delays.press('Enter')
    pendingSave = Promise.withResolvers()
    const saving = page.waitForRequest(request => request.url().endsWith('/api/admin/settings/update'))
    try {
      await save.click()
      await saving
      for (const control of [sameAccount, returnError, switchAccount, delays, retryAfter])
        assert(await control.isDisabled())
    }
    finally {
      pendingSave.resolve()
      pendingSave = undefined
    }
    await save.waitFor()
    assert.equal(settings.overloadWaitAction, 'return_error')
    assert.deepEqual(settings.overloadRetryDelaysSeconds, [30, 60, 120, 0])
    assert.equal(settings.requestTuning.maxRetryAfterSeconds, 400)
    assert(await delays.isEnabled())
    await sameAccount.click()
    const retrySaved = page.waitForResponse(response => response.url().endsWith('/api/admin/settings/update'))
    await save.click()
    await retrySaved
    assert.equal(settings.overloadWaitAction, 'retry_same_account')
    assert.deepEqual(settings.overloadRetryDelaysSeconds, [30, 60, 120, 0])
    await page.reload()
    await ttl.waitFor()
    await page.waitForFunction(input => input.value !== '', await ttl.elementHandle())
    await page.getByRole('button', { name: '共享重试与原生连接高级参数', exact: true }).click()
    assert.equal(await retryAfter.inputValue(), '400')
    assert.equal(await sameAccount.getAttribute('aria-checked'), 'true')
    assert(await delays.isEnabled())
    for (const [name, width, height] of [['desktop', 1440, 1000], ['mobile', 390, 844]]) {
      await page.setViewportSize({ width, height })
      await affinity.getByRole('radio', { name: '严格', exact: true }).click()
      const saved = page.waitForResponse(response => response.url().endsWith('/api/admin/settings/update') && response.request().method() === 'POST')
      await page.getByRole('button', { name: '保存全部设置', exact: true }).click()
      assert.equal((await saved).status(), 200)
      await page.reload()
      await ttl.waitFor()
      await page.waitForFunction(input => input.value !== '', await ttl.elementHandle())
      assert.equal(await affinity.getByRole('radio', { name: '严格', exact: true }).getAttribute('aria-checked'), 'true')
      await ttl.scrollIntoViewIfNeeded()
      await page.screenshot({ path: `${output}/${name}-runtime.png` })
      await guardian.scrollIntoViewIfNeeded()
      await page.screenshot({ path: `${output}/${name}-guardian.png` })
      await os.scrollIntoViewIfNeeded()
      await page.screenshot({ path: `${output}/${name}-os.png` })
      await page.getByRole('button', { name: '共享重试与原生连接高级参数', exact: true }).click()
      await retryAfter.scrollIntoViewIfNeeded()
      assert.equal(await retryAfter.inputValue(), '400')
      await page.screenshot({ path: `${output}/${name}-retry-after.png` })
      if (name === 'mobile') {
        await page.mouse.move(0, 0)
        const truncated = page.locator('p.truncate[tabindex="0"]').first()
        // 滚动会主动关闭提示，等待视口稳定后再悬停。
        await truncated.evaluate(async (node) => {
          node.scrollIntoView({ block: 'center', behavior: 'instant' })
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
        })
        assert.ok(await truncated.evaluate(node => node.scrollWidth > node.clientWidth))
        const tooltip = page.getByRole('tooltip').getByText((await truncated.textContent()).trim(), { exact: true })
        await truncated.hover()
        await tooltip.waitFor({ timeout: 5000 })
        await page.keyboard.press('Escape')
        await tooltip.waitFor({ state: 'detached' })
      }
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1)
      assert.equal(overflow, false, `${name} overflow`)
    }
    assert.deepEqual(errors, [])
    assert.deepEqual(unexpected, [])
    console.log(JSON.stringify({ screenshots: output, writes: writes.length, errors }))
  }
  finally {
    await browser.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
