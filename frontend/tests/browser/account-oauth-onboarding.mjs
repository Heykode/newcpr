import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium, webkit } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5327'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/newcpr-import-template-qa'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], { env: { ...process.env, QA_PORT: port }, stdio: 'ignore' })
  let browser
  try {
    let ready = false
    for (let i = 0; i < 100; i++) {
      assert.equal(server.exitCode, null, 'isolated server must own its port')
      try {
        if ((await fetch(`${base}/accounts`)).ok) {
          ready = true
          break
        }
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    assert.ok(ready)
    for (const engine of [chromium, webkit]) {
      browser = await engine.launch({ headless: true, executablePath: engine === chromium ? process.env.CHROME_PATH || undefined : undefined })
      await onboarding(browser, base, output, engine.name())
      await browser.close()
      browser = undefined
    }
  }
  finally {
    await browser?.close()
    server.kill('SIGTERM')
    if (server.exitCode === null)
      await new Promise(resolve => server.once('exit', resolve))
  }
}

async function onboarding(browser, base, output, engine) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce', locale: 'zh-CN' })
  page.setDefaultTimeout(30000)
  await page.addInitScript(() => {
    window.modalTransitions = {}
    new MutationObserver(() => {
      for (const phase of ['enter', 'leave']) {
        const mask = document.querySelector(`.cp-modal-${phase}-active`)
        const panel = mask?.querySelector('.cp-modal-panel')
        if (!panel)
          continue
        const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches
        window.modalTransitions[`${phase}-${reduced}`] = [mask, panel].map(element => getComputedStyle(element).transitionProperty)
      }
    }).observe(document, { attributes: true, attributeFilter: ['class'], childList: true, subtree: true })
  })
  const errors = []
  const submissions = []
  const oauthCompletions = []
  const oauthStarts = []
  const groupId = 'grp_00000000000000000000000000000001'
  const template = {
    id: 'template-import',
    revision: 3,
    config: {
      name: '导入预填模板',
      enabled: false,
      concurrencyLimit: 4,
      weight: 9,
      groupIds: [groupId],
      outboundProxyId: 'proxy-template',
      preserveOutboundProxy: false,
      requestProxySource: 'account',
      egressMode: 'unchanged',
      responsesUpstream: 'excel',
      excelModelsFollowGlobal: true,
      excelCacheCreationAsInput: false,
      excelIgnoreEncryptedContent: true,
      excel403Action: 'disable_excel',
    },
  }
  const qualityTemplate = {
    id: 'quality-template-import',
    revision: 2,
    name: '导入监测模板',
    config: { model: 'gpt-6-astra', enabled: true, detectionMode: 'answer' },
  }
  const respond = (route, data) => route.fulfill({ json: { code: 200, message: 'ok', data } })
  page.on('pageerror', (error) => {
    errors.push(error.message)
    console.error(error.message)
  })
  page.on('response', (response) => {
    if (new URL(response.url()).pathname.startsWith('/dev/api/') && response.status() >= 400)
      errors.push(`${response.status()} ${new URL(response.url()).pathname}`)
  })
  await page.route('**/dev/api/**', async (route) => {
    const request = route.request()
    const path = new URL(request.url()).pathname.replace(/^\/dev/, '')
    if (path === '/api/admin/accounts/oauth/start') {
      oauthStarts.push(request.postDataJSON())
      return respond(route, { flowId: `synthetic-oauth-${oauthStarts.length}`, authorizationUrl: 'https://example.com/authorize', expiresAt: new Date(Date.now() + 60000).toISOString() })
    }
    if (path === '/api/admin/accounts/oauth/complete') {
      oauthCompletions.push(request.postDataJSON())
      return respond(route, { accountId: 'acct_synthetic_oauth', configRevision: 2, credentialRevision: 1 })
    }
    if (path === '/api/admin/relogin/templates')
      return respond(route, [template])
    if (path === '/api/admin/quality-ops/templates')
      return respond(route, [qualityTemplate])
    if (path === '/api/admin/accounts/reset-credits/cache' || path === '/api/admin/accounts/reset-credits/batches')
      return respond(route, [])
    if (path === '/api/admin/account-groups/monitor')
      return respond(route, { items: [], generatedAt: new Date().toISOString(), refreshing: false, pendingGroupIds: [] })
    if (path === '/api/admin/account-groups')
      return respond(route, { items: [{ id: groupId, name: '模板分组', color: '#FFFFFFFF', enabled: true }], page: { page: 1, totalPages: 1 } })
    if (path === '/api/admin/proxies')
      return respond(route, { items: [{ id: 'proxy-template', enabled: true, name: '模板代理', endpoint: 'http://proxy.example:8080', lastTest: { success: true } }], page: { page: 1, totalPages: 1 } })
    if (path === '/api/admin/ipv6-egress')
      return respond(route, { revision: 1, defaultMode: 'unchanged', addresses: [], accountOverrides: {}, fixedBindings: {} })
    if (path === '/api/admin/accounts/import-tasks') {
      if (request.method() === 'GET')
        return respond(route, { items: [] })
      submissions.push(request.postDataJSON())
      return respond(route, { taskId: 'task-template', createdAt: new Date().toISOString(), finishedAt: null, stopRequested: false, total: 1, counts: { pending: 1, running: 0, succeeded: 0, failed: 0, unknown: 0, skipped: 0, importedAccounts: 0 } })
    }
    return route.continue()
  })
  const dialog = page.getByRole('dialog', { name: /^(账号设置|导入账号)$/ })
  await page.goto(`${base}/accounts`)
  for (const [provider, label, mode] of [['antigravity', 'Antigravity', 'oauth'], ['openai', 'Codex', 'oauth'], ['openai', 'Codex', 'siwc']]) {
    process.stdout.write(`${engine}: ${provider} ${mode}\n`)
    await page.emulateMedia({ reducedMotion: mode === 'siwc' ? 'no-preference' : 'reduce' })
    await page.getByRole('button', { name: /^(导入账号|Import)$/ }).click()
    await dialog.getByRole('radio', { name: label, exact: true }).click()
    await dialog.getByRole('textbox', { name: '每账号月成本', exact: true }).fill('25.50')
    await dialog.locator('input[aria-label="续费起算日"]').fill('2026-11-01')
    await dialog.getByRole('combobox', { name: '导入账号模板', exact: true }).click()
    await page.getByRole('option', { name: template.config.name, exact: true }).click()
    assert.equal(await dialog.getByRole('textbox', { name: '每账号月成本', exact: true }).inputValue(), '25.50')
    await dialog.getByRole('button', { name: '继续导入', exact: true }).click()
    const generate = dialog.getByRole('button', { name: '生成授权链接', exact: true })
    const complete = dialog.getByRole('button', { name: '完成导入', exact: true })
    const callback = dialog.getByRole('textbox', { name: provider === 'antigravity' ? '完整回调地址' : '回调地址', exact: true })
    if (mode === 'siwc') {
      const siwc = dialog.getByRole('radio', { name: 'SIWC', exact: true })
      const name = dialog.getByPlaceholder('输入在 ChatGPT 中显示的智能体名称')
      await siwc.click()
      assert.ok(await generate.isDisabled())
      await name.fill('测试'.repeat(90))
      assert.ok(await generate.isDisabled())
      await name.fill('Synthetic Agent')
      await generate.click()
      await dialog.locator('pre').waitFor()
      await callback.fill('synthetic-old')
      await name.fill('  Updated Agent  ')
      await dialog.locator('pre').waitFor({ state: 'hidden' })
      assert.equal(await callback.inputValue(), '')
      assert.ok(await complete.isDisabled())
      await generate.click()
      await dialog.locator('pre').waitFor()
      await dialog.getByRole('radio', { name: 'OAuth', exact: true }).click()
      await dialog.locator('pre').waitFor({ state: 'hidden' })
      assert.ok(await complete.isDisabled())
      await siwc.click()
      await name.fill('  Updated Agent  ')
    }
    await generate.click()
    await dialog.locator('pre').waitFor()
    assert.equal(oauthStarts.at(-1).authenticationKind, mode === 'siwc' ? 'siwc' : undefined)
    assert.equal(oauthStarts.at(-1).agentName, mode === 'siwc' ? 'Updated Agent' : undefined)
    const target = provider === 'antigravity' ? 'localhost:8085' : mode === 'siwc' ? '127.0.0.1:1455' : 'localhost:1455'
    await callback.fill(`http://${target}/auth/callback?state=synthetic&code=synthetic${mode === 'siwc' ? '&client_id=synthetic' : ''}`)
    if (provider === 'antigravity') {
      await dialog.getByRole('button', { name: '上一步', exact: true }).click()
      await dialog.getByRole('textbox', { name: '每账号月成本', exact: true }).fill('30')
      await dialog.getByRole('button', { name: '继续导入', exact: true }).click()
      assert.equal(await dialog.getByRole('button', { name: '完成导入', exact: true }).isDisabled(), true)
      await dialog.getByRole('button', { name: '生成授权链接', exact: true }).click()
      await callback.fill('http://localhost:8085/auth/callback?state=synthetic-new&code=synthetic-new')
    }
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: width < 500 ? 844 : 1000 })
      await callback.scrollIntoViewIfNeeded()
      assert.ok(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      const clipped = await dialog.locator('[role="radio"],footer button').evaluateAll(buttons => buttons
        .filter(button => button.scrollWidth > button.clientWidth + 1 || button.getBoundingClientRect().right > window.innerWidth)
        .map(button => button.textContent.trim()))
      assert.deepEqual(clipped, [], `${engine} ${mode} ${width}: ${clipped}`)
      await page.screenshot({ path: `${output}/${engine}-${mode}-${provider}-${width}.png`, fullPage: true })
    }
    const expectedCallback = await callback.inputValue()
    await complete.click()
    await dialog.waitFor({ state: 'detached' })
    const submitted = oauthCompletions.at(-1)
    assert.equal(submitted.flowId, `synthetic-oauth-${oauthStarts.length}`)
    assert.equal(submitted.callbackUrl, expectedCallback)
    assert.equal(submitted.provider, provider)
    assert.deepEqual(submitted.settings.purchaseCost, { amountCny: provider === 'antigravity' ? '30' : '25.50', cycleStart: '2026-11-01' })
    assert.equal(submitted.settings.weight, 9)
    assert.equal(submitted.settings.concurrencyLimit, 4)
    assert.deepEqual(submitted.settings.groupIds, [groupId])
    assert.equal(submitted.settings.enabled, false)
    if (provider === 'antigravity') {
      assert.equal(submitted.settings.credentialProxyId, undefined)
      assert.equal(submitted.settings.egressMode, undefined)
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
  }
  const transitions = await page.evaluate(() => window.modalTransitions)
  for (const phase of ['enter', 'leave']) {
    assert.deepEqual(transitions[`${phase}-false`], ['opacity', 'transform'])
    assert.deepEqual(transitions[`${phase}-true`], ['none', 'none'])
  }
  assert.deepEqual(errors, [])
  process.stdout.write(`Passed ${engine}: Google, Codex OAuth and SIWC, templates, cost, modal transitions and three viewport widths.\n`)
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
