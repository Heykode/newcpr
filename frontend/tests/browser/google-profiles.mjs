import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5341'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/newcpr-google-profiles-qa'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], { env: { ...process.env, QA_PORT: port }, stdio: 'ignore' })
  let browser
  try {
    let ready = false
    for (let i = 0; i < 150; i++) {
      assert.equal(server.exitCode, null)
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
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || undefined })
    const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, locale: 'zh-CN', permissions: ['clipboard-read', 'clipboard-write'] })
    const page = await context.newPage()
    const errors = []
    const material = { id: '12345678-1234-4234-8234-123456789abc', email: 'profile@example.invalid', revision: 1, password: 'synthetic-password', mfaSecret: 'JBSWY3DPEHPK3PXP', notes: '' }
    let exists = false
    let conflict = false
    let reads = 0
    const imports = []
    const writes = []
    const oauth = []
    const tasks = []
    const summary = () => ({ id: material.id, email: material.email, revision: material.revision, notes: material.notes, inPool: false, createdAt: '2026-11-01T00:00:00Z', updatedAt: '2026-11-01T00:00:00Z' })
    const respond = (route, data) => route.fulfill({ json: { code: 200, message: 'ok', data } })
    page.on('pageerror', error => errors.push(error.message))
    await page.route('**/dev/api/**', async (route) => {
      const request = route.request()
      const path = new URL(request.url()).pathname.replace(/^\/dev/, '')
      if (path === '/api/admin/google-profiles')
        return respond(route, exists ? [summary()] : [])
      if (path === '/api/admin/google-profiles/import') {
        imports.push(request.postDataJSON())
        exists = true
        return respond(route, { imported: 1, replaced: 0, skipped: 0 })
      }
      if (path === '/api/admin/google-profiles/material') {
        reads++
        return respond(route, material)
      }
      if (path === '/api/admin/google-profiles/totp')
        return respond(route, { code: '123456', serverTime: 60, expiresAt: 90 })
      if (path === '/api/admin/google-profiles/update') {
        writes.push(request.postDataJSON())
        if (conflict)
          return route.fulfill({ status: 409, json: { code: 409, message: '资料已修改，请刷新后重试', data: null } })
        Object.assign(material, request.postDataJSON(), { revision: material.revision + 1 })
        return respond(route, null)
      }
      if (path === '/api/admin/google-profiles/delete') {
        assert.deepEqual(request.postDataJSON(), { id: material.id, revision: material.revision })
        exists = false
        return respond(route, null)
      }
      if (path === '/api/admin/accounts/oauth/start')
        return respond(route, { flowId: 'profile-flow', authorizationUrl: 'https://example.com/authorize', expiresAt: new Date(Date.now() + 60000).toISOString() })
      if (path === '/api/admin/accounts/oauth/complete') {
        oauth.push(request.postDataJSON())
        return respond(route, { accountId: 'acct_synthetic_google', configRevision: 2, credentialRevision: 1 })
      }
      if (path === '/api/admin/accounts/import-tasks' && request.method() === 'POST') {
        tasks.push(request.postDataJSON())
        return respond(route, { taskId: 'task-google', createdAt: new Date().toISOString(), finishedAt: new Date().toISOString(), stopRequested: false, total: 2, counts: { pending: 0, running: 0, succeeded: 2, failed: 0, unknown: 0, skipped: 0, importedAccounts: 2 }, items: [] })
      }
      if (path === '/api/admin/relogin/templates' || path === '/api/admin/quality-ops/templates')
        return respond(route, [])
      return route.continue()
    })
    await page.goto(`${base}/accounts`)
    await page.getByRole('button', { name: 'Google 账号资料', exact: true }).click()
    const library = page.getByRole('dialog', { name: 'Google 账号资料', exact: true })
    await library.getByText('暂无匹配的账号资料', { exact: true }).waitFor()
    assert.equal(reads, 0)
    await library.getByRole('button', { name: '导入资料', exact: true }).click()
    await library.getByRole('textbox', { name: 'Google 账号资料内容', exact: true }).fill(`${material.email}----${material.password}----${material.mfaSecret}`)
    await library.getByRole('button', { name: '保存导入资料', exact: true }).click()
    await library.getByRole('button', { name: '查看资料', exact: true }).waitFor()
    assert.equal(imports.length, 1)
    assert.equal(imports[0].replaceExisting, false)
    assert.equal(reads, 0, 'listing must not fetch plaintext material')
    await library.getByRole('button', { name: '查看资料', exact: true }).click()
    await library.getByText('123456', { exact: true }).waitFor()
    assert.equal(await library.locator('input[type=password]').count(), 2)
    await library.getByRole('button', { name: '复制密码', exact: true }).click()
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), material.password)
    await library.getByRole('button', { name: '复制验证码', exact: true }).click()
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), '123456')
    await library.getByRole('textbox', { name: '备注', exact: true }).fill('Reviewed profile')
    await library.getByRole('button', { name: '保存资料', exact: true }).click()
    await page.waitForFunction(() => !document.querySelector('[role="dialog"] button[disabled]'))
    assert.equal(writes[0].email, undefined)
    conflict = true
    await library.getByRole('textbox', { name: '备注', exact: true }).fill('Unsaved draft')
    await library.getByRole('button', { name: '保存资料', exact: true }).click()
    await library.getByRole('alert').filter({ hasText: '资料已修改' }).waitFor()
    assert.equal(await library.getByRole('textbox', { name: '备注', exact: true }).inputValue(), 'Unsaved draft')
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: width < 500 ? 844 : 1000 })
      await library.getByRole('button', { name: '复制验证码', exact: true }).scrollIntoViewIfNeeded()
      assert.ok(await library.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      await page.screenshot({ path: `${output}/profiles-${width}.png`, fullPage: true })
    }
    await library.getByRole('button', { name: '去 OAuth 授权', exact: true }).click()
    const create = page.getByRole('dialog', { name: /^(账号设置|导入账号)$/ })
    await create.getByRole('textbox', { name: '每账号月成本', exact: true }).fill('8.50')
    await create.locator('input[aria-label="续费起算日"]').fill('2026-11-01')
    await create.getByRole('button', { name: '继续导入', exact: true }).click()
    await create.getByRole('button', { name: '查看登录资料和验证码', exact: true }).click()
    await create.getByText('123456', { exact: true }).waitFor()
    await create.getByRole('button', { name: '生成授权链接', exact: true }).click()
    await create.getByRole('textbox', { name: '完整回调地址', exact: true }).fill('http://localhost:8085/auth/callback?state=synthetic&code=synthetic')
    await create.getByRole('button', { name: '完成导入', exact: true }).click()
    await create.waitFor({ state: 'hidden' })
    assert.equal(oauth[0].provider, 'antigravity')
    assert.deepEqual(oauth[0].settings.purchaseCost, { amountCny: '8.50', cycleStart: '2026-11-01' })
    assert.equal(oauth[0].googleProfile, undefined)
    assert.equal(await page.locator('input[type=password]').count(), 0, 'closed dialog must destroy secret inputs')
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('button', { name: /^(导入账号|Import)$/ }).click()
    await create.getByRole('button', { name: 'Antigravity', exact: true }).click()
    await create.getByRole('button', { name: '继续导入', exact: true }).click()
    await create.getByRole('radio', { name: 'RT', exact: true }).click()
    await create.getByRole('textbox', { name: 'Refresh Token', exact: true }).fill('synthetic-rt-a\nsynthetic-rt-b')
    await create.getByRole('button', { name: '创建导入任务', exact: true }).click()
    await create.waitFor({ state: 'hidden' })
    assert.deepEqual(tasks[0].items.map(item => item.data), ['synthetic-rt-a', 'synthetic-rt-b'].map(refreshToken => ({ provider: 'antigravity', version: 1, accounts: [{ refreshToken }] })))
    // Wait for the task panel to open before dismissing it; the create dialog exits first.
    const taskDialog = page.getByRole('dialog', { name: /^(导入任务|Import tasks)$/ })
    await taskDialog.waitFor()
    await taskDialog.locator('header').getByRole('button', { name: /^(关闭|Close)$/ }).click()
    await taskDialog.waitFor({ state: 'hidden' })
    await page.mouse.move(0, 0)
    await page.getByRole('button', { name: 'Google 账号资料', exact: true }).click()
    await library.getByRole('button', { name: '删除', exact: true }).click()
    const confirmation = page.getByRole('alertdialog', { name: '删除 Google 账号资料', exact: true })
    await confirmation.getByRole('button', { name: /^(确认|Confirm)$/ }).click()
    await library.getByText('暂无匹配的账号资料', { exact: true }).waitFor()
    assert.deepEqual(errors, [])
    process.stdout.write('Passed: profile import, private reads, clipboard, stale edits, mobile layout, OAuth handoff, Google RT and deletion.\n')
  }
  finally {
    await browser?.close()
    server.kill('SIGTERM')
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
