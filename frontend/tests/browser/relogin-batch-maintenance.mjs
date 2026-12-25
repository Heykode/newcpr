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
  const singleCommands = []
  let historyReads = 0
  let materialReads = 0
  let exportReads = 0
  let failedReadsRemaining = 0
  let delayedDevices
  function progress(row, state, step, disableSkipped = false) {
    const now = Date.now()
    const terminal = !['queued', 'running'].includes(state)
    row.revision++
    row.maintenance = {
      ...row.maintenance,
      action: 'rotate_totp',
      state,
      checkedAt: new Date(now).toISOString(),
      message: state === 'uncertain' ? '激活 2FA：激活结果未确认' : state === 'failed' ? '核对安全状态：会话已失效' : '测试维护状态',
      uncertain: state === 'uncertain',
      securityStatusStale: undefined,
      totpEnabled: state === 'uncertain' ? null : state === 'succeeded' || step === 'security' || step === 'disable_totp',
      pendingTotp: step === 'activate_totp' && state !== 'succeeded',
      totpProgress: {
        queuedAt: new Date(now - 19000).toISOString(),
        startedAt: step ? new Date(now - 12000).toISOString() : null,
        finishedAt: terminal ? new Date(now).toISOString() : null,
        step,
        disableSkipped,
      },
    }
  }
  const oldMessage = '已读取状态，上次维护结果仍需核实'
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
    await page.route('**/api/admin/team-maintenance/desk', async (route) => {
      if (route.request().postDataJSON().action === 'groups')
        await route.fulfill({ json: { code: 200, message: 'ok', data: [] } })
      else
        await route.fallback()
    })
    await page.route('**/api/admin/relogin**', async (route) => {
      const path = new URL(route.request().url()).pathname.replace(/^\/dev(?=\/api\/)/, '')
      let data
      if (path === '/api/admin/relogin' && route.request().method() === 'GET') {
        if (failedReadsRemaining > 0) {
          failedReadsRemaining--
          await route.fulfill({ status: 503, json: { code: 503, message: '模拟刷新中断' } })
          return
        }
        data = { settings: { concurrency: 1, paused: false, maxRetries: 2, retryIntervalSeconds: 30 }, items: rows }
      }
      else if (path === '/api/admin/relogin/history') {
        historyReads++
        const items = [
          { operation: 'security', result: 'failed', message: oldMessage },
          { operation: 'disable_totp', result: 'failed' },
          { operation: 'rotate_totp', result: 'succeeded', finishedAt: '2026-01-11T00:00:00Z' },
        ].map((item, id) => ({ ...item, id: String(id), startedAt: '2026-01-11T00:00:00Z', pushResult: 'not_requested' }))
        data = { items, nextCursor: null }
      }
      else if (path === '/api/admin/relogin/export') {
        exportReads++
        data = { files: [] }
      }
      else if (path === '/api/admin/relogin/material') {
        materialReads++
        data = { revision: rows[0].revision, needsResolution: true, password: '', mfaSecret: '', history: [] }
      }
      else if (path === '/api/admin/relogin/maintain') {
        const body = route.request().postDataJSON()
        singleCommands.push(body.action)
        const row = rows[0]
        if (body.action === 'devices' && delayedDevices) {
          assert.equal(body.id, row.id)
          await delayedDevices.promise
          await route.fulfill({ json: { code: 200, message: 'ok', data: { action: 'devices', state: 'succeeded', message: '已读取设备' } } })
          return
        }
        if (body.action === 'rotate_totp') {
          assert.equal(body.revision, row.revision)
          assert.equal(body.confirm, 'maintain_account')
          progress(row, 'queued', null)
          await route.fulfill({ json: { code: 200, message: 'ok', data: row.maintenance } })
          return
        }
        row.revision++
        row.maintenance = {
          ...row.maintenance,
          totpProgress: null,
          action: body.action,
          state: 'succeeded',
          message: '核对安全状态已完成',
          uncertain: true,
          checkedAt: new Date().toISOString(),
        }
        data = row.maintenance
      }
      else if (path === '/api/admin/relogin/maintain/batch') {
        const body = route.request().postDataJSON()
        commands.push(body)
        data = Object.entries(body.revisions).map(([id, revision]) => {
          const row = rows.find(row => row.id === id)
          if (!row || row.revision !== revision)
            return { id, success: false, message: '资料已变化' }
          progress(row, id === 'first' ? 'running' : 'queued', id === 'first' ? 'prepare_totp' : null, id === 'first')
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
    await batch.locator('summary').first().getByText('正在准备新密钥').waitFor()
    await batch.locator('summary').last().getByText('更换 2FA 排队中').waitFor()
    assert.equal(await batch.getByRole('button', { name: '更换 2FA', exact: true }).isDisabled(), true)
    await page.keyboard.press('Escape')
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
        const tracks = batch.getByRole('region', { name: '2FA 更换进度' })
        await tracks.first().getByText('已跳过').waitFor()
        assert.equal(await tracks.first().locator('[aria-current="step"]').textContent(), '准备新密钥')
        assert.equal(await tracks.last().locator('[aria-current="step"]').count(), 0)
        assert.match(await tracks.last().getByRole('timer').textContent(), /排队/)
        await page.screenshot({ path: `${output}/maintenance-${theme}-${width}.png`, fullPage: true })
        await batch.getByRole('button', { name: '关闭', exact: true }).last().click()
        await batch.waitFor({ state: 'hidden' })
      }
    }
    // Opening a running row must follow the same job, without posting again.
    await page.setViewportSize({ width: 1440, height: 1000 })
    const single = page.getByRole('dialog', { name: '账号维护', exact: true })
    const track = single.getByRole('region', { name: '2FA 更换进度' })
    await page.getByRole('button', { name: '正在准备新密钥', exact: true }).click()
    await track.getByText('已跳过').waitFor()
    assert.equal(await single.getByRole('button', { name: '查看资料', exact: true }).isDisabled(), true)
    progress(rows[0], 'succeeded', 'activate_totp', true)
    rows[0].maintenance.totpUpdatedAt = '2026-01-11T00:00:00Z'
    progress(rows[1], 'failed', 'security')
    await track.getByText('2FA 已更换，资料已更新').waitFor({ timeout: 4500 })
    await track.getByText('用时 00:12').waitFor()
    assert.equal(await track.getByRole('listitem', { name: /已完成/ }).count(), 3)
    await page.keyboard.press('Escape')
    await single.waitFor({ state: 'hidden', timeout: 4000 })
    // Workspace identifiers stay under their individual account; navigate to the existing single dialog.
    await openBatch()
    await batch.locator('summary').last().getByText('核对安全状态失败').waitFor()
    await batch.getByRole('radio', { name: '安全维护', exact: true }).click()
    await batch.locator('summary').last().click()
    await batch.getByText('2FA 未确认', { exact: true }).waitFor({ timeout: 3000 })
    await batch.getByRole('button', { name: '查看单账号维护' }).click()
    await batch.waitFor({ state: 'hidden' })
    await single.getByText('2FA 未确认 · 密码 未核对', { exact: true }).waitFor()
    await single.getByText('分步维护', { exact: true }).click()
    assert.equal(await single.getByRole('button', { name: '停用当前 2FA' }).isDisabled(), true)
    assert.equal(await single.getByRole('button', { name: '核对安全状态' }).isEnabled(), true)
    await page.keyboard.press('Escape')
    await single.waitFor({ state: 'hidden' })
    // A successful device read is not a security check, even with a cached "off" flag.
    rows[1].revision++
    Object.assign(rows[1].maintenance, { action: 'devices', state: 'succeeded', message: '已读取设备', totpProgress: null, securityStatusStale: true, totpEnabled: false })
    await openBatch()
    await batch.getByRole('button', { name: '刷新进度' }).click()
    await batch.locator('summary').last().getByText('已完成', { exact: true }).waitFor()
    await batch.getByRole('radio', { name: '安全维护', exact: true }).click()
    await batch.locator('summary').last().click()
    await batch.getByRole('button', { name: '查看单账号维护' }).click()
    await batch.waitFor({ state: 'hidden' })
    await single.getByText('2FA 未确认 · 密码 未核对', { exact: true }).waitFor()
    const steps = single.locator('details')
    if (!await steps.evaluate(el => el.open))
      await steps.locator('summary').click()
    assert.equal(await single.getByRole('button', { name: '准备新 2FA' }).isDisabled(), true)
    await page.keyboard.press('Escape')
    await single.waitFor({ state: 'hidden' })
    await openBatch()
    await batch.getByRole('radio', { name: '工作区', exact: true }).click()
    await batch.locator('summary').first().click()
    await batch.getByRole('button', { name: '选择此账号工作区', exact: true }).first().click()
    await batch.waitFor({ state: 'hidden' })
    await single.getByText('Workspace first', { exact: true }).waitFor()
    assert.equal(await single.getByText('Workspace second', { exact: true }).count(), 0)
    await single.getByRole('radio', { name: '安全维护', exact: true }).click()
    const rotate = single.getByRole('button', { name: '更换 2FA', exact: true })
    await rotate.waitFor()
    await single.getByText(/上次确认激活/).waitFor()
    await single.getByText('分步维护', { exact: true }).click()
    const disable = single.getByRole('button', { name: '停用当前 2FA', exact: true })
    await disable.click()
    const warning = page.getByRole('alertdialog', { name: '停用当前 2FA', exact: true })
    await warning.getByText(/刚刚更换的新 2FA/).waitFor()
    await warning.getByRole('button', { name: '取消', exact: true }).click()
    await warning.waitFor({ state: 'hidden' })
    assert.deepEqual(singleCommands, [])
    assert.equal(historyReads, 0)
    assert.equal(materialReads, 0)
    // Exercise the actual single confirmation, background polling and a failed read.
    await rotate.click()
    const consent = page.getByRole('alertdialog', { name: '更换 2FA', exact: true })
    await consent.getByRole('button', { name: '确认', exact: true }).click()
    await track.getByText('更换 2FA 排队中').waitFor()
    assert.equal(await rotate.isDisabled(), true)
    progress(rows[0], 'running', 'security')
    await track.getByText('正在核对安全状态').waitFor({ timeout: 4500 })
    progress(rows[0], 'running', 'disable_totp')
    await track.getByText('正在停用当前 2FA').waitFor({ timeout: 4500 })
    assert.equal(await track.getByText('已跳过').count(), 0)
    assert.equal(await single.evaluate(el => el.contains(document.activeElement)), true)
    await page.keyboard.press('Escape')
    await single.waitFor({ state: 'hidden', timeout: 4000 })
    progress(rows[0], 'running', 'prepare_totp')
    await page.setViewportSize({ width: 390, height: 900 })
    await page.getByRole('button', { name: '正在准备新密钥', exact: true }).click({ timeout: 4500 })
    await track.getByText('正在准备新密钥').waitFor()
    const firstTick = await track.getByRole('timer').textContent()
    await page.waitForFunction(first => document.querySelector('[role="timer"]')?.textContent !== first, firstTick, { timeout: 3000 })
    for (const theme of ['dark', 'light']) {
      await page.setViewportSize({ width: 1440, height: 940 })
      if (await page.locator('html').getAttribute('data-theme') !== theme) {
        await page.keyboard.press('Escape')
        await single.waitFor({ state: 'hidden' })
        await page.getByRole('button', { name: '切换浅色模式', exact: true }).click()
        await page.getByRole('button', { name: '正在准备新密钥', exact: true }).click()
      }
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 940 })
        await track.getByText('正在准备新密钥').waitFor()
        assert.equal(await track.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
        assert.equal(await single.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
        await page.screenshot({ path: `${output}/progress-${theme}-${width}.png` })
      }
    }
    // A transient GET failure is retried once by the shared request client.
    failedReadsRemaining = 2
    await single.getByText('进度刷新失败，正在重试').waitFor({ timeout: 4500 })
    await track.getByText('正在准备新密钥').waitFor()
    progress(rows[0], 'running', 'activate_totp')
    await track.getByText('正在激活并更新资料').waitFor({ timeout: 8000 })
    progress(rows[0], 'uncertain', 'activate_totp')
    await track.getByText('激活并更新资料 · 待核实').waitFor({ timeout: 4500 })
    await single.getByText('候选密钥已保留，请勿重复提交').waitFor()
    await page.screenshot({ path: `${output}/pending.png` })
    assert.equal(await rotate.isDisabled(), true)
    assert.equal(await track.locator('[aria-current="step"]').count(), 0)
    assert.equal(await track.getByRole('timer').textContent(), '用时 00:12')
    assert.equal(materialReads, 0)
    assert.deepEqual(singleCommands, ['rotate_totp'])
    progress(rows[0], 'cancelled', null)
    await page.keyboard.press('Escape')
    await single.waitFor({ state: 'hidden' })
    await page.reload()
    await page.getByRole('button', { name: '设备与会话', exact: true }).first().click()
    await single.getByRole('radio', { name: '安全维护', exact: true }).click()
    await track.getByText('更换 2FA 已取消').waitFor()
    assert.equal(await track.getByRole('listitem', { name: /未执行/ }).count(), 4)
    await single.getByText('分步维护', { exact: true }).click()
    // A legacy unconfirmed change must not turn a successful read into a retry.
    rows[0].maintenance = { ...rows[0].maintenance, totpEnabled: true, totpProgress: null, totpUpdatedAt: null }
    await single.getByRole('button', { name: '核对安全状态', exact: true }).click()
    await single.getByText('核对安全状态已完成', { exact: true }).waitFor()
    await single.getByText(/停用当前 2FA：结果待核实/).waitFor()
    await single.getByText(/2FA 已启用/).waitFor()
    await single.getByText(/上次确认激活/).waitFor()
    assert.equal(await rotate.isDisabled(), true)
    assert.equal(await disable.isDisabled(), true)
    assert.equal(historyReads, 1)
    assert.equal(materialReads, 0)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 940 })
      assert.equal(await single.evaluate(element => element.scrollWidth <= element.clientWidth + 1), true)
      await page.screenshot({ path: `${output}/security-${width}.png` })
    }
    await single.getByRole('button', { name: '核实资料', exact: true }).click()
    const material = page.getByRole('dialog', { name: '账号资料', exact: true })
    const resolution = material.getByRole('checkbox')
    await resolution.waitFor()
    assert.equal(await resolution.isChecked(), false)
    assert.equal(materialReads, 1)
    assert.equal(exportReads, 0)
    assert.deepEqual(singleCommands, ['rotate_totp', 'security'])
    assert.equal(commands.length, 1)
    await page.keyboard.press('Escape')
    await material.waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: '查看操作历史', exact: true }).first().click()
    const history = page.getByRole('dialog', { name: '操作记录', exact: true })
    await history.getByText('当次结果未保留', { exact: true }).waitFor()
    assert.equal(await history.getByText('失败', { exact: true }).count(), 1)
    await page.keyboard.press('Escape')
    await history.waitFor({ state: 'hidden' })
    await page.getByTitle('查看 2FA / JSON', { exact: true }).first().click()
    await material.getByText('暂无可展示的资料', { exact: true }).waitFor()
    assert.equal(exportReads, 1)
    assert.equal(materialReads, 1)
    // An unconfirmed legacy read must not present cached values as current.
    Object.assign(rows[0].maintenance, { state: 'uncertain', message: oldMessage })
    await page.reload()
    await page.getByRole('button', { name: '设备与会话', exact: true }).first().click()
    await single.getByRole('radio', { name: '安全维护', exact: true }).click()
    await single.getByText('上次核对结果未保留', { exact: true }).waitFor()
    await single.getByText('2FA 待核实 · 密码 未核对', { exact: true }).waitFor()
    assert.equal(await rotate.isDisabled(), true)
    assert.deepEqual(singleCommands, ['rotate_totp', 'security'])
    assert.equal(commands.length, 1)
    rows[0].maintenance.uncertain = false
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

    // A rejected row must not inherit a previous success, even after refreshing.
    rows[0].status = 'ready'
    progress(rows[0], 'succeeded', 'activate_totp')
    rows[0].maintenance.message = '上次更换成功'
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.reload()
    for (const row of rows)
      await page.getByRole('checkbox', { name: `选择 ${row.email}`, exact: true }).locator('..').click()
    await openBatch()
    await batch.getByRole('radio', { name: '安全维护', exact: true }).click()
    await batch.getByRole('button', { name: '更换 2FA', exact: true }).click()
    await confirm.waitFor()
    rows[0].revision++
    await confirm.getByRole('button', { name: '确认', exact: true }).click()
    await batch.getByText('已受理 1 个，未受理 1 个', { exact: true }).waitFor()
    await batch.locator('summary').last().getByText('更换 2FA 排队中').waitFor()
    const rejected = batch.locator('details').first()
    await rejected.locator('summary').getByText('未受理', { exact: true }).waitFor()
    assert.doesNotMatch(await rejected.textContent(), /2FA 已更换|上次更换成功/)
    await rejected.locator('summary').click()
    await rejected.getByText('资料已变化', { exact: true }).waitFor()
    assert.equal(await rejected.getByRole('region', { name: '2FA 更换进度' }).count(), 0)
    assert.doesNotMatch(await rejected.textContent(), /2FA 已更换|上次更换成功/)
    await page.keyboard.press('Escape')
    await batch.waitFor({ state: 'hidden' })

    // The first account's outstanding request must not stall the second account.
    await page.setViewportSize({ width: 390, height: 940 })
    delayedDevices = Promise.withResolvers()
    try {
      await page.getByRole('button', { name: '设备与会话', exact: true }).first().click()
      const requested = page.waitForRequest(request => request.url().endsWith('/relogin/maintain') && request.method() === 'POST')
      await single.getByRole('button', { name: '刷新设备', exact: true }).click()
      await requested
      await page.keyboard.press('Escape')
      await single.waitFor({ state: 'hidden' })
      await page.getByRole('button', { name: '更换 2FA 排队中', exact: true }).click()
      await track.getByText('更换 2FA 排队中').waitFor()
      progress(rows[1], 'running', 'security')
      await track.getByText('正在核对安全状态').waitFor({ timeout: 4500 })
      progress(rows[1], 'succeeded', 'activate_totp')
      await track.getByText('2FA 已更换，资料已更新').waitFor({ timeout: 4500 })
      assert.equal(await rotate.isEnabled(), true)
    }
    finally {
      delayedDevices.resolve()
    }
    await page.waitForResponse(response => response.url().endsWith('/relogin/maintain'))
    await track.getByText('2FA 已更换，资料已更新').waitFor()
    assert.deepEqual(singleCommands, ['rotate_totp', 'security', 'devices'])
    assert.equal(commands.length, 2)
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
