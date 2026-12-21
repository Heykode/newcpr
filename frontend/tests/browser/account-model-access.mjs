import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { toc } from '@lobehub/icons-vue/es/toc'
import { createServer } from 'vite'
import { accounts as fixtures } from '../fixtures/relogin-count-data.mjs'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}),
  })
  const server = process.env.QA_BASE_URL
    ? null
    : await createServer({
        root: fileURLToPath(new URL('../..', import.meta.url)),
        optimizeDeps: { include: toc.map(({ id }) => `@lobehub/icons-vue/es/${id}/components/Mono`) },
        server: { host: '127.0.0.1', port: 0 },
        plugins: [{ name: 'isolated-model-access', configResolved(config) { config.server.proxy = {} } }],
      })
  await server?.listen()
  const base = process.env.QA_BASE_URL || `http://127.0.0.1:${server.httpServer.address().port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-model-access-qa'
  await mkdir(output, { recursive: true })
  const reducedMotion = process.env.QA_REDUCED_MOTION || 'reduce'
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1440, height: 1000 }, reducedMotion, hasTouch: true })
  const accounts = fixtures.map(account => ({
    ...structuredClone(account),
    turnStateInjectionEnabled: false,
    modelAccess: { mode: 'all', models: [] },
  }))
  const updates = []
  const errors = []
  let catalogFails = false
  let catalogMissing = false
  let observedAt = '2026-10-01T16:00:00+08:00'
  let observedAtDisplay = '2026-10-01 16:00:00'
  let catalogRequests = 0
  page.on('pageerror', error => errors.push(error.message))
  page.on('response', (response) => {
    if (new URL(response.url()).pathname.startsWith('/assets/') && response.status() >= 400)
      errors.push(`Static asset failed: ${response.status()}`)
  })
  // All API traffic stays inside this synthetic browser fixture.
  await page.route(/\/(?:dev\/)?api\//, async (route) => {
    const request = route.request()
    const path = new URL(request.url()).pathname.replace(/^\/dev(?=\/)/, '')
    if (!path.startsWith('/api/'))
      return route.continue()
    let data
    let status = 200
    if (path === '/api/admin/auth/status') {
      data = { authenticated: true }
    }
    else if (path === '/api/admin/system/version') {
      data = { version: 'local-test', buildType: 'test' }
    }
    else if (path === '/api/admin/accounts') {
      data = { items: accounts, page: { page: 1, pageSize: 20, total: 3, totalPages: 1 }, summary: { total: 3, normal: 3, error: 0, rateLimited: 0, disabled: 0, quotaExhausted: 0 } }
    }
    else if (path === '/api/admin/accounts/models' || path === '/api/admin/accounts/models/refresh') {
      catalogRequests += 1
      status = catalogFails ? 503 : 200
      data = { models: (catalogMissing ? ['model-b'] : ['model-a', 'model-b', `long-model-${'x'.repeat(100)}`]).map(id => ({ id, label: id, daybreak: id.startsWith('long-model-') ? ['blue', 'red'] : [] })), observedAt, observedAtDisplay }
    }
    else if (path === '/api/admin/accounts/update' || path === '/api/admin/accounts/batch-update') {
      const body = request.postDataJSON()
      updates.push(body)
      for (const account of accounts.filter(item => (body.accountIds || [body.accountId]).includes(item.id))) {
        if (body.modelAccess)
          account.modelAccess = structuredClone(body.modelAccess)
      }
      data = { accountId: body.accountId, accountIds: body.accountIds, configRevision: updates.length + 1 }
    }
    else if (['/api/admin/relogin/accounts/query', '/api/admin/accounts/reset-credits/batches', '/api/admin/accounts/reset-credits/cache', '/api/admin/relogin/templates', '/api/admin/quality-ops/templates'].includes(path)) {
      data = []
    }
    else if (path === '/api/admin/ipv6-egress') {
      data = { revision: 1, defaultMode: 'unchanged', addresses: [], accountOverrides: {}, fixedBindings: {} }
    }
    else {
      data = { items: [], page: { page: 1, pageSize: 200, total: 0, totalPages: 0 } }
    }
    await route.fulfill({ status, contentType: 'application/json', body: JSON.stringify({ code: status, message: status === 200 ? 'ok' : 'synthetic catalog unavailable', data }) })
  })
  const dialog = page.getByRole('dialog')
  const row = id => page.locator(`tbody tr[data-row-key="${id}"]`)
  const first = () => row('acct_sample_0')
  async function close() {
    await dialog.getByRole('button', { name: '取消未保存更改', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
  }
  async function open() {
    await first().getByRole('button', { name: '编辑账号', exact: true }).click()
    await dialog.getByRole('radio', { name: '不限制', exact: true }).waitFor()
  }
  async function openCatalogHelp() {
    const help = dialog.getByRole('button', { name: '模型目录说明', exact: true })
    // Viewport changes can dismiss hover content. Reopen with keyboard focus,
    // without a click toggling the panel closed after its delayed focus open.
    await page.mouse.move(0, 0)
    await help.focus()
    // The shared popover opens on keyboard-visible focus. Walk out and back
    // with real Tab input so a preceding mouse click cannot suppress it.
    await help.press('Shift+Tab')
    await page.keyboard.press('Tab')
    await page.waitForFunction(() => {
      const trigger = document.querySelector('button[aria-label="模型目录说明"]')
      return trigger === document.activeElement && trigger?.getAttribute('aria-expanded') === 'true'
    })
    await page.getByRole('tooltip').filter({ hasText: '目录展示模型 ID 和上游声明的档位' }).waitFor()
    return help
  }
  async function layouts(label) {
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: width < 500 ? 844 : 1000 })
      assert.ok(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      if (label === 'catalog-help') {
        await openCatalogHelp()
        const tooltip = page.getByRole('tooltip').filter({ hasText: '目录展示模型 ID 和上游声明的档位' })
        await tooltip.waitFor()
        const bounds = await tooltip.boundingBox()
        assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width + 1)
      }
      await page.evaluate(() => document.fonts.ready)
      await page.screenshot({ path: `${output}/${label}-${width}.png`, fullPage: true })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
  }
  try {
    await page.goto(`${base}/accounts`)
    await first().waitFor()
    await open()
    assert.equal(catalogRequests, 0, 'unrestricted editing needs no catalog request')
    await dialog.getByRole('radio', { name: '白名单', exact: true }).click()
    await dialog.getByRole('checkbox', { name: 'model-a', exact: true }).locator('..').click()
    await dialog.getByText(observedAtDisplay, { exact: true }).waitFor()
    const longModel = dialog.getByRole('checkbox', { name: /long-model-.*Daybreak Blue.*Daybreak Red/ })
    await longModel.locator('..').tap()
    const hint = page.locator('[data-cp-placement]').filter({ hasText: /long-model-.*Daybreak Blue.*Daybreak Red/ })
    await hint.waitFor()
    assert.equal(await longModel.isChecked(), true)
    await longModel.locator('..').tap()
    assert.equal(await longModel.isChecked(), false)
    await longModel.press('Escape')
    await hint.waitFor({ state: 'hidden' })
    assert.equal(await dialog.isVisible(), true)
    await layouts('catalog-help')
    const help = await openCatalogHelp()
    assert.equal(await help.getAttribute('aria-expanded'), 'true', 'help must be open when Escape is sent')
    await help.press('Escape')
    await page.waitForTimeout(450)
    assert.equal(await help.getAttribute('aria-expanded'), 'false')
    assert.equal(await dialog.isVisible(), true, 'Escape must not close the account editor')
    observedAt = '2026-10-02T16:00:00+08:00'
    observedAtDisplay = '2026-10-02 16:00:00'
    await dialog.getByRole('button', { name: '刷新模型', exact: true }).click()
    await dialog.getByText(observedAtDisplay, { exact: true }).waitFor()
    catalogFails = true
    await dialog.getByRole('button', { name: '刷新模型', exact: true }).click()
    await dialog.getByRole('alert').filter({ hasText: '模型列表加载失败' }).waitFor()
    assert.equal(await dialog.getByText(observedAtDisplay, { exact: true }).isVisible(), true, 'failed refresh preserves the last successful observation')
    assert.equal(await dialog.getByRole('checkbox', { name: 'model-a', exact: true }).isChecked(), true)
    catalogFails = false
    await dialog.getByRole('button', { name: '刷新模型', exact: true }).click()
    await dialog.getByRole('alert').filter({ hasText: '模型列表加载失败' }).waitFor({ state: 'hidden' })
    await layouts('edit-allowlist')
    await dialog.getByRole('button', { name: '保存账号设置', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    assert.deepEqual(updates[0].modelAccess, { mode: 'allowlist', models: ['model-a'] })
    await open()
    assert.equal(await dialog.getByRole('checkbox', { name: 'model-a', exact: true }).isChecked(), true)
    await close()
    catalogMissing = true
    await open()
    const missing = dialog.getByRole('group', { name: '自定义', exact: true }).getByRole('checkbox', { name: 'model-a', exact: true })
    await missing.waitFor()
    assert.equal(await missing.isChecked(), true)
    await layouts('missing-model')
    const cleanup = page.getByRole('button', { name: '清理目录缺失模型', exact: true })
    await cleanup.click()
    const cleanupDialog = page.getByRole('dialog', { name: '清理目录缺失模型', exact: true })
    await cleanupDialog.waitFor()
    await cleanupDialog.getByRole('checkbox', { name: 'model-a', exact: true }).locator('..').click()
    assert.equal(await cleanupDialog.getByRole('button', { name: /移除所选/ }).isDisabled(), true, 'cleanup cannot erase the entire allowlist')
    await cleanupDialog.getByRole('checkbox').press('Escape')
    await cleanupDialog.waitFor({ state: 'hidden' })
    assert.equal(await dialog.isVisible(), true, 'Escape closes cleanup only')
    assert.equal(await cleanup.evaluate(element => element === document.activeElement), true)
    await cleanup.click()
    assert.equal(await cleanupDialog.getByRole('checkbox').isChecked(), false, 'reopening clears the draft selection')
    await cleanupDialog.getByRole('button', { name: '取消', exact: true }).click()
    await cleanupDialog.waitFor({ state: 'detached' })
    assert.equal(await cleanup.evaluate(element => element === document.activeElement), true, 'cancel restores the cleanup trigger')

    await cleanup.click()
    await cleanupDialog.getByRole('checkbox').waitFor()
    const search = dialog.getByRole('textbox', { name: '搜索或添加模型', exact: true })
    await search.click()
    await cleanupDialog.waitFor({ state: 'detached' })
    assert.equal(await search.evaluate(element => element === document.activeElement), true, 'outside clicks keep focus on the chosen input')

    await cleanup.click()
    await cleanupDialog.getByRole('checkbox').waitFor()
    await cleanupDialog.getByRole('button', { name: '取消', exact: true }).evaluate(async (button) => {
      button.click()
      await new Promise(resolve => requestAnimationFrame(resolve))
      document.querySelector('button[aria-label="清理目录缺失模型"]').click()
    })
    await page.waitForTimeout(250)
    assert.equal(await cleanup.getAttribute('aria-expanded'), 'true', 'a rapid reopen stays open')
    assert.equal(await cleanupDialog.getByRole('checkbox').evaluate(element => element === document.activeElement), true, 'a stale exit does not steal focus from the reopened panel')
    await cleanupDialog.getByRole('checkbox').press('Escape')
    await cleanupDialog.waitFor({ state: 'detached' })
    assert.equal(await cleanup.evaluate(element => element === document.activeElement), true)
    await dialog.getByRole('checkbox', { name: 'model-b', exact: true }).locator('..').click()
    const updatesBeforeCleanup = updates.length
    await cleanup.click()
    await cleanupDialog.getByRole('checkbox', { name: 'model-a', exact: true }).locator('..').click()
    await cleanupDialog.getByRole('button', { name: /移除所选/ }).click()
    await cleanupDialog.waitFor({ state: 'hidden' })
    assert.equal(await dialog.getByRole('checkbox', { name: 'model-a', exact: true }).count(), 0)
    assert.equal(await dialog.getByRole('checkbox', { name: 'model-b', exact: true }).isChecked(), true)
    assert.equal(updates.length, updatesBeforeCleanup, 'cleanup only updates the unsaved form')
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === '刷新模型', undefined, { timeout: 3000 })
    await close()
    catalogMissing = false
    catalogFails = true
    await open()
    await dialog.getByRole('alert').filter({ hasText: '模型列表加载失败' }).waitFor()
    assert.equal(await dialog.getByText(observedAtDisplay, { exact: true }).count(), 0, 'failed initial load must not reuse the previous editor timestamp')
    assert.equal(await dialog.getByRole('checkbox', { name: 'model-a', exact: true }).isChecked(), true)
    assert.equal(await dialog.getByRole('group', { name: '可选模型', exact: true }).getByRole('checkbox', { name: 'model-a', exact: true }).isChecked(), true)
    const input = dialog.getByRole('textbox', { name: '搜索或添加模型', exact: true })
    await input.fill('model-*')
    await input.press('Enter')
    await dialog.getByRole('alert').filter({ hasText: '不支持通配符' }).waitFor()
    await input.fill('model-manual')
    await input.press('Enter')
    await dialog.getByRole('checkbox', { name: 'model-manual', exact: true }).waitFor()
    await layouts('catalog-error')
    await dialog.getByRole('button', { name: '保存账号设置', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    assert.deepEqual(updates[1].modelAccess.models, ['model-a', 'model-manual'])
    catalogFails = false
    observedAt = null
    observedAtDisplay = '—'
    await open()
    await dialog.getByRole('checkbox', { name: 'model-b', exact: true }).waitFor()
    assert.equal(await dialog.locator('label').filter({ hasText: '模型目录' }).getByText('—', { exact: true }).count(), 0, 'unknown observation time must stay hidden')
    await close()
    await page.waitForLoadState('networkidle')
    for (const id of ['acct_sample_0', 'acct_sample_1']) {
      const checkbox = row(id).getByRole('checkbox', { name: '选择账号', exact: true })
      await checkbox.focus()
      await checkbox.press('Space')
      assert.equal(await checkbox.isChecked(), true)
    }
    await page.getByRole('button', { name: '批量操作', exact: true }).click()
    await page.getByRole('menuitem', { name: '编辑 (2)', exact: true }).click()
    assert.equal(await dialog.getByRole('radio', { name: '白名单', exact: true }).isDisabled(), true)
    await dialog.getByRole('checkbox', { name: '应用模型限制更改', exact: true }).locator('..').click()
    await dialog.getByRole('radio', { name: '黑名单', exact: true }).click()
    await dialog.getByRole('checkbox', { name: 'model-b', exact: true }).locator('..').click()
    await layouts('batch-denylist')
    await dialog.getByRole('button', { name: '保存更改', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    assert.deepEqual(updates[2], { accountIds: ['acct_sample_0', 'acct_sample_1'], modelAccess: { mode: 'denylist', models: ['model-b'] } })
    await page.getByRole('button', { name: '导入账号', exact: true }).click()
    assert.equal(await dialog.getByRole('radio', { name: '保留', exact: true }).isChecked(), true)
    await dialog.getByRole('radio', { name: '白名单', exact: true }).click()
    assert.equal(await dialog.getByRole('button', { name: '继续导入', exact: true }).isDisabled(), true)
    await dialog.getByRole('textbox', { name: '搜索或添加模型', exact: true }).fill('model-a')
    await dialog.getByRole('textbox', { name: '搜索或添加模型', exact: true }).press('Enter')
    await dialog.getByRole('radio', { name: 'Codex', exact: true }).click()
    assert.equal(await dialog.getByRole('button', { name: '继续导入', exact: true }).isEnabled(), true)
    await layouts('import')
    assert.deepEqual(errors, [])
    process.stdout.write(`${JSON.stringify({ result: 'passed', reducedMotion, updates: updates.length, catalogRequests, output })}\n`)
  }
  catch (error) {
    await page.screenshot({ path: `${output}/failure.png`, fullPage: true })
    throw error
  }
  finally {
    await browser.close()
    await server?.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
