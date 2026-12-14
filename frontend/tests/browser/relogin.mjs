/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}),
  })
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-relogin-qa'
  await mkdir(output, { recursive: true })
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce', permissions: ['clipboard-read', 'clipboard-write'] })
  const errors = []
  page.on('pageerror', (error) => {
    errors.push(error.message)
    console.error('Browser error:', error.message)
  })
  const now = new Date().toISOString()
  function row(id, overrides = {}) {
    return {
      id,
      revision: 1,
      email: `${id}@example.invalid`,
      automatic: true,
      hasTotp: true,
      lastAttemptAt: null,
      status: 'pending',
      message: '',
      planType: null,
      workspaceId: null,
      preferredWorkspaceId: null,
      credentialStatus: 'none',
      poolStatus: 'absent',
      poolAccountIds: [],
      poolAccounts: [],
      reloginAccountId: null,
      reloginCount: 0,
      lastReloginAt: null,
      verifiedAt: null,
      expiresAt: null,
      updatedAt: now,
      importedAt: now,
      ...overrides,
    }
  }
  let rows = [
    row('team-account', {
      lastAttemptAt: now,
      lastReloginAt: now,
      reloginCount: 2,
      displayName: '团队主账号',
      status: 'ready',
      planType: 'self_serve_business_prolite',
      workspaceId: '12345678-1234-5678-9012-123456789012',
      credentialStatus: 'verified',
      verifiedAt: now,
      expiresAt: '2099-01-01T00:00:00Z',
      poolStatus: 'present',
      poolAccountIds: ['acct_original'],
      reloginAccountId: 'acct_original',
      poolAccounts: [{
        id: 'acct_original',
        workspaceId: '12345678-1234-5678-9012-123456789012',
        planType: 'self_serve_business_prolite',
        enabled: true,
        status: 'error',
        errorReason: 'credential_expired',
        errorMessage: 'HTTP 401: credential expired',
      }],
    }),
    row('free-account', { planType: 'free' }),
    row('waiting-account'),
  ]
  let settings = { concurrency: 1, paused: false }
  const mutations = []
  let totpReads = 0
  let historyReads = 0
  let releaseTotp
  let notifyTotp
  let holdTotp = false
  await page.route('**/dev/api/**', async (route) => {
    const request = route.request()
    const path = new URL(request.url()).pathname.replace('/dev', '')
    let data = null
    if (path.endsWith('/auth/status')) {
      data = { authenticated: true }
    }
    else if (path === '/api/admin/quality-ops/monitoring') {
      data = {}
    }
    else if (path === '/api/admin/proxies') {
      data = { items: [], page: { page: 1, pageSize: 200, total: 0, totalPages: 1 } }
    }
    else if (path === '/api/admin/relogin') {
      data = { items: [...rows].sort((a, b) => b.importedAt.localeCompare(a.importedAt)), settings }
    }
    else if (path.endsWith('/relogin/export')) {
      totpReads++
      const body = request.postDataJSON()
      if (holdTotp && body.format === 'two_fa') {
        await new Promise((resolve) => {
          releaseTotp = resolve
          notifyTotp?.()
        })
      }
      assert.equal(body.confirm, 'export_sensitive_relogin')
      const entry = rows.find(row => row.id === body.ids[0])
      data = { files: [{ name: 'sample.txt', content: body.format === 'json' ? JSON.stringify({ email: entry.email, token: 'synthetic-json-token' }) : `${entry.email}----sample-password----JBSWY3DPEHPK3PXP\n` }] }
    }
    else if (path.endsWith('/relogin/history')) {
      historyReads++
      const before = request.postDataJSON().before
      const common = { source: 'account_menu', startedAt: now, finishedAt: now, workspaceId: 'workspace-test', accountId: 'acct_original', pushedAt: null }
      data = before
        ? { items: [{ ...common, id: 'older', result: 'failed', message: '登录验证失败', pushResult: 'not_requested', pushMessage: '' }], nextCursor: null }
        : { items: [{ ...common, id: 'latest', result: 'succeeded', message: '登录验证通过', pushResult: 'failed', pushMessage: '推送前校验失败' }], nextCursor: 'latest' }
    }
    else if (path.startsWith('/api/admin/relogin/')) {
      const body = request.postDataJSON()
      mutations.push({ path, body })
      if (path.endsWith('/import')) {
        for (const line of body.text.split('\n').filter(Boolean)) {
          const email = line.split('----')[0].toLowerCase()
          rows.push(row(email.split('@')[0], { email, importedAt: new Date().toISOString() }))
        }
        data = { imported: 2 }
      }
      else if (path.endsWith('/queue')) {
        data = body.ids.map(id => ({ id, success: true, message: '完成' }))
        rows = rows.map(row => body.ids.includes(row.id) ? { ...row, status: 'running', revision: row.revision + 1 } : row)
      }
      else if (path.endsWith('/push')) {
        data = body.ids.map(id => ({ id, success: false, message: '资料已变化，请重新确认' }))
      }
      else if (path.endsWith('/delete')) {
        rows = rows.filter(row => !body.ids.includes(row.id))
      }
      else if (path.endsWith('/automatic')) {
        rows = rows.map(row => body.ids.includes(row.id) ? { ...row, automatic: body.enabled, revision: row.revision + 1 } : row)
      }
      else if (path.endsWith('/workspace')) {
        rows = rows.map(row => row.id === body.id ? { ...row, preferredWorkspaceId: body.workspaceId, status: 'pending' } : row)
      }
      else if (path.endsWith('/settings')) {
        settings = body
      }
    }
    else if (path.endsWith('/system/version')) {
      data = { version: 'test', buildType: 'test' }
    }
    await route.fulfill({ json: { code: 200, message: 'ok', data } })
  })

  try {
    await page.goto(`${process.env.QA_BASE_URL || 'http://127.0.0.1:5179'}/relogin`)
    await page.getByRole('heading', { name: '账号维护', exact: true }).waitFor()
    await page.getByText('team-account@example.invalid', { exact: true }).waitFor()
    assert.equal(await page.locator('tbody tr').count(), 3)
    const team = page.locator('tbody tr[data-row-key="team-account"]')
    const teamCard = page.getByRole('region', { name: '重登账号 团队主账号', exact: true })
    assert.equal(totpReads, 0)
    assert.equal(historyReads, 0)
    const headers = await page.getByRole('columnheader').allTextContents()
    assert.ok(headers.includes('自动恢复'))
    const count = team.locator('[data-column-key="automatic"] [title^="最近成功重登"]')
    assert.equal((await count.textContent()).trim(), '2')
    assert.match(await count.getAttribute('title'), /UTC\+8/)
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 })
      const current = width < 768 ? teamCard : team
      await current.locator('button[title="查看 2FA / JSON"]').filter({ hasText: '团队主账号' }).click()
      const totp = page.getByRole('dialog', { name: '账号资料', exact: true })
      await totp.getByRole('radio', { name: '2FA', exact: true }).click()
      await totp.locator('code').filter({ hasText: 'team-account@example.invalid----sample-password----JBSWY3DPEHPK3PXP' }).waitFor()
      await totp.getByRole('button', { name: '复制完整 2FA 资料', exact: true }).click()
      await page.waitForFunction(async () => (await navigator.clipboard.readText()).startsWith('team-account@'), undefined, { timeout: 4000 })
      assert.equal(await page.evaluate(() => navigator.clipboard.readText()), 'team-account@example.invalid----sample-password----JBSWY3DPEHPK3PXP\n')
      await totp.getByRole('radio', { name: 'JSON', exact: true }).click()
      await totp.locator('code').filter({ hasText: 'synthetic-json-token' }).waitFor()
      assert.ok(!(await totp.textContent()).includes('sample-password'))
      await totp.getByRole('button', { name: '复制 JSON', exact: true }).click()
      await page.waitForFunction(async () => (await navigator.clipboard.readText()).startsWith('{'), undefined, { timeout: 4000 })
      assert.equal(JSON.parse(await page.evaluate(() => navigator.clipboard.readText())).email, 'team-account@example.invalid')
      await totp.getByRole('radio', { name: '2FA', exact: true }).click()
      await totp.locator('code').filter({ hasText: 'sample-password' }).waitFor()
      await page.keyboard.press('Escape')
      await totp.waitFor({ state: 'hidden' })
      assert.equal(await page.getByText('JBSWY3DPEHPK3PXP', { exact: true }).count(), 0)
      await current.locator('button[title="查看操作记录"], button[aria-label="查看操作历史"]').click()
      const history = page.getByRole('dialog', { name: '操作记录', exact: true })
      await history.getByText('登录成功', { exact: true }).waitFor()
      await history.getByText('推送失败', { exact: true }).waitFor()
      await history.getByRole('button', { name: '加载更多', exact: true }).click()
      await history.getByText('登录失败', { exact: true }).waitFor()
      assert.equal(await history.getByRole('button', { name: '加载更多', exact: true }).count(), 0)
      assert.ok(await history.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      await page.screenshot({ path: `${output}/history-${width}.png`, fullPage: true })
      await page.keyboard.press('Escape')
      await history.waitFor({ state: 'hidden' })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    assert.ok(!(await page.evaluate(() => JSON.stringify(localStorage))).includes('sample-password'))
    holdTotp = true
    const heldRead = new Promise(resolve => notifyTotp = resolve)
    await team.getByRole('button', { name: '团队主账号', exact: true }).click()
    const totp = page.getByRole('dialog', { name: '账号资料', exact: true })
    await heldRead
    await totp.getByText('正在读取', { exact: true }).waitFor()
    await page.keyboard.press('Escape')
    await totp.waitFor({ state: 'hidden' })
    releaseTotp()
    holdTotp = false
    await page.getByRole('button', { name: 'free-account@example.invalid', exact: true }).click()
    await totp.locator('code').filter({ hasText: 'free-account@example.invalid----sample-password' }).waitFor()
    await page.keyboard.press('Escape')
    await totp.waitFor({ state: 'hidden' })

    holdTotp = true
    const heldTab = new Promise(resolve => notifyTotp = resolve)
    await team.getByRole('button', { name: '团队主账号', exact: true }).click()
    await heldTab
    await totp.getByRole('radio', { name: 'JSON', exact: true }).click()
    await totp.locator('code').filter({ hasText: 'synthetic-json-token' }).waitFor()
    releaseTotp()
    holdTotp = false
    await page.waitForTimeout(100)
    assert.ok(!(await totp.textContent()).includes('sample-password'), 'late 2FA response cannot overwrite JSON')
    await page.keyboard.press('Escape')
    await totp.waitFor({ state: 'hidden' })

    await team.getByText('凭据失效', { exact: true }).waitFor()
    assert.match(await team.getByText('凭据失效', { exact: true }).locator('..').getAttribute('title'), /401/)
    assert.equal(await team.getByRole('button', { name: '更多账号操作', exact: true }).count(), 1)
    assert.equal(await team.getByRole('button', { name: '推送凭据', exact: true }).count(), 1)
    for (const width of [1920, 1440, 1280]) {
      await page.setViewportSize({ width, height: 1000 })
      const overflow = await page.locator('tbody td[data-column-key="plan"]').evaluateAll(cells => cells.map((cell) => {
        const box = cell.getBoundingClientRect()
        return [...cell.querySelectorAll('div')].some(node => node.getBoundingClientRect().right > box.right + 1)
      }))
      assert.ok(overflow.every(value => !value), `workspace overflow at ${width}`)
      const buttons = await team.locator('[data-column-key="actions"] button').evaluateAll(nodes => nodes.map((node) => {
        const rect = node.getBoundingClientRect()
        return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width, scroll: node.scrollWidth, client: node.clientWidth, labelHeight: node.textContent.trim() ? node.lastElementChild.getBoundingClientRect().height : 0 }
      }))
      assert.ok(buttons.every((button, index) => !index || button.top >= buttons[index - 1].bottom || button.left >= buttons[index - 1].right), `overlapping buttons at ${width}`)
      assert.ok(buttons.every(button => button.scroll <= button.client + 1))
      assert.ok(buttons.every(button => button.labelHeight <= 18), `wrapped action labels at ${width}`)
      await page.screenshot({ path: `${output}/desktop-${width}.png`, fullPage: true })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.screenshot({ path: `${output}/desktop.png`, fullPage: true })
    await page.getByRole('button', { name: '切换暗黑模式', exact: true }).click()
    await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark')
    await page.screenshot({ path: `${output}/desktop-dark.png`, fullPage: true })
    await page.getByRole('button', { name: '切换浅色模式', exact: true }).click()
    await team.getByRole('button', { name: '更多账号操作', exact: true }).click()
    await page.getByRole('button', { name: '自动恢复工作区', exact: true }).click()
    const workspaceDialog = page.getByRole('dialog')
    await workspaceDialog.waitFor()
    assert.equal(await workspaceDialog.getByRole('textbox').count(), 0)
    await workspaceDialog.getByRole('combobox', { name: '登录工作区' }).click()
    await page.getByRole('option').filter({ hasText: '12345678-1234-5678-9012-123456789012' }).waitFor()
    await page.keyboard.press('Escape')
    await page.keyboard.press('Escape')
    await workspaceDialog.waitFor({ state: 'hidden' })
    rows = rows.map(row => row.id === 'team-account' ? { ...row, displayName: '已更名的团队账号' } : row)
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await team.getByRole('button', { name: '已更名的团队账号', exact: true }).waitFor()
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('已更名')
    assert.equal(await page.locator('tbody tr').count(), 1)
    rows = rows.map(row => row.id === 'team-account' ? { ...row, displayName: '团队主账号' } : row)
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('')
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('free-account')
    await page.locator('tbody tr[data-row-key="team-account"]').waitFor({ state: 'hidden' })
    assert.equal(await page.locator('tbody tr').count(), 1)
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('')
    await page.locator('tbody tr[data-row-key="team-account"]').waitFor()
    await Promise.all([
      page.waitForResponse(response => response.url().endsWith('/relogin/automatic')),
      page.getByRole('switch', { name: 'free-account@example.invalid 自动重登', exact: true }).locator('..').click(),
    ])
    await page.waitForFunction(() => document.querySelector('[aria-label="free-account@example.invalid 自动重登"]')?.checked === false)
    assert.equal(rows.find(row => row.id === 'free-account').automatic, false)

    await page.getByRole('button', { name: '导入账号资料', exact: true }).click()
    await page.getByRole('textbox', { name: '账号资料', exact: true }).fill(
      'legacy@example.invalid----p----123e4567-e89b-12d3-a456-426614174000----!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!',
    )
    await page.getByText('格式错误', { exact: true }).waitFor()
    assert.equal(await page.getByRole('button', { name: '保存资料', exact: true }).isDisabled(), true)
    assert.equal(await page.getByRole('dialog').getByText('邮箱验证码', { exact: false }).count(), 0)
    await page.getByRole('textbox', { name: '账号资料', exact: true }).fill(
      'new-one@example.invalid----p%----JBSWY3DPEHPK3PXP\nnew-two@example.invalid----p----JBSWY3DPEHPK3PXP',
    )
    await page.getByRole('button', { name: '保存资料', exact: true }).click()
    await page.getByText('new-one@example.invalid', { exact: true }).waitFor()
    assert.match(await page.locator('tbody tr').first().getAttribute('data-row-key'), /^new-/)
    assert.equal(mutations.filter(item => item.path.endsWith('/queue')).length, 0)
    assert.equal(mutations.filter(item => item.path.endsWith('/push')).length, 0)

    await page.getByRole('checkbox', { name: '全选当前页', exact: true }).locator('..').click()
    await page.getByText('已选 5 项', { exact: true }).waitFor()
    await page.getByRole('button', { name: '取消选择', exact: true }).click()
    await page.locator('tbody tr').first().locator('[data-swipe-select-handle]').first().scrollIntoViewIfNeeded()
    const first = page.locator('tbody tr').nth(0).locator('[data-swipe-select-handle]').first()
    const third = page.locator('tbody tr').nth(2).locator('[data-swipe-select-handle]').first()
    async function dragFirstThree() {
      const a = await first.boundingBox()
      const b = await third.boundingBox()
      await page.mouse.move(a.x + 10, a.y + 10)
      await page.mouse.down()
      await page.mouse.move(b.x + 10, b.y + 10, { steps: 10 })
      await page.mouse.up()
    }
    await dragFirstThree()
    await page.getByText('已选 3 项', { exact: true }).waitFor()
    await dragFirstThree()
    await page.getByText('已选 0 项', { exact: true }).waitFor()

    await team.getByRole('button', { name: '推送凭据', exact: true }).click()
    const pushDialog = page.getByRole('dialog', { name: '推送凭据', exact: true })
    await pushDialog.waitFor()
    assert.equal(mutations.filter(item => item.path.endsWith('/push')).length, 0)
    await pushDialog.getByRole('button', { name: '推送凭据', exact: true }).click()
    await page.getByRole('alert').filter({ hasText: '资料已变化' }).waitFor()
    const push = mutations.find(item => item.path.endsWith('/push'))
    assert.deepEqual(push.body, { ids: ['team-account'], revisions: { 'team-account': 1 } })
    rows = rows.map(row => row.id === 'team-account' ? { ...row, status: 'uncertain' } : row)
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await team.getByText('推送待核实', { exact: true }).waitFor()
    assert.equal(await team.getByRole('button', { name: '推送凭据', exact: true }).count(), 0)
    await team.locator('[data-column-key="credential"]').getByText('待推送', { exact: true }).waitFor()
    rows = rows.map(row => row.id === 'team-account'
      ? { ...row, status: 'ready', poolStatus: 'synced', poolAccounts: row.poolAccounts.map(account => ({ ...account, enabled: false, status: 'normal', errorReason: null, errorMessage: null })) }
      : row)
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await team.getByText('已同步到号池', { exact: true }).waitFor()
    await team.getByText('暂停调度', { exact: true }).waitFor()

    rows = rows.map(row => row.id === 'team-account'
      ? {
          ...row,
          recovery: {
            state: 'cooldown',
            message: '上次恢复未完成，等待重试',
            retryAt: new Date(Date.now() + 300000).toISOString(),
          },
        }
      : row)
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await team.getByText('重试冷却中', { exact: true }).waitFor()
    await team.getByText(/^剩余 \d+分\d+秒$/).waitFor()
    assert.equal(await team.getByText('已同步到号池', { exact: true }).count(), 0)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      const statusCell = width < 768 ? teamCard : team.locator('[data-column-key="status"]')
      await statusCell.scrollIntoViewIfNeeded()
      assert.ok(await statusCell.evaluate(cell => [...cell.children].every(node => node.scrollWidth <= node.clientWidth + 1)))
      await page.screenshot({ path: `${output}/recovery-${width}.png`, fullPage: true })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('button', { name: '最近操作筛选' }).click()
    await page.getByRole('button', { name: '重试冷却中', exact: true }).click()
    assert.equal(await page.locator('tbody tr').count(), 1)
    await page.getByRole('button', { name: '全部处理状态', exact: true }).click()
    await page.keyboard.press('Escape')

    await page.getByRole('button', { name: '维护设置', exact: true }).click()
    await page.getByRole('spinbutton', { name: '重登并发', exact: true }).fill('2')
    await Promise.all([
      page.waitForResponse(response => response.url().endsWith('/relogin/settings')),
      page.getByRole('button', { name: '保存并发设置', exact: true }).click(),
    ])
    assert.equal(settings.concurrency, 2)
    await page.keyboard.press('Escape')
    await page.getByRole('dialog', { name: '维护设置' }).waitFor({ state: 'hidden' })

    await page.getByRole('checkbox', { name: '选择 new-one@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('checkbox', { name: '选择 new-two@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '批量重登', exact: true }).click()
    const queue = page.getByRole('dialog', { name: '立即重登', exact: true })
    await queue.getByRole('radio', { name: /原工作区/ }).click()
    await queue.getByRole('button', { name: '加入队列', exact: true }).click()
    await page.locator('tbody tr[data-row-key="new-one"] [data-column-key="status"]').getByText('重登中', { exact: true }).waitFor()
    assert.deepEqual(mutations.find(item => item.path.endsWith('/queue')).body, { ids: ['new-one', 'new-two'], workspaceMode: 'original' })
    await page.getByRole('button', { name: '更多操作', exact: true }).click()
    await page.getByRole('button', { name: '批量删除资料', exact: true }).click()
    const deleteDialog = page.getByRole('alertdialog', { name: '删除重登资料', exact: true })
    await deleteDialog.getByRole('button', { name: '删除资料', exact: true }).click()
    await page.locator('tbody tr[data-row-key="new-one"]').waitFor({ state: 'hidden' })
    await deleteDialog.waitFor({ state: 'hidden' })
    await page.getByText('重登资料已删除，号池账号保持不变', { exact: true }).waitFor({ state: 'hidden' })

    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByRole('heading', { name: '账号维护', exact: true }).waitFor()
    await page.screenshot({ path: `${output}/mobile.png`, fullPage: true })
    const overflow = await page.evaluate(() => ({
      width: document.documentElement.clientWidth,
      scrollWidth: document.documentElement.scrollWidth,
    }))
    assert.ok(overflow.scrollWidth <= overflow.width + 1, JSON.stringify(overflow))
    await page.setViewportSize({ width: 320, height: 740 })
    await page.screenshot({ path: `${output}/mobile-320.png`, fullPage: true })
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1))
    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByRole('button', { name: '导入账号资料', exact: true }).click()
    await page.getByRole('dialog').waitFor()
    await page.screenshot({ path: `${output}/mobile-import.png`, fullPage: true })
    const dialog = await page.getByRole('dialog').boundingBox()
    assert.ok(dialog.x >= 0 && dialog.x + dialog.width <= 391)
    assert.deepEqual(errors, [])
    console.log(JSON.stringify({ result: 'passed', assertions: 'import, explicit push, versions, multi-select, drag, concurrency, batch queue/delete, desktop/mobile', output }))
  }
  catch (error) {
    await page.screenshot({ path: `${output}/failure.png`, fullPage: true })
    console.error((await page.locator('body').textContent()).slice(0, 5000))
    throw error
  }
  finally {
    await browser.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
