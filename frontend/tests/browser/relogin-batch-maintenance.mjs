/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5264'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-batch-maintenance'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '1', QA_DISABLE_HMR: '1' }, stdio: 'ignore' })
  const rows = ['first', 'second'].map(id => ({
    id,
    revision: 1,
    email: `${id}@example.invalid`,
    displayName: null,
    hasTotp: true,
    automatic: true,
    status: 'ready',
    message: '',
    planType: 'team',
    workspaceId: `workspace-${id}`,
    preferredWorkspaceId: null,
    workspaceMode: 'original',
    workspaceChoices: [],
    pushTargets: [],
    credentialStatus: 'verified',
    poolStatus: 'absent',
    poolAccountIds: [],
    poolAccounts: [],
    reloginAccountId: null,
    reloginCount: 0,
    lastReloginAt: null,
    verifiedAt: null,
    expiresAt: '2099-01-01T00:00:00Z',
    updatedAt: new Date().toISOString(),
    maintenance: { action: null, state: '', message: '', checkedAt: null, sessionState: 'valid', sessionCheckedAt: null, devices: [{ id: `device-${id}`, name: `Device ${id}`, platform: 'Browser', current: false }], workspaces: [{ id: `workspace-${id}`, name: `Workspace ${id}`, planType: 'team', available: true }], totpEnabled: true, passwordEnabled: true, pendingTotp: false, uncertain: false, loginPaused: false },
  }))
  const commands = []
  const errors = []
  let browser
  let page
  try {
    for (let i = 0; i < 100; i++) {
      try {
        if ((await fetch(`${base}/relogin`)).ok)
          break
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    browser = await chromium.launch({ headless: true, ...(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {}) })
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
    page.on('pageerror', error => errors.push(error.message))
    await page.route('**/api/admin/relogin**', async (route) => {
      const path = new URL(route.request().url()).pathname.replace(/^\/dev(?=\/api\/)/, '')
      let data
      if (path === '/api/admin/relogin' && route.request().method() === 'GET') {
        data = { settings: { concurrency: 1, paused: false, maxRetries: 2, retryIntervalSeconds: 30 }, items: rows }
      }
      else if (path === '/api/admin/relogin/maintain/batch') {
        const body = route.request().postDataJSON()
        commands.push(body)
        data = Object.entries(body.revisions).map(([id, revision]) => {
          const row = rows.find(row => row.id === id)
          if (!row || row.revision !== revision)
            return { id, success: false, message: '资料已变化' }
          row.revision++
          row.maintenance = { ...row.maintenance, action: body.action, state: 'succeeded', message: '测试维护完成', checkedAt: new Date().toISOString() }
          return { id, success: true, message: '已加入维护队列' }
        })
      }
      else {
        await route.fallback()
        return
      }
      await route.fulfill({ json: { code: 200, message: 'ok', data } })
    })
    await page.goto(`${base}/relogin`)
    for (const row of rows) {
      const checkbox = page.getByRole('checkbox', { name: `选择 ${row.email}`, exact: true })
      await checkbox.locator('..').click()
      assert.equal(await checkbox.isChecked(), true)
    }
    assert.equal(await page.getByRole('checkbox', { name: /^选择 /, checked: true }).count(), rows.length)
    const batch = page.getByRole('dialog', { name: /^批量账号维护 ·/ })
    async function openBatch() {
      await page.getByRole('main').getByRole('button', { name: '批量维护', exact: true }).click()
      await batch.waitFor()
    }
    await openBatch()
    await batch.getByRole('radio', { name: '安全维护', exact: true }).click()
    await batch.getByRole('button', { name: '更换 2FA', exact: true }).click()
    const confirm = page.getByRole('alertdialog', { name: '批量更换 2FA', exact: true })
    await confirm.waitFor()
    assert.equal(commands.length, 0)
    await confirm.getByRole('button', { name: '确认', exact: true }).click()
    await confirm.waitFor({ state: 'hidden' })
    await batch.getByText('已受理 2 个，未受理 0 个', { exact: true }).waitFor()
    assert.deepEqual(commands[0], { action: 'rotate_totp', revisions: { first: 1, second: 1 }, confirm: 'maintain_account' })
    await batch.getByRole('button', { name: '关闭', exact: true }).last().click()
    await batch.waitFor({ state: 'hidden' })
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        await openBatch()
        for (const label of ['登录与授权', '设备', '工作区', '安全维护']) {
          await batch.getByRole('radio', { name: label, exact: true }).click()
          for (const summary of await batch.locator('details > summary').all()) {
            if (!await summary.locator('..').evaluate(element => element.open))
              await summary.click()
          }
          assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
          assert.equal(await batch.evaluate(element => element.scrollWidth <= element.clientWidth + 1), true)
          if (label === '工作区') {
            await batch.getByText('Workspace first', { exact: true }).waitFor()
            await batch.getByText('Workspace second', { exact: true }).waitFor()
          }
        }
        await page.screenshot({ path: `${output}/maintenance-${theme}-${width}.png`, fullPage: true })
        await batch.getByRole('button', { name: '关闭', exact: true }).last().click()
        await batch.waitFor({ state: 'hidden' })
      }
    }
    // Workspace identifiers stay under their individual account; navigate to the existing single dialog.
    await openBatch()
    await batch.getByRole('radio', { name: '工作区', exact: true }).click()
    await batch.locator('summary').first().click()
    await batch.getByRole('button', { name: '选择此账号工作区', exact: true }).first().click()
    await batch.waitFor({ state: 'hidden' })
    const single = page.getByRole('dialog', { name: '账号维护', exact: true })
    await single.getByText('Workspace first', { exact: true }).waitFor()
    assert.equal(await single.getByText('Workspace second', { exact: true }).count(), 0)
    await single.getByRole('radio', { name: '安全维护', exact: true }).click()
    await single.getByRole('button', { name: '更换 2FA', exact: true }).waitFor()
    // An awaiting-workspace login must not bypass queued maintenance on either layout.
    rows[0].status = 'awaiting_workspace'
    rows[0].workspaceChoices = [{ id: 'workspace-first', name: 'First workspace', planType: 'team' }]
    rows[0].maintenance.state = 'queued'
    rows[0].maintenance.action = 'devices'
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 1000 })
      await page.reload()
      const resume = page.getByRole('button', { name: width === 1440 ? '待选择工作区' : '选择工作区并继续', exact: true })
      await resume.waitFor()
      assert.equal(await resume.isDisabled(), true)
    }
    rows[0].maintenance.state = 'succeeded'
    await page.reload()
    const resume = page.getByRole('button', { name: '选择工作区并继续', exact: true })
    await resume.waitFor()
    assert.equal(await resume.isDisabled(), false)
    await resume.click()
    await page.getByRole('dialog', { name: '选择登录工作区', exact: true }).waitFor()
    assert.deepEqual(errors, [])
    console.log('Batch maintenance: confirmed scope, account isolation, single dialog navigation and six theme/viewport combinations passed.')
  }
  catch (error) {
    console.log('Browser errors:', errors)
    console.log('Visible page:', await page?.locator('body').textContent())
    await page?.screenshot({ path: `${output}/failure.png`, fullPage: true })
    throw error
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
