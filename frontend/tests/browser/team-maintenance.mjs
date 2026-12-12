/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium, webkit } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5277'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-team-maintenance'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '1', QA_DISABLE_HMR: '1' }, stdio: 'ignore' })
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
    team: { mother: id === 'mother', batch: null, snapshot: null, history: [] },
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
  const view = { mother: true, batch: null, snapshot, history: [] }
  const commands = []
  const maintenanceCommands = []
  const controls = []
  const registrations = []
  const errors = []
  const external = []
  let blockDetail = false
  let qualityFailed = false
  let qualityRequests = 0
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
    browser = await (process.env.QA_BROWSER === 'webkit' ? webkit : chromium).launch({ headless: true })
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
        if (blockDetail) {
          await route.fulfill({ status: 503, json: { code: 503, message: '团队详情暂不可用' } })
          return
        }
        data = view
      }
      else if (path === '/api/admin/team-maintenance/start') {
        const command = route.request().postDataJSON()
        commands.push(command)
        const merge = command.action === 'workspace_merge'
        view.batch = { id: `batch-${commands.length}`, action: command.action, workspaceId: command.workspaceId, seatType: command.seatType, status: merge ? 'waiting' : 'succeeded', enroll: !!command.newAccount, createdAt: new Date().toISOString(), items: command.targets.map(target => ({ email: target.email ?? `${target.entryId}@example.invalid`, entryId: target.entryId, sourceWorkspaceId: target.sourceWorkspaceId, step: merge ? 'verify' : 'done', status: merge ? 'waiting' : 'succeeded', message: merge ? '等待本人迁移' : '已完成', updatedAt: new Date().toISOString() })) }
        data = null
      }
      else if (path === '/api/admin/team-maintenance/control') {
        const control = route.request().postDataJSON()
        controls.push(control)
        if (view.batch?.action === 'workspace_merge') {
          if (control.removeAfterMerge) {
            view.batch.status = 'succeeded'
            view.batch.items[0].status = 'succeeded'
            view.batch.items[0].step = 'done'
          }
          else if (control.resume) {
            view.batch.items[0].step = 'await_removal'
          }
        }
        data = null
      }
      else if (path === '/api/admin/team-maintenance/register') {
        const command = route.request().postDataJSON()
        registrations.push(command)
        const row = rows.find(row => row.id === command.id)
        row.team.mother = command.mother
        row.team.proxyId = command.proxyId || null
        row.revision++
        data = null
      }
      else if (path === '/api/admin/proxies') {
        data = { page: { page: 1, pageSize: 200, total: 2, totalPages: 1 }, items: [{ id: 'maint-proxy', name: '维护测试代理', enabled: true }, { id: 'old-proxy', name: '旧测试代理', enabled: false }] }
      }
      else if (path === '/api/admin/relogin/maintain' || path === '/api/admin/relogin/maintain/batch') {
        const command = route.request().postDataJSON()
        maintenanceCommands.push(command)
        if (command.revisions)
          data = Object.keys(command.revisions).map(id => ({ id, success: true, message: '已加入维护队列' }))
        else data = rows.find(row => row.id === command.id).maintenance
      }
      else if (path === '/api/admin/quality-ops/monitoring') {
        qualityRequests++
        if (qualityFailed) {
          await route.fulfill({ status: 503, json: { code: 503, message: '质量状态暂不可用' } })
          return
        }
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
    assert.equal(qualityRequests, 1)
    qualityFailed = true
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('质量状态刷新失败。', { exact: true }).waitFor()
    qualityFailed = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('质量状态刷新失败。', { exact: true }).waitFor({ state: 'hidden' })
    assert.equal(await page.locator('[data-team-entry="child-0"]').getByText('child-0@example.invalid', { exact: true }).count(), 1)
    await page.getByRole('button', { name: '导入账号资料', exact: true }).click()
    const importing = page.getByRole('dialog', { name: '导入账号资料', exact: true })
    assert.equal(await importing.getByRole('button', { name: '保存资料', exact: true }).isDisabled(), true)
    assert.equal(await importing.getByRole('checkbox').count(), 2)
    assert.equal(await importing.getByRole('checkbox', { name: '登记为母号', exact: true }).count(), 1)
    assert.equal(await importing.getByRole('checkbox', { name: '确认替换已有资料', exact: true }).count(), 1)
    await importing.getByText('登记为母号', { exact: true }).waitFor()
    await importing.getByText('确认替换已有资料', { exact: true }).waitFor()
    await importing.getByRole('checkbox', { name: '登记为母号', exact: true }).locator('..').click()
    await importing.getByRole('checkbox', { name: '确认替换已有资料', exact: true }).locator('..').click()
    await importing.getByRole('textbox', { name: '账号资料', exact: true }).fill('sample@example.invalid')
    await page.screenshot({ path: `${output}/team-import.png`, fullPage: true })
    await importing.getByRole('button', { name: '关闭', exact: true }).click()
    await importing.waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: '导入账号资料', exact: true }).click()
    assert.equal(await importing.getByRole('checkbox', { name: '登记为母号', exact: true }).isChecked(), false)
    assert.equal(await importing.getByRole('checkbox', { name: '确认替换已有资料', exact: true }).isChecked(), false)
    assert.equal(await importing.getByRole('textbox', { name: '账号资料', exact: true }).inputValue(), '')
    await importing.getByRole('button', { name: '关闭', exact: true }).click()
    await importing.waitFor({ state: 'hidden' })
    await page.getByRole('checkbox', { name: '选择 child-0@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '下一页', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '批量退出', exact: true }).click()
    const departure = page.getByRole('dialog', { name: '子号退出', exact: true })
    await departure.waitFor()
    await departure.getByText('child-0@example.invalid', { exact: true }).waitFor()
    await departure.getByText('child-26@example.invalid', { exact: true }).waitFor()
    assert.doesNotMatch(await departure.textContent(), /停止接收新请求|等待当前请求结束/)
    await departure.getByRole('button', { name: '取消', exact: true }).click()
    await departure.waitFor({ state: 'hidden' })
    assert.equal(commands.length, 0)
    await page.getByRole('button', { name: '空间合并任务', exact: true }).click()
    const multi = page.getByRole('dialog', { name: '空间合并任务', exact: true })
    await multi.getByText('批量自动合并', { exact: true }).waitFor()
    const multiSubmit = multi.getByRole('button', { name: '开始自动合并' })
    for (const id of ['child-0', 'child-26']) {
      assert.equal(await multiSubmit.isDisabled(), true)
      await multi.getByRole('combobox', { name: `个人空间来源 ${id}@example.invalid`, exact: true }).click()
      await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    }
    await multi.getByText('确认自动入队并迁移，合并无法撤回').click()
    assert.equal(await multiSubmit.isDisabled(), false)
    await multi.getByRole('button', { name: '取消', exact: true }).click()
    await multi.waitFor({ state: 'hidden' })
    assert.equal(commands.length, 0)
    await page.getByRole('button', { name: '邀请并入队', exact: true }).click()
    const confirmation = page.getByRole('dialog', { name: '邀请并接受', exact: true })
    await confirmation.waitFor()
    await confirmation.getByText('child-0@example.invalid', { exact: true }).waitFor()
    await confirmation.getByText('child-26@example.invalid', { exact: true }).waitFor()
    // A changed target invalidates the whole confirmation after the next refresh.
    rows[1].revision = 99
    await confirmation.getByText('所选账号或工作区已变化，请关闭后重新选择', { exact: true }).waitFor({ timeout: 10000 })
    assert.equal(await confirmation.getByRole('button', { name: '确认执行', exact: true }).isDisabled(), true)
    await confirmation.getByRole('button', { name: '取消', exact: true }).click()
    await confirmation.waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: '邀请并入队', exact: true }).click()
    await confirmation.getByText('child-26@example.invalid', { exact: true }).waitFor()
    await confirmation.getByRole('switch', { name: '加入后自动入池', exact: true }).locator('..').click()
    assert.equal(commands.length, 0)
    await confirmation.getByRole('button', { name: '确认执行', exact: true }).click()
    await confirmation.waitFor({ state: 'hidden' })
    assert.deepEqual(commands[0].targets.map(row => [row.entryId, row.revision]), [['child-0', 99], ['child-26', 1]])
    assert.equal(commands[0].workspaceId, 'workspace-team')
    assert.equal(commands[0].newAccount, undefined)
    assert.equal(commands[0].confirm, 'maintain_team')
    assert.deepEqual(commands[0].timing, { intervalSeconds: 10, retryCount: 2, retrySeconds: 3 })
    assert.equal(await page.getByRole('button', { name: '核实并继续未完成项', exact: true }).isDisabled(), true)
    assert.equal(await page.getByRole('button', { name: '停止后续步骤', exact: true }).isDisabled(), true)
    const download = page.waitForEvent('download')
    await page.getByRole('button', { name: '导出结果', exact: true }).click()
    assert.equal((await download).suggestedFilename(), 'team-maintenance-history.json')
    view.batch.status = 'failed'
    view.batch.items[0].status = 'failed'
    view.batch.items[0].step = 'apply_quality'
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('邀请并接受 · 失败', { exact: true }).waitFor()
    await Promise.all([
      page.waitForResponse(response => response.url().includes('/api/admin/team-maintenance/control')),
      page.getByRole('button', { name: '核实并继续未完成项', exact: true }).click(),
    ])
    assert.equal(controls.at(-1).resume, true)
    await Promise.all([
      page.waitForResponse(response => response.url().includes('/api/admin/team-maintenance/control')),
      page.getByRole('button', { name: '停止后续步骤', exact: true }).click(),
    ])
    assert.equal(controls.at(-1).resume, false)
    await page.getByRole('radio', { name: '工作区与成员', exact: true }).click()
    assert.equal(await page.getByRole('checkbox', { name: '选择成员 mother@example.invalid', exact: true }).isDisabled(), true)
    await page.getByText('本页成员', { exact: true }).waitFor()
    await page.getByRole('checkbox', { name: '本页成员', exact: true }).locator('..').click()
    assert.equal(await page.getByRole('checkbox', { name: '选择成员 mother@example.invalid', exact: true }).isChecked(), false)
    const originalMembers = snapshot.members
    snapshot.members = []
    snapshot.membersUnavailable = true
    snapshot.invitationsUnavailable = true
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('成员列表暂不可用', { exact: true }).waitFor()
    await page.getByText('邀请与入队申请暂不可用', { exact: true }).waitFor()
    assert.equal(await page.getByRole('button', { name: '移出选中成员（0）', exact: true }).isDisabled(), true)
    assert.equal(await page.getByText('成员 0', { exact: true }).count(), 0)
    snapshot.members = originalMembers
    snapshot.membersUnavailable = false
    snapshot.invitationsUnavailable = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('成员 2', { exact: true }).waitFor()
    await page.getByRole('checkbox', { name: '本页成员', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '移出选中成员（1）', exact: true }).click()
    const remove = page.getByRole('dialog', { name: '移出成员', exact: true })
    await remove.getByRole('button', { name: '确认执行', exact: true }).click()
    await remove.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'kick')
    assert.equal(commands.at(-1).targets.length, 1)
    assert.equal(commands.at(-1).targets[0].memberId, 'child-member')
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '申请并批准', exact: true }).click()
    const requestJoin = page.getByRole('dialog', { name: '申请并批准', exact: true })
    await requestJoin.getByRole('button', { name: '确认执行', exact: true }).click()
    await requestJoin.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'request_join')
    assert.ok(commands.at(-1).newAccount?.settings)
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '个人空间合并', exact: true }).click()
    const merge = page.getByRole('dialog', { name: '个人空间合入团队', exact: true })
    await merge.getByRole('combobox', { name: '个人空间来源', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    await merge.getByRole('button', { name: '确认执行', exact: true }).click()
    await merge.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'merge_personal')
    assert.equal(commands.at(-1).targets[0].sourceWorkspaceId, 'personal')
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '空间合并任务', exact: true }).click()
    const workflow = page.getByRole('dialog', { name: '空间合并任务', exact: true })
    await workflow.getByRole('combobox', { name: '个人空间来源', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    await workflow.getByRole('button', { name: '确认执行', exact: true }).click()
    await workflow.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'workspace_merge')
    assert.equal(commands.at(-1).confirm, 'start_workspace_merge')
    assert.equal(commands.at(-1).newAccount, undefined)
    await page.getByRole('button', { name: '核实入队与迁移', exact: true }).click()
    await page.getByRole('button', { name: '确认移出成员', exact: true }).click()
    const finalRemove = page.getByRole('dialog', { name: '合并后移出成员', exact: true })
    await finalRemove.getByText('child-26@example.invalid', { exact: true }).waitFor()
    await finalRemove.getByText(longName, { exact: false }).waitFor()
    rows[0].revision++
    await finalRemove.getByRole('alert').waitFor({ timeout: 10000 })
    assert.equal(await finalRemove.getByRole('button', { name: '确认移出', exact: true }).isDisabled(), true)
    await finalRemove.getByRole('button', { name: '取消', exact: true }).click()
    await finalRemove.waitFor({ state: 'hidden' })
    blockDetail = true
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText(/保留上次读取结果/).waitFor()
    assert.equal(await page.getByRole('button', { name: '保留成员并结束', exact: true }).isDisabled(), true)
    assert.equal(await page.getByRole('button', { name: '确认移出成员', exact: true }).isDisabled(), true)
    blockDetail = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByRole('button', { name: '确认移出成员', exact: true }).click()
    await finalRemove.waitFor()
    assert.equal(controls.at(-1).removeAfterMerge, undefined)
    await finalRemove.getByRole('button', { name: '确认移出', exact: true }).click()
    await finalRemove.waitFor({ state: 'hidden' })
    assert.equal(controls.at(-1).removeAfterMerge, `batch-${commands.length}`)
    assert.equal(await page.getByRole('combobox', { name: '目标工作区', exact: true }).count(), 0)
    view.batch.status = 'failed'
    view.batch.items[0].status = 'failed'
    view.batch.items[0].step = 'inspect_removal'
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByRole('button', { name: '确认移出成员', exact: true }).click()
    await finalRemove.waitFor()
    assert.equal(await page.getByRole('button', { name: '核实并继续未完成项', exact: true }).count(), 0)
    await finalRemove.getByRole('button', { name: '确认移出', exact: true }).click()
    await finalRemove.waitFor({ state: 'hidden' })
    assert.equal(controls.at(-1).removeAfterMerge, `batch-${commands.length}`)
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '空间合并任务', exact: true }).click()
    await workflow.getByRole('radio', { name: '自动合并', exact: true }).click()
    await workflow.getByRole('combobox', { name: '个人空间来源', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    assert.equal(await workflow.getByRole('button', { name: '开始自动合并' }).isDisabled(), true)
    await workflow.getByText('确认自动入队并迁移，合并无法撤回').click()
    await workflow.getByText('合并成功后自动移出成员').click()
    const submitAuto = workflow.getByRole('button', { name: '合并并移出', exact: true })
    assert.equal(await submitAuto.isDisabled(), true)
    await workflow.getByText('确认自动入队、不可撤回的迁移和移出').click()
    await workflow.getByText('操作间隔与重试', { exact: true }).click()
    const interval = workflow.getByRole('spinbutton').first()
    await interval.fill('121')
    assert.equal(await submitAuto.isDisabled(), true)
    await interval.fill('17')
    for (const width of [320, 390, 1440]) {
      await page.setViewportSize({ width, height: 850 })
      assert.equal(await workflow.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
      await page.screenshot({ path: `${output}/auto-${width}.png` })
    }
    await submitAuto.click()
    await workflow.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'auto_merge_remove')
    assert.equal(commands.at(-1).confirm, 'confirm_auto_merge_and_remove')
    assert.equal(commands.at(-1).timing.intervalSeconds, 17)
    assert.equal(commands.at(-1).newAccount, undefined)
    await page.getByRole('radio', { name: '母号管理', exact: true }).click()
    await page.getByRole('button', { name: '设置代理', exact: true }).click()
    const proxyDialog = page.getByRole('dialog', { name: '设置母号代理', exact: true })
    await proxyDialog.getByRole('combobox', { name: '母号维护代理', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '维护测试代理' }).click()
    await proxyDialog.getByRole('button', { name: '保存代理', exact: true }).click()
    await proxyDialog.waitFor({ state: 'hidden' })
    await page.getByText('维护出口：维护测试代理', { exact: true }).waitFor()
    assert.equal(registrations.at(-1).proxyId, 'maint-proxy')
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        for (const label of ['母号管理', '工作区与成员', '子号管理', '任务记录']) {
          await page.getByRole('radio', { name: label, exact: true }).click()
          assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, `${theme}/${width}/${label}`)
          if (label !== '母号管理')
            await page.screenshot({ path: `${output}/team-${label === '子号管理' ? 'children' : label === '工作区与成员' ? 'members' : 'history'}-${theme}-${width}.png`, fullPage: true })
        }
        await page.getByRole('radio', { name: '子号管理', exact: true }).click()
        await page.getByRole('button', { name: '维护', exact: true }).first().click()
        const maintenance = page.getByRole('dialog', { name: '账号维护', exact: true })
        await maintenance.waitFor()
        for (const label of ['登录与授权', '设备', '工作区', '安全维护']) {
          await maintenance.getByRole('radio', { name: label, exact: true }).click()
          assert.equal(await maintenance.evaluate(element => element.scrollWidth <= element.clientWidth + 1), true, `${theme}/${width}/${label}`)
        }
        await page.screenshot({ path: `${output}/team-maintenance-${theme}-${width}.png`, fullPage: true })
        await maintenance.getByRole('button', { name: '关闭', exact: true }).click()
        await maintenance.waitFor({ state: 'hidden' })
        await page.getByRole('radio', { name: '母号管理', exact: true }).click()
        await page.screenshot({ path: `${output}/team-${theme}-${width}.png`, fullPage: true })
      }
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('button', { name: '维护', exact: true }).first().click()
    const maintenance = page.getByRole('dialog', { name: '账号维护', exact: true })
    await maintenance.waitFor()
    for (const [label, button, action] of [['登录与授权', '检查 Web 会话', 'check_session'], ['设备', '刷新设备', 'devices'], ['工作区', '刷新工作区', 'workspaces'], ['安全维护', '核对安全状态', 'security']]) {
      await maintenance.getByRole('radio', { name: label, exact: true }).click()
      assert.equal(await maintenance.getByRole('button', { name: button, exact: true }).count(), 1)
      await Promise.all([
        page.waitForResponse(response => response.url().includes('/api/admin/relogin/maintain')),
        maintenance.getByRole('button', { name: button, exact: true }).click(),
      ])
      assert.equal(maintenanceCommands.at(-1).action, action)
    }
    await maintenance.getByRole('button', { name: '查看资料', exact: true }).click()
    await maintenance.waitFor({ state: 'hidden' })
    const credentials = page.getByRole('dialog', { name: '账号资料', exact: true })
    await credentials.waitFor()
    await credentials.getByRole('button', { name: '关闭', exact: true }).click()
    await credentials.waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: '登记已有母号', exact: true }).click()
    const register = page.getByRole('dialog', { name: '登记已有母号', exact: true })
    await register.getByRole('combobox', { name: '选择已有账号资料', exact: true }).click()
    await page.getByRole('option').filter({ hasText: 'child-1@example.invalid' }).click()
    await register.getByRole('button', { name: '登记母号', exact: true }).click()
    await register.waitFor({ state: 'hidden' })
    assert.equal(registrations.at(-1).id, 'child-1')
    await page.getByRole('radio', { name: '母号管理', exact: true }).click()
    await page.locator('[data-team-mother="child-1"]').getByRole('button', { name: '取消登记', exact: true }).click()
    const unregister = page.getByRole('dialog', { name: '取消母号登记', exact: true })
    await unregister.getByRole('button', { name: '确认取消登记', exact: true }).click()
    await unregister.waitFor({ state: 'hidden' })
    assert.equal(registrations.at(-1).mother, false)
    await page.getByRole('radio', { name: '子号管理', exact: true }).click()
    await page.getByRole('combobox', { name: '母号', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '母号备注' }).click()
    const workspace = page.getByRole('combobox', { name: '目标工作区', exact: true })
    await workspace.getByText(longName, { exact: false }).first().waitFor()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    rows[0].maintenance.workspaces = [{ id: 'workspace-new', name: '新工作区', planType: 'business', available: true }]
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('请重新选择工作区', { exact: true }).first().waitFor()
    assert.equal(await page.getByRole('button', { name: '邀请并入队', exact: true }).isDisabled(), true)
    assert.equal(await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).isChecked(), false)
    assert.deepEqual(errors, [])
    assert.deepEqual(external, [])
    console.log('Team maintenance: frozen targets, import/register, membership actions, enrollment form, task controls/export, native read actions, selection protection and six theme/viewport layouts passed.')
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
