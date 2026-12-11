/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5277'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-team-maintenance'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '1' }, stdio: 'ignore' })
  const longName = '真实工作区名称'.repeat(8)
  const rows = ['mother', ...Array.from({ length: 27 }, (_, i) => `child-${i}`)].map(id => ({
    id,
    revision: 1,
    email: `${id}@example.invalid`,
    displayName: id === 'mother' ? '母号备注' : null,
    hasTotp: true,
    automatic: true,
    status: 'ready',
    message: '',
    planType: 'team',
    workspaceId: 'workspace-team',
    preferredWorkspaceId: null,
    workspaceMode: 'original',
    workspaceChoices: [],
    pushTargets: [],
    credentialStatus: 'verified',
    poolStatus: id === 'child-0' ? 'present' : 'absent',
    poolAccountIds: id === 'child-0' ? ['acct-child-0'] : [],
    poolAccounts: [],
    reloginAccountId: null,
    reloginCount: 0,
    lastReloginAt: null,
    verifiedAt: null,
    expiresAt: '2099-01-01T00:00:00Z',
    updatedAt: new Date().toISOString(),
    team: { mother: id === 'mother', holds: [], batch: null, snapshot: null, history: [] },
    maintenance: { action: null, state: '', message: '', checkedAt: null, sessionState: 'valid', sessionCheckedAt: null, devices: [], workspaces: [{ id: 'workspace-team', name: longName, planType: 'business', available: true }, { id: 'personal', name: '个人空间', planType: 'free', available: true }], totpEnabled: true, passwordEnabled: true, pendingTotp: false, uncertain: false, loginPaused: false },
  }))
  const snapshot = {
    workspaceId: 'workspace-team',
    name: longName,
    planType: 'business',
    checkedAt: new Date().toISOString(),
    members: [{ id: 'owner', email: 'mother@example.invalid', name: 'Owner', role: 'account-owner', seatType: 'default', active: true }, { id: 'child-member', email: 'child-0@example.invalid', name: 'Member', role: 'standard-user', seatType: 'prolite', active: true }],
    invitations: [{ id: 'invite', email: 'pending@example.invalid', status: 'pending', seatType: 'default' }],
    seats: [{ seatType: 'default', paid: 5, held: 0, available: 3, used: 2 }],
    seatsError: null,
  }
  const view = { mother: true, holds: [], batch: null, snapshot, history: [] }
  const commands = []
  const errors = []
  const external = []
  let browser, page
  try {
    for (let i = 0; i < 100; i++) {
      try {
        if ((await fetch(`${base}/relogin`)).ok)
          break
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    browser = await chromium.launch({ headless: true })
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
    page.on('pageerror', error => errors.push(error.message))
    await page.route('**/*', async (route) => {
      const url = new URL(route.request().url())
      if (url.origin !== base) {
        external.push(url.origin)
        await route.abort()
        return
      }
      const path = url.pathname.replace(/^\/dev(?=\/api\/)/, '')
      let data
      if (path === '/api/admin/relogin' && route.request().method() === 'GET') {
        data = { settings: { concurrency: 1, paused: false, maxRetries: 2, retryIntervalSeconds: 30 }, items: rows }
      }
      else if (path === '/api/admin/team-maintenance/detail') {
        data = view
      }
      else if (path === '/api/admin/team-maintenance/start') {
        commands.push(route.request().postDataJSON())
        data = null
      }
      else if (path === '/api/admin/quality-ops/monitoring') {
        data = { 'acct-child-0': { detectionMode: 'state_probe', ruleId: 'rule', revision: 1, enabled: true, running: false, pending: false, nextRunAt: '2099-01-01T00:00:00Z', lastStatus: 'correct', lastRunAt: null, lastAction: null } }
      }
      else {
        await route.fallback()
        return
      }
      await route.fulfill({ json: { code: 200, message: 'ok', data } })
    })
    await page.goto(`${base}/team-maintenance`)
    await page.getByText('智商正常', { exact: true }).waitFor()
    await page.getByRole('checkbox', { name: '选择 child-0@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '下一页', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '邀请并入队', exact: true }).click()
    const confirmation = page.getByRole('dialog', { name: '邀请并接受', exact: true })
    await confirmation.waitFor()
    await confirmation.getByText('child-0@example.invalid', { exact: true }).waitFor()
    await confirmation.getByText('child-26@example.invalid', { exact: true }).waitFor()
    // Changing the live list cannot replace frozen confirmation targets/revisions.
    rows[1].revision = 99
    await confirmation.getByRole('switch', { name: '加入后自动入池', exact: true }).locator('..').click()
    assert.equal(commands.length, 0)
    await confirmation.getByRole('button', { name: '确认执行', exact: true }).click()
    await confirmation.waitFor({ state: 'hidden' })
    assert.deepEqual(commands[0].targets.map(row => [row.entryId, row.revision]), [['child-0', 1], ['child-26', 1]])
    assert.equal(commands[0].workspaceId, 'workspace-team')
    assert.equal(commands[0].newAccount, undefined)
    assert.equal(commands[0].confirm, 'maintain_team')
    await page.getByRole('radio', { name: '母号与工作区', exact: true }).click()
    assert.equal(await page.getByRole('checkbox', { name: '选择成员 mother@example.invalid', exact: true }).isDisabled(), true)
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        for (const label of ['母号与工作区', '子号管理', '任务记录']) {
          await page.getByRole('radio', { name: label, exact: true }).click()
          assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, `${theme}/${width}/${label}`)
        }
        await page.getByRole('radio', { name: '母号与工作区', exact: true }).click()
        await page.screenshot({ path: `${output}/team-${theme}-${width}.png`, fullPage: true })
      }
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('button', { name: '维护', exact: true }).first().click()
    await page.getByRole('dialog', { name: '账号维护', exact: true }).waitFor()
    assert.deepEqual(errors, [])
    assert.deepEqual(external, [])
    console.log('Team maintenance: frozen cross-page targets, native maintenance dialog, quality projection, owner protection and six theme/viewport layouts passed.')
  }
  catch (error) {
    console.log('Browser errors:', errors)
    console.log('Visible page:', await page?.locator('body').textContent())
    await page?.screenshot({ path: `${output}/team-failure.png`, fullPage: true })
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
