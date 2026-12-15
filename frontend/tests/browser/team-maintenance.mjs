/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, readFile } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium, webkit } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5277'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-team-maintenance'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '0', QA_DISABLE_HMR: '1' }, stdio: 'ignore' })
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
  const twins = ['business-A123456', 'credential-B123456'].map((id, i) => {
    const exitIpv4 = `192.0.2.${i + 1}`
    return { id, name: '同名代理', endpoint: 'http://proxy.example:8100', enabled: true, accountCount: 1, lastTest: { success: true, latencyMs: 30, exitIpv4 }, detectedLocation: { exitIpv4, location: { country: i ? 'JP' : 'US' } } }
  })
  const route = proxy => ({ kind: 'proxy', label: proxy.name, proxyId: proxy.id, address: proxy.endpoint, exitIp: proxy.lastTest.exitIpv4, latencyMs: 30 })
  rows[0].egress = { ...route(twins[0]), source: 'account' }
  rows[0].credentialEgress = { ...route(twins[1]), source: 'credential' }
  rows[1].reloginCount = 3
  rows[1].lastReloginAt = '2026-01-01T00:00:00Z'
  rows[1].egress = { ...rows[0].egress }
  rows[1].credentialEgress = { ...rows[0].credentialEgress, exitIp: rows[1].egress.exitIp }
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
  const view = { mother: true, batch: null, snapshot, history: [], recovery: { tasks: [] } }
  const deskCalls = []
  const mailbox = 'ops@example.invalid'
  const date = '2026-01-01T00:00:00Z'
  const mail = { id: 'mail-1', mailbox, sender: 'team@example.invalid', category: 'team', subject: '工作区变更通知', receivedAt: date, read: false }
  const reviews = []
  const otherReviews = []
  let pendingSync
  let failMailSyncPolls = 0
  let syncJob = null
  let recoverySettings = { joinMethod: 'mother_invite', removeMethod: 'mother_kick', dwellMinutes: 5, operationIntervalSeconds: 10, nextIntervalSeconds: 10, concurrency: 2 }
  const archived = []
  let deleted = false
  let revoked = false
  const commands = []
  const maintenanceCommands = []
  const controls = []
  const registrations = []
  const errors = []
  const external = []
  let blockDetail = false
  let paused = false
  let qualityFailed = false
  let qualityEnabled = true
  let pendingDetail
  let draft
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
    page.on('response', (response) => {
      const url = new URL(response.url())
      if (response.status() >= 400 && !url.pathname.includes('/api/'))
        console.error('Preview failed:', response.status(), url.pathname)
    })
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
        data = { settings: { concurrency: 1, paused, maxRetries: 2, retryIntervalSeconds: 30 }, items: rows }
      }
      else if (path === '/api/admin/team-maintenance/desk') {
        const body = route.request().postDataJSON()
        deskCalls.push(body)
        if (body.action === 'mail_sync' && failMailSyncPolls > 0) {
          failMailSyncPolls--
          await route.fulfill({ status: 503, json: { code: 503, message: '模拟同步状态查询失败' } })
          return
        }
        if (body.action === 'start_mail_sync') {
          syncJob = { id: `sync-${deskCalls.length}`, state: 'running', mailboxes: body.mailboxes, results: {} }
          const current = syncJob
          pendingSync?.then(() => {
            current.results[mailbox] = { state: 'ok', added: 1, skipped: 0, pending: false }
            if (current.state === 'stopping') {
              current.state = 'stopped'
            }
            else {
              current.results['other@example.invalid'] = { state: 'denied', added: 0, skipped: 0, pending: false }
              current.state = 'succeeded'
            }
          })
        }
        if (body.action === 'stop_mail_sync')
          syncJob.state = 'stopping'
        if (['save_recovery_settings', 'start_recovery'].includes(body.action))
          recoverySettings = body.settings
        const responses = {
          recovery_settings: { revision: 1, settings: recoverySettings },
          save_recovery_settings: null,
          recovery_tasks: view.recovery.tasks.filter(t => (!body.workspaceId || body.workspaceId === t.workspaceId) && (!body.active || !['succeeded', 'cancelled', 'manual_done'].includes(t.status))).slice(body.offset, body.offset + 51).map(task => ({ motherId: 'mother', motherEmail: 'mother@example.invalid', revision: rows[0].revision, task })),
          recovery_events: [{ at: date, step: 'inspect', message: '已保存准备状态' }],
          start_mail_sync: { id: syncJob?.id },
          mail_sync: syncJob,
          stop_mail_sync: null,
          save_mailbox: null,
          archive: { items: archived.slice(body.before ? 1 : 0, body.before ? 2 : 1), more: !body.before && archived.length > 1 },
          groups: [],
          report_index: [{ entryId: 'mother', workspaceId: snapshot.workspaceId, checkedAt: snapshot.checkedAt, seats: snapshot.seats }],
          reports: [{ workspaceId: snapshot.workspaceId, checkedAt: date, visits: 1, costUsd: '3.50', seats: snapshot.seats }],
          visits: [{ email: 'former@example.invalid', joinedAt: null, observedAt: date, leftAt: date, teams: 2 }],
          numbers: [{ id: 'phone', number: '+1****0137', entryId: 'mother', state: 'pending', updatedAt: date, revision: 3 }],
          number_history: [{ entryId: 'mother', state: 'pending', at: date }],
          update_number: null,
          recoveries: reviews,
          active_reviews: [...reviews, ...otherReviews],
          mailboxes: [{ mailbox, checkedAt: date, state: 'ok', more: true, count: deleted ? 0 : 1, unread: 0, kind: 'imap', revision: 1, host: 'mail.example.invalid', user: mailbox }, { mailbox: 'other@example.invalid', state: 'unchecked', more: false, count: 0, unread: 0, kind: 'pickup', revision: 1 }],
          fetch_mail: { state: body.mailbox === mailbox ? 'ok' : 'denied', added: 1, skipped: 0, pending: false },
          inbox: deleted ? [] : [mail],
          read_mail: { body: '<img src="https://example.invalid/tracker">只读正文' },
          delete_mail: null,
          review_seat: null,
          control_review: 'paused',
          start_recovery: null,
          control_recoveries: null,
        }
        if (body.action === 'delete_mail')
          deleted = true
        if (body.action === 'read_mail')
          mail.read = true
        if (body.action === 'review_seat')
          reviews.push({ id: 'review', entryId: body.id, workspaceId: body.workspaceId, memberId: body.memberId, email: 'held@example.invalid', seatType: 'prolite', state: 'waiting', events: [], revision: 1, checkedAt: body.checkedAt })
        if (body.action === 'control_review')
          reviews[0].state = 'paused'
        if (body.action === 'start_recovery') {
          for (const memberId of body.memberIds) {
            const held = snapshot.heldMembers.find(m => m.id === memberId)
            view.recovery.tasks.push({ id: `recovery-${memberId}`, workspaceId: body.workspaceId, entryId: 'child-1', email: held.email, memberId, settings: body.settings, step: 'inspect', status: 'queued', message: '等待恢复', events: [], nextAt: date })
          }
        }
        if (body.action === 'control_recoveries') {
          for (const task of view.recovery.tasks.filter(t => body.taskIds.includes(t.id))) {
            if (body.operation === 'pause') {
              task.status = 'paused'
            }
            else if (body.operation === 'resume') {
              task.status = 'queued'
            }
            else if (body.operation === 'cancel') {
              task.status = 'cancelled'
              task.step = 'done'
            }
            else if (body.operation === 'child_leave') {
              task.step = 'manual_remove'
              task.message = '等待手动离队核实'
            }
          }
        }
        assert.ok(body.action in responses, `unexpected desk action ${body.action}`)
        data = responses[body.action]
        if (revoked && ['mailboxes', 'inbox'].includes(body.action))
          data = []
      }
      else if (path === '/api/admin/team-maintenance/detail') {
        if (pendingDetail)
          await pendingDetail
        if (blockDetail) {
          await route.fulfill({ status: 503, json: { code: 503, message: '团队详情暂不可用' } })
          return
        }
        data = view
      }
      else if (path === '/api/admin/relogin/enrollment-plan') {
        draft = route.request().postDataJSON()
        data = null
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
        else if (!control.resume && view.batch) {
          view.batch.status = 'cancelled'
          view.batch.items[0].status = 'cancelled'
        }
        data = null
      }
      else if (path === '/api/admin/team-maintenance/register') {
        const command = route.request().postDataJSON()
        registrations.push(command)
        const row = rows.find(row => row.id === command.id)
        row.team.mother = command.mother
        if (command.proxyId !== undefined) {
          row.team.proxyId = null
          row.credentialEgress = command.proxyId ? { source: 'credential', kind: 'proxy', label: '维护测试代理', proxyId: command.proxyId } : row.egress
        }
        row.revision++
        data = null
      }
      else if (path === '/api/admin/proxies') {
        data = { page: { page: 1, pageSize: 200, total: 4, totalPages: 1 }, items: [...twins, { id: 'maint-proxy', name: '维护测试代理', enabled: true }, { id: 'old-proxy', name: '旧测试代理', enabled: false }] }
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
        data = { 'acct-child-0': { detectionMode: 'state_probe', ruleId: 'rule', revision: 1, enabled: qualityEnabled, running: false, pending: false, nextRunAt: '2099-01-01T00:00:00Z', lastStatus: 'correct', lastRunAt: '2026-01-01T00:00:00Z', lastAction: null } }
      }
      else {
        await route.fallback()
        return
      }
      await route.fulfill({ json: { code: 200, message: 'ok', data } })
    })
    const chooseRole = async (name) => {
      await page.getByRole('combobox', { name: '账号类型', exact: true }).click()
      await page.getByRole('option', { name, exact: true }).click()
    }
    const teamAction = async (name) => {
      await page.getByRole('button', { name: '团队操作', exact: true }).click()
      await page.getByRole('button', { name, exact: true }).click()
    }
    const openTab = label => page.getByRole('radio', { name: label, exact: true }).click()
    const openMaintenance = async () => {
      await page.getByRole('button', { name: '更多账号操作', exact: true }).first().click()
      await page.getByText('登录与授权', { exact: true }).click()
    }
    await page.goto(`${base}/relogin?entry=child-0`)
    await page.waitForURL(url => url.pathname === '/team-maintenance' && url.searchParams.get('entry') === 'child-0', { timeout: 90000 })
    const linked = page.getByRole('dialog', { name: '账号维护', exact: true })
    await linked.waitFor()
    await linked.getByRole('button', { name: '关闭', exact: true }).click()
    await linked.waitFor({ state: 'hidden' })
    assert.equal(await page.getByRole('button', { name: '失效重登', exact: true }).count(), 0)
    assert.equal(await page.getByRole('button', { name: '账号维护', exact: true }).getAttribute('aria-current'), 'page')
    for (const name of ['质量运维', '代理管理']) {
      assert.equal(await page.getByRole('main').getByRole('link', { name, exact: true }).count(), 0)
      assert.equal(await page.getByRole('button', { name, exact: true }).isVisible(), true)
    }
    qualityRequests = 0
    await page.goto(`${base}/team-maintenance`)
    if (process.env.QA_INBOX_POLL_REGRESSION === '1') {
      await openTab('邮件管理')
      const message = page.getByRole('button', { name: /工作区变更通知/ })
      await message.waitFor()
      failMailSyncPolls = 1
      await page.waitForResponse(response => response.url().endsWith('/team-maintenance/desk') && response.request().postDataJSON()?.action === 'mail_sync' && response.status() === 503)
      await page.getByRole('alert').filter({ hasText: '模拟同步状态查询失败' }).waitFor()
      assert.equal(await message.count(), 1, 'mail rows remain available when background sync status polling fails')
      await message.click()
      const mailDialog = page.getByRole('dialog', { name: '邮件详情', exact: true })
      await mailDialog.getByText(/只读正文/).waitFor()
      await page.getByRole('alert').filter({ hasText: '模拟同步状态查询失败' }).waitFor({ state: 'hidden' })
      return
    }
    if (process.env.QA_RECOVERY_ACTIONS_REGRESSION === '1') {
      view.recovery.tasks.push({
        id: 'recovery-menu',
        workspaceId: snapshot.workspaceId,
        email: 'child-1@example.invalid',
        step: 'prepare',
        status: 'queued',
        message: '等待恢复',
        createdAt: date,
        nextAt: date,
      })
      await page.setViewportSize({ width: 320, height: 850 })
      await openTab('席位恢复')
      const section = page.getByText('自动恢复任务', { exact: true }).locator('../..')
      const row = section.locator('article').filter({ hasText: 'child-1@example.invalid' })
      await row.waitFor()
      const ownerWorkspace = row.getByText('mother@example.invalid · workspace-team', { exact: true })
      await ownerWorkspace.waitFor()
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
      await page.getByRole('combobox', { name: '恢复任务范围', exact: true }).click()
      await page.getByRole('option', { name: '当前母号', exact: true }).click()
      await ownerWorkspace.waitFor({ state: 'hidden' })
      await page.getByRole('combobox', { name: '恢复任务范围', exact: true }).click()
      await page.getByRole('option', { name: '全部母号与工作区', exact: true }).click()
      await ownerWorkspace.waitFor()
      await row.getByRole('button', { name: '更多 child-1@example.invalid 的恢复操作', exact: true }).click()
      assert.deepEqual(await page.getByRole('menuitem').allTextContents(), ['暂停', '取消未开始任务', '母号移出', '子号退出', '删除任务'])
      await page.getByRole('menuitem', { name: '取消未开始任务', exact: true }).click()
      const cancelRecovery = page.getByRole('alertdialog', { name: '取消未开始任务（1）', exact: true })
      await cancelRecovery.getByRole('button', { name: '确认', exact: true }).click()
      await cancelRecovery.waitFor({ state: 'hidden' })
      await page.getByText('暂无自动恢复任务', { exact: true }).waitFor()
      assert.equal(deskCalls.filter(c => c.action === 'control_recoveries').at(-1).operation, 'cancel')
      return
    }
    await page.getByText('智商正常', { exact: true }).waitFor()
    assert.equal(qualityRequests, 1)
    const mark = page.locator('[data-team-entry="mother"] [data-mother-mark]')
    await mark.waitFor()
    assert.equal((await mark.textContent()).trim(), '母号')
    const exits = page.locator('tbody tr').filter({ has: mark }).locator('[data-account-exit]')
    assert.equal(await exits.count(), 2)
    for (const [i, proxy] of twins.entries()) {
      assert.ok((await exits.nth(i).textContent()).includes(proxy.lastTest.exitIpv4))
      assert.ok((await exits.nth(i).textContent()).includes(`#${proxy.id.slice(-7)}`))
      await exits.nth(i).locator('img').waitFor({ timeout: 10000 })
    }
    const childRow = page.locator('tbody tr[data-row-key="child-0"]')
    const count = childRow.locator('[data-column-key="automatic"] [title^="最近成功重登"]')
    assert.equal((await count.textContent()).trim(), '3')
    assert.match(await count.getAttribute('title'), /08:00:00.*UTC\+8/)
    const sharedIp = childRow.locator('[data-account-exit]')
    assert.equal(await sharedIp.count(), 2)
    for (const [i, proxy] of twins.entries()) {
      const value = await sharedIp.nth(i).textContent()
      assert.ok(value.includes(rows[1].egress.exitIp))
      assert.ok(value.includes(`#${proxy.id.slice(-7)}`))
    }
    assert.equal(await sharedIp.nth(1).locator('img').count(), 0)
    await page.locator('tbody tr[data-row-key="mother"]').getByRole('button', { name: '安排入池', exact: true }).click()
    const planDialog = page.getByRole('dialog', { name: '安排入池', exact: true })
    await planDialog.getByText('同名代理', { exact: true }).first().waitFor()
    assert.match(await planDialog.getByRole('combobox', { name: '出站隧道', exact: true }).textContent(), /保持当前/)
    await planDialog.getByRole('button', { name: '保存草稿', exact: true }).click()
    await planDialog.waitFor({ state: 'hidden' })
    assert.equal(draft.newAccount.settings.credentialProxyId, twins[1].id)
    assert.equal(draft.newAccount.settings.clearOutboundProxy, undefined)
    const originalExit = rows[1].credentialEgress
    rows[1].credentialEgress = { ...originalExit, kind: 'unavailable', label: '维护代理已停用' }
    qualityEnabled = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await childRow.getByText(/监测暂停/).waitFor()
    await childRow.getByText(/上次检测/).waitFor()
    await childRow.getByText('历史 30 ms').waitFor()
    await page.getByRole('button', { name: '出口 IP筛选', exact: true }).click()
    for (const [name, expected] of [['出口不可用', 1], ['业务出口不可用', 0], ['维护出口不可用', 1]]) {
      await page.getByRole('button', { name, exact: true }).click()
      assert.equal(await page.locator('[data-team-entry]').count(), expected)
    }
    await page.getByRole('button', { name: '全部出口', exact: true }).click()
    await page.keyboard.press('Escape')
    rows[1].credentialEgress = originalExit
    qualityEnabled = true
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await childRow.getByText('智商正常', { exact: true }).waitFor()
    assert.equal(await page.locator('[data-mother-mark]').count(), 1)
    const motherBox = page.getByRole('checkbox', { name: '选择 mother@example.invalid', exact: true })
    await motherBox.locator('..').click()
    assert.equal(await page.getByRole('button', { name: '团队操作', exact: true }).isDisabled(), true)
    await chooseRole('子号')
    assert.equal(await page.locator('[data-team-entry]').count(), 1)
    assert.equal(await page.locator('[data-team-entry="child-0"]').count(), 1)
    await page.getByRole('checkbox', { name: '选择 child-0@example.invalid', exact: true }).locator('..').click()
    rows[0].revision++
    let resolveDetail
    pendingDetail = new Promise((resolve) => {
      resolveDetail = resolve
    })
    const refreshing = page.waitForRequest(request => request.url().includes('/team-maintenance/detail'))
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await refreshing
    await page.getByRole('button', { name: '批量维护', exact: true, disabled: true }).waitFor({ timeout: 4000 })
    assert.equal(await childRow.getByRole('checkbox').isChecked(), true)
    resolveDetail()
    pendingDetail = undefined
    await page.getByRole('button', { name: '批量维护', exact: true, disabled: false }).waitFor()
    assert.equal(await childRow.getByRole('checkbox').isChecked(), true)
    snapshot.membersUnavailable = true
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('当前工作区成员列表暂不可用', { exact: true }).waitFor()
    assert.equal(await page.locator('[data-team-entry]').count(), 0)
    await page.getByText('已选 0 项', { exact: true }).waitFor()
    snapshot.membersUnavailable = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.locator('[data-team-entry="child-0"]').waitFor()
    assert.equal(await page.locator('[data-team-entry]').count(), 1)
    await chooseRole('普通账号')
    assert.equal(await page.locator('[data-team-entry="child-0"]').count(), 0)
    assert.equal(await page.locator('[data-mother-mark]').count(), 0)
    await chooseRole('母号')
    await mark.waitFor()
    assert.equal(await motherBox.isChecked(), false)
    assert.equal(await page.locator('[data-team-entry]').count(), 1)
    await chooseRole('全部账号类型')
    // The batch toolbar must not move the table while the pointer selects a range.
    const handles = page.locator('tbody tr [data-swipe-select-handle]:first-child')
    for (const count of [3, 0]) {
      const first = await handles.first().boundingBox()
      const third = await handles.nth(2).boundingBox()
      await page.mouse.move(first.x + 8, first.y + 8)
      await page.mouse.down()
      await page.mouse.move(third.x + 8, third.y + 8, { steps: 8 })
      await page.getByText(`已选 ${count} 项`, { exact: true }).waitFor()
      assert.equal((await handles.first().boundingBox()).y, first.y)
      await page.mouse.up()
      assert.equal(await page.getByRole('checkbox', { name: /^选择 /, checked: true }).count(), count)
      if (count)
        assert.equal(await page.getByRole('button', { name: '团队操作', exact: true }).isDisabled(), true)
    }
    rows[0].displayName = '母号备注'.repeat(20)
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.locator('[data-team-entry="mother"]').getByText(rows[0].displayName, { exact: true }).waitFor()
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      await page.locator(width < 768 ? '[aria-label="重登账号卡片"]' : '.relogin-table').waitFor()
      assert.equal(await mark.evaluate((el) => {
        const b = el.getBoundingClientRect()
        const n = el.previousElementSibling.getBoundingClientRect()
        const outer = el.parentElement.getBoundingClientRect()
        return b.width > 32 && b.left >= n.right && b.right <= outer.right + 1 && b.right < innerWidth && el.scrollWidth <= el.clientWidth + 1
      }), true, `mother marker visible at ${width}`)
      await page.screenshot({ path: `${output}/unified-${width}.png` })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    rows[0].displayName = '母号备注'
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
    await importing.getByText('格式错误', { exact: true }).waitFor()
    assert.equal(await importing.getByRole('button', { name: '保存资料', exact: true }).isDisabled(), true)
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
    await teamAction('批量退出')
    const departure = page.getByRole('dialog', { name: '子号退出', exact: true })
    await departure.waitFor()
    await departure.getByText('child-0@example.invalid', { exact: true }).waitFor()
    await departure.getByText('child-26@example.invalid', { exact: true }).waitFor()
    assert.doesNotMatch(await departure.textContent(), /停止接收新请求|等待当前请求结束/)
    await departure.getByRole('button', { name: '取消', exact: true }).click()
    await departure.waitFor({ state: 'hidden' })
    assert.equal(commands.length, 0)
    await teamAction('空间合并任务')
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
    await teamAction('邀请并入队')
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
    await teamAction('邀请并入队')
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
    archived.push({ ...view.batch, id: 'archived-2' }, { ...view.batch, id: 'archived-1' })
    const allResults = page.waitForEvent('download')
    await page.getByRole('button', { name: '导出全部记录', exact: true }).click()
    const all = await allResults
    assert.equal(all.suggestedFilename(), 'team-maintenance-all.json')
    assert.deepEqual(JSON.parse(await readFile(await all.path(), 'utf8')).map(b => b.id), [view.batch.id, 'archived-2', 'archived-1'])
    archived[0].workspaceId = 'archive-only'
    archived.length = 1
    const historySearch = page.getByRole('textbox', { name: '搜索历史任务' })
    await historySearch.fill('archive-only')
    await page.getByRole('button', { name: '查询历史', exact: true }).click()
    await page.getByText('archive-only', { exact: true }).waitFor()
    const filteredDownload = page.waitForEvent('download')
    await page.getByRole('button', { name: '导出结果', exact: true }).click()
    assert.deepEqual(JSON.parse(await readFile(await (await filteredDownload).path(), 'utf8')).map(b => b.id), ['archived-2'])
    assert.equal(await page.getByRole('button', { name: '停止后续步骤', exact: true }).count(), 0)
    archived.length = 0
    await historySearch.fill('')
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
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await page.getByRole('combobox', { name: '账号类型', exact: true }).click()
    for (const name of ['子号', '普通账号', '母号', '全部账号类型'])
      assert.equal(await page.getByRole('option', { name, exact: true }).isDisabled(), ['子号', '普通账号'].includes(name))
    await page.keyboard.press('Escape')
    await page.getByRole('radio', { name: '工作区与成员', exact: true }).click()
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
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await teamAction('申请并批准')
    const requestJoin = page.getByRole('dialog', { name: '申请并批准', exact: true })
    for (const [name, keep] of [['出站隧道', '保持当前'], ['凭据维护出口', '保留账号原设置']]) {
      const select = requestJoin.getByRole('combobox', { name, exact: true })
      await select.click()
      await page.getByRole('option').filter({ hasText: '#B123456' }).click()
      const selectedSuffix = select.locator('..').getByText('#B123456', { exact: true })
      await selectedSuffix.waitFor({ state: 'visible' })
      await select.click()
      await page.getByRole('option').filter({ hasText: keep }).click()
      await selectedSuffix.waitFor({ state: 'hidden' })
    }
    await requestJoin.getByRole('button', { name: '确认执行', exact: true }).click()
    await requestJoin.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'request_join')
    assert.ok(commands.at(-1).newAccount?.settings)
    assert.equal(commands.at(-1).newAccount.outboundProxyId, undefined)
    for (const field of ['clearOutboundProxy', 'egressMode', 'credentialProxyId', 'requestProxySource'])
      assert.equal(Object.hasOwn(commands.at(-1).newAccount.settings, field), false, field)
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await teamAction('个人空间合并')
    const merge = page.getByRole('dialog', { name: '个人空间合入团队', exact: true })
    await merge.getByRole('combobox', { name: '个人空间来源', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    await merge.getByRole('button', { name: '确认执行', exact: true }).click()
    await merge.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'merge_personal')
    assert.equal(commands.at(-1).targets[0].sourceWorkspaceId, 'personal')
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await teamAction('空间合并任务')
    const workflow = page.getByRole('dialog', { name: '空间合并任务', exact: true })
    await workflow.getByRole('combobox', { name: '个人空间来源', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '个人空间' }).click()
    await workflow.getByRole('button', { name: '确认执行', exact: true }).click()
    await workflow.waitFor({ state: 'hidden' })
    assert.equal(commands.at(-1).action, 'workspace_merge')
    assert.equal(commands.at(-1).confirm, 'start_workspace_merge')
    assert.equal(commands.at(-1).newAccount, undefined)
    await openTab('空间合并')
    await openTab('移出空间')
    await page.getByRole('checkbox', { name: '空间账号 child-0@example.invalid' }).locator('..').click()
    assert.equal(await page.getByRole('button', { name: '母号移出', exact: true }).isDisabled(), true)
    await openTab('任务记录')
    async function verifyDesk() {
      await openTab('母号管理')
      rows[0].maintenance.workspaces.push({ id: 'workspace-alt', name: '第二工作区', planType: 'business', available: true })
      await page.getByRole('button', { name: '刷新页面', exact: true }).click()
      await page.getByRole('button', { name: '各工作区统计', exact: true }).click()
      await page.getByText('暂无统计', { exact: true }).waitFor()
      await page.getByText(/累计费用 \$3\.50/).waitFor()
      await page.getByText(/全部工作区 2 · 已知可用 3 · 1 个容量未知/).waitFor()
      await page.getByRole('combobox', { name: 'mother@example.invalid 操作工作区' }).click()
      await page.getByRole('option').filter({ hasText: '第二工作区' }).click()
      const selectedMother = page.getByRole('checkbox', { name: '选择母号 mother@example.invalid', exact: true })
      await selectedMother.locator('..').click()
      assert.equal(await selectedMother.isChecked(), true)
      const switchTarget = page.getByRole('combobox', { name: 'mother@example.invalid 操作工作区' })
      await switchTarget.click()
      await page.getByRole('option').filter({ hasText: longName }).click()
      assert.equal(await selectedMother.isChecked(), false, 'switching between available workspaces must clear selection')
      await switchTarget.click()
      await page.getByRole('option').filter({ hasText: '第二工作区' }).click()
      await selectedMother.locator('..').click()
      snapshot.members.push({ id: 'outside', role: 'member', active: true, seatType: 'default', email: 'outside@example.invalid', name: 'Outside' })
      rows[0].maintenance.workspaces.pop()
      await page.getByRole('button', { name: '刷新页面', exact: true }).click()
      await switchTarget.waitFor({ state: 'hidden' })
      assert.equal(await selectedMother.isChecked(), false)
      await openTab('空间合并')
      await page.getByRole('button', { name: '空间合并任务', exact: true }).waitFor()
      await openTab('移出空间')
      const outside = page.getByRole('checkbox', { name: '空间账号 outside@example.invalid' })
      await outside.locator('..').click()
      assert.equal(await page.getByRole('button', { name: '子号退出', exact: true }).isDisabled(), true)
      await page.getByRole('button', { name: '母号移出', exact: true }).click()
      await remove.getByText('outside@example.invalid', { exact: true }).waitFor()
      await remove.getByRole('button', { name: '取消', exact: true }).click()
      await remove.waitFor({ state: 'hidden' })
      await outside.locator('..').click()
      await page.getByRole('checkbox', { name: '空间账号 child-0@example.invalid' }).locator('..').click()
      await page.getByRole('button', { name: '母号移出', exact: true }).click()
      await remove.getByText('child-0@example.invalid', { exact: true }).waitFor()
      await remove.getByRole('button', { name: '取消', exact: true }).click()
      await remove.waitFor({ state: 'hidden' })
      await openTab('工作区与成员')
      await page.getByText(/首次记录/).waitFor()
      await page.getByRole('textbox', { name: '搜索成员', exact: true }).fill('no-match')
      await page.getByText('成员 0', { exact: true }).waitFor()
      await page.getByRole('textbox', { name: '搜索成员', exact: true }).fill('')
      snapshot.heldMembers = [{ id: 'held', role: 'member', email: 'held@example.invalid', active: false, deactivatedAt: date, reclaimableSeatType: 'prolite', seatType: 'prolite', name: 'Held' }]
      snapshot.seats.push({ seatType: 'prolite', held: 1, available: 0, paid: 1, used: 0 })
      otherReviews.push({ id: 'occupied', entryId: 'another', workspaceId: 'elsewhere', memberId: 'elsewhere-member', email: 'HELD@example.invalid', motherEmail: 'another@example.invalid', state: 'waiting', revision: 1 })
      await page.getByRole('button', { name: '刷新页面', exact: true }).click()
      await openTab('席位恢复')
      await page.getByText('其他工作区未结束（1）', { exact: true }).waitFor()
      await page.getByText('已有恢复或核实任务', { exact: true }).waitFor()
      assert.equal(await page.getByRole('checkbox', { name: '全部候选' }).isDisabled(), true)
      otherReviews.length = 0
      await page.getByRole('button', { name: '刷新记录', exact: true }).click()
      await page.getByText('其他工作区未结束（1）', { exact: true }).waitFor({ state: 'hidden' })
      await page.getByText('全部候选', { exact: true }).click()
      await page.getByRole('button', { name: '仅人工核实（1）' }).click()
      await page.getByText('等待新快照', { exact: true }).waitFor()
      await page.getByRole('button', { name: '暂停', exact: true }).click()
      await page.getByRole('button', { name: '继续', exact: true }).waitFor()
      snapshot.heldMembers.push({ id: 'auto-held', role: 'member', email: 'child-1@example.invalid', active: false, deactivatedAt: date, reclaimableSeatType: 'prolite', seatType: 'prolite', name: 'Auto held' })
      snapshot.checkedAt = new Date(Date.now() + 1000).toISOString()
      await page.getByRole('button', { name: '刷新页面', exact: true }).click()
      await page.getByRole('checkbox', { name: /^child-1@example.invalid ·/ }).locator('..').click()
      await page.getByRole('combobox', { name: '拉回方式', exact: true }).click()
      await page.getByRole('option', { name: '子号申请', exact: true }).click()
      await page.getByRole('combobox', { name: '离队方式', exact: true }).click()
      await page.getByRole('option', { name: '子号自行退出', exact: true }).click()
      await page.getByRole('spinbutton', { name: '停留分钟', exact: true }).fill('7')
      await page.getByRole('spinbutton', { name: '操作间隔秒', exact: true }).fill('13')
      await page.getByRole('spinbutton', { name: '下一个间隔秒', exact: true }).fill('17')
      await page.getByRole('spinbutton', { name: '登录准备并发', exact: true }).fill('3')
      await page.getByRole('button', { name: '自动恢复（1）', exact: true }).click()
      const recoveryDialog = page.getByRole('alertdialog', { name: '自动恢复临停席位', exact: true })
      await recoveryDialog.getByRole('button', { name: '确认', exact: true }).click()
      await recoveryDialog.waitFor({ state: 'hidden' })
      assert.deepEqual(deskCalls.find(c => c.action === 'start_recovery').settings, { joinMethod: 'child_request', removeMethod: 'child_leave', dwellMinutes: 7, operationIntervalSeconds: 13, nextIntervalSeconds: 17, concurrency: 3 })
      await page.getByText('自动恢复任务', { exact: true }).waitFor()
      view.recovery.tasks.push({ ...view.recovery.tasks[0], id: 'recovery-cancel', email: 'cancel@example.invalid', step: 'prepare', status: 'queued' })
      await page.getByRole('button', { name: '刷新任务', exact: true }).click()
      const recoveryTaskSection = page.getByText('自动恢复任务', { exact: true }).locator('../..')
      const cancelRow = recoveryTaskSection.locator('article').filter({ hasText: 'cancel@example.invalid' })
      await cancelRow.getByRole('button', { name: '更多 cancel@example.invalid 的恢复操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '取消未开始任务', exact: true }).click()
      const cancelRecovery = page.getByRole('alertdialog', { name: '取消未开始任务（1）', exact: true })
      await cancelRecovery.getByRole('button', { name: '确认', exact: true }).click()
      await cancelRecovery.waitFor({ state: 'hidden' })
      assert.equal(deskCalls.filter(c => c.action === 'control_recoveries').at(-1).operation, 'cancel')
      await page.getByRole('checkbox', { name: '全选任务', exact: true }).locator('..').click()
      await page.getByRole('button', { name: '执行（1）', exact: true }).click()
      const pauseRecovery = page.getByRole('alertdialog', { name: '暂停（1）', exact: true })
      await pauseRecovery.getByRole('button', { name: '确认', exact: true }).click()
      await pauseRecovery.waitFor({ state: 'hidden' })
      assert.deepEqual(deskCalls.filter(c => c.action === 'control_recoveries').at(-1).taskIds, ['recovery-auto-held'])
      await page.getByRole('button', { name: '更多 child-1@example.invalid 的恢复操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '核实并继续', exact: true }).click()
      const resumeRecovery = page.getByRole('alertdialog', { name: '核实并继续（1）', exact: true })
      await resumeRecovery.getByRole('button', { name: '确认', exact: true }).click()
      await resumeRecovery.waitFor({ state: 'hidden' })
      await page.getByRole('button', { name: '更多 child-1@example.invalid 的恢复操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '子号退出', exact: true }).click()
      const leaveRecovery = page.getByRole('alertdialog', { name: '子号退出（1）', exact: true })
      await leaveRecovery.getByText(/不会标记自动恢复成功/).waitFor()
      await leaveRecovery.getByRole('button', { name: '确认', exact: true }).click()
      await leaveRecovery.waitFor({ state: 'hidden' })
      await page.getByText('等待手动离队核实', { exact: true }).waitFor()
      assert.equal(deskCalls.filter(c => c.action === 'control_recoveries').at(-1).operation, 'child_leave')
      await page.getByRole('button', { name: '步骤记录', exact: true }).click()
      const recoveryLog = page.getByRole('dialog', { name: '步骤记录', exact: true })
      await recoveryLog.getByText(/已保存准备状态/).waitFor()
      await page.keyboard.press('Escape')
      const originalWorkspace = view.recovery.tasks[0].workspaceId
      view.recovery.tasks[0].workspaceId = 'workspace-no-longer-available'
      await page.getByRole('button', { name: '刷新任务', exact: true }).click()
      await page.getByText(/mother@example.invalid · workspace-no-longer-available/).waitFor()
      await page.getByRole('button', { name: '更多 child-1@example.invalid 的恢复操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '暂停', exact: true }).click()
      const lostTaskPause = page.getByRole('alertdialog', { name: '暂停（1）', exact: true })
      await lostTaskPause.getByRole('button', { name: '确认', exact: true }).click()
      await lostTaskPause.waitFor({ state: 'hidden' })
      view.recovery.tasks[0].workspaceId = originalWorkspace
      const originalTasks = [...view.recovery.tasks]
      view.recovery.tasks = Array.from({ length: 51 }, (_, i) => ({ ...originalTasks[0], id: `paged-recovery-${i}`, email: `paged-${i}@example.invalid`, status: 'queued' }))
      await page.getByRole('button', { name: '刷新任务', exact: true }).click()
      const recoverySection = page.getByText('自动恢复任务', { exact: true }).locator('../..')
      await recoverySection.getByRole('checkbox', { name: 'paged-0@example.invalid', exact: true }).locator('..').click()
      await recoverySection.getByRole('button', { name: '执行（1）', exact: true }).waitFor()
      await recoverySection.getByRole('button', { name: '下一页', exact: true }).click()
      await recoverySection.getByRole('checkbox', { name: 'paged-50@example.invalid', exact: true }).waitFor()
      assert.equal(await recoverySection.getByRole('button', { name: '执行（0）', exact: true }).isDisabled(), true)
      await recoverySection.getByRole('checkbox', { name: 'paged-50@example.invalid', exact: true }).locator('..').click()
      await recoverySection.getByRole('button', { name: '执行（1）', exact: true }).click()
      const pagePause = page.getByRole('alertdialog', { name: '暂停（1）', exact: true })
      await pagePause.getByRole('button', { name: '确认', exact: true }).click()
      await pagePause.waitFor({ state: 'hidden' })
      assert.deepEqual(deskCalls.filter(c => c.action === 'control_recoveries').at(-1).taskIds, ['paged-recovery-50'])
      view.recovery.tasks = originalTasks
      await openTab('验证管理')
      await openTab('席位恢复')
      await page.getByRole('button', { name: '保存恢复参数', exact: true, disabled: false }).waitFor()
      assert.equal(await page.getByRole('spinbutton', { name: '停留分钟', exact: true }).inputValue(), '7')
      await openTab('验证管理')
      await page.getByRole('button', { name: '编辑绑定与状态' }).click()
      const phoneDialog = page.getByRole('dialog', { name: '编辑 +1****0137' })
      assert.equal(await phoneDialog.getByRole('button', { name: '保存号码' }).isDisabled(), true)
      await phoneDialog.getByRole('combobox', { name: '人工验证状态' }).click()
      await page.getByRole('option', { name: '人工确认通过', exact: true }).click()
      await phoneDialog.getByRole('button', { name: '保存号码' }).click()
      await phoneDialog.waitFor({ state: 'hidden' })
      assert.deepEqual(deskCalls.find(c => c.action === 'update_number'), { action: 'update_number', id: 'phone', revision: 3, operation: { type: 'verified' } })
      await openTab('邮件管理')
      assert.equal(await page.getByRole('button', { name: '登记已有母号', exact: true }).count(), 0)
      await page.getByRole('button', { name: '添加收件邮箱', exact: true }).click()
      const mailboxDialog = page.getByRole('dialog', { name: '添加收件邮箱', exact: true })
      await mailboxDialog.getByRole('textbox', { name: '账号邮箱', exact: true }).fill('new@example.invalid')
      await mailboxDialog.getByRole('combobox', { name: '收件方式', exact: true }).click()
      await page.getByRole('option', { name: '自有取件链接', exact: true }).click()
      await mailboxDialog.getByLabel('取件链接', { exact: true }).fill('https://mail.example.invalid/messages/synthetic')
      await mailboxDialog.getByRole('button', { name: '保存', exact: true }).click()
      await mailboxDialog.waitFor({ state: 'hidden' })
      assert.equal(deskCalls.filter(c => c.action === 'save_mailbox').at(-1).settings.pickup_url, 'https://mail.example.invalid/messages/synthetic')
      let releaseSync
      pendingSync = new Promise((resolve) => {
        releaseSync = resolve
      })
      await page.getByRole('button', { name: '同步全部邮箱', exact: true }).click()
      await Promise.all([
        page.waitForResponse(response => response.url().endsWith('/team-maintenance/desk') && response.request().postDataJSON()?.action === 'stop_mail_sync'),
        page.getByRole('button', { name: '停止后续同步', exact: true }).click(),
      ])
      releaseSync()
      await page.getByRole('button', { name: '同步全部邮箱', exact: true }).waitFor()
      assert.equal(deskCalls.filter(c => c.action === 'start_mail_sync').length, 1)
      assert.equal(deskCalls.filter(c => c.action === 'stop_mail_sync').length, 1)
      pendingSync = new Promise((resolve) => {
        releaseSync = resolve
      })
      await page.getByRole('button', { name: '同步全部邮箱', exact: true }).click()
      await page.getByRole('button', { name: '停止后续同步', exact: true }).waitFor()
      await openTab('验证管理')
      await openTab('邮件管理')
      await page.getByRole('button', { name: '停止后续同步', exact: true }).waitFor()
      releaseSync()
      pendingSync = undefined
      await page.getByText('授权失败', { exact: true }).waitFor()
      assert.equal(deskCalls.filter(c => c.action === 'start_mail_sync').length, 2)
      await page.getByText('新增 1 · 跳过 0', { exact: true }).waitFor()
      await openTab('验证管理')
      const inboxReads = deskCalls.filter(c => c.action === 'inbox').length
      await Promise.all([
        page.waitForResponse(response => response.url().endsWith('/team-maintenance/desk') && response.request().postDataJSON()?.action === 'inbox' && deskCalls.filter(c => c.action === 'inbox').length >= inboxReads + 2),
        openTab('邮件管理'),
      ])
      await page.getByText('新增 1 · 跳过 0', { exact: true }).waitFor()
      assert.ok(deskCalls.filter(c => c.action === 'inbox').length >= inboxReads + 2, 'reopening a completed background sync refreshes the inbox after reading its result')
      failMailSyncPolls = 1
      await page.waitForResponse(response => response.url().endsWith('/team-maintenance/desk') && response.request().postDataJSON()?.action === 'mail_sync' && response.status() === 503)
      await page.getByRole('alert').filter({ hasText: '模拟同步状态查询失败' }).waitFor()
      await page.getByRole('button', { name: /工作区变更通知/ }).waitFor()
      await page.getByRole('button', { name: /工作区变更通知/ }).click()
      const mailDialog = page.getByRole('dialog', { name: '邮件详情' })
      await mailDialog.getByText(/只读正文/).waitFor()
      assert.equal(await mailDialog.locator('img').count(), 0)
      await page.getByRole('alert').filter({ hasText: '模拟同步状态查询失败' }).waitFor({ state: 'hidden' })
      await page.keyboard.press('Escape')
      await mailDialog.waitFor({ state: 'hidden' })
      revoked = true
      await page.getByRole('button', { name: '刷新邮件列表' }).click()
      await page.getByText('暂无已授权的收件邮箱', { exact: true }).waitFor()
      await page.getByRole('button', { name: /工作区变更通知/ }).waitFor({ state: 'hidden' })
      revoked = false
    }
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
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    await teamAction('空间合并任务')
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
    await verifyDesk()
    await page.getByRole('radio', { name: '母号管理', exact: true }).click()
    await page.getByRole('button', { name: '设置维护出口', exact: true }).click()
    const proxyDialog = page.getByRole('dialog', { name: '设置维护出口', exact: true })
    await proxyDialog.getByRole('combobox', { name: '凭据维护出口', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '#A123456' }).waitFor()
    await page.getByRole('option').filter({ hasText: '#B123456' }).waitFor()
    await page.getByRole('option').filter({ hasText: '维护测试代理' }).click()
    await proxyDialog.getByRole('button', { name: '保存维护出口', exact: true }).click()
    await proxyDialog.waitFor({ state: 'hidden' })
    await page.locator('[data-team-mother="mother"] [data-account-exit="维护"]').getByText('维护测试代理', { exact: true }).waitFor()
    assert.equal(await page.locator('[data-account-exit="母号专用"]').count(), 0)
    assert.equal(registrations.at(-1).proxyId, 'maint-proxy')
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await chooseRole('母号')
    await chooseRole('全部账号类型')
    await mark.waitFor()
    await page.getByText(/任务已排队，可在任务记录查看逐账号结果/).waitFor({ state: 'hidden' })
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        for (const label of ['母号管理', '工作区与成员', '账号管理', '任务记录', '空间合并', '席位恢复', '邮件管理', '验证管理']) {
          await page.getByRole('radio', { name: label, exact: true }).click()
          assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, `${theme}/${width}/${label}`)
          if (label !== '母号管理') {
            const names = { 账号管理: 'children', 工作区与成员: 'members', 任务记录: 'history', 空间合并: 'spaces', 席位恢复: 'seats', 邮件管理: 'inbox', 验证管理: 'numbers' }
            await page.screenshot({ path: `${output}/team-${names[label]}-${theme}-${width}.png`, fullPage: true })
          }
        }
        await page.getByRole('radio', { name: '账号管理', exact: true }).click()
        await mark.waitFor()
        await page.screenshot({ path: `${output}/directory-${theme}-${width}.png` })
        await openMaintenance()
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
    await openTab('邮件管理')
    await page.getByText('本页邮件', { exact: true }).click()
    await page.getByRole('button', { name: '删除本地副本（1）' }).click()
    await page.getByRole('alertdialog').getByRole('button', { name: '确认', exact: true }).click()
    await page.getByText('暂无匹配的邮件', { exact: true }).waitFor()
    assert.deepEqual(deskCalls.find(c => c.action === 'delete_mail').ids, ['mail-1'])
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await openMaintenance()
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
    await chooseRole('母号')
    await page.locator('[data-team-entry="child-1"] [data-mother-mark]').waitFor()
    await page.getByRole('radio', { name: '母号管理', exact: true }).click()
    await page.locator('[data-team-mother="child-1"]').getByRole('button', { name: '取消登记', exact: true }).click()
    const unregister = page.getByRole('dialog', { name: '取消母号登记', exact: true })
    await unregister.getByRole('button', { name: '确认取消登记', exact: true }).click()
    await unregister.waitFor({ state: 'hidden' })
    assert.equal(registrations.at(-1).mother, false)
    await page.getByRole('radio', { name: '账号管理', exact: true }).click()
    await chooseRole('全部账号类型')
    await page.locator('[data-team-entry="child-1"]').waitFor()
    assert.equal(await page.locator('[data-team-entry="child-1"] [data-mother-mark]').count(), 0)
    await page.getByRole('button', { name: '下一页', exact: true }).click()
    await page.getByRole('combobox', { name: '母号', exact: true }).click()
    await page.getByRole('option').filter({ hasText: '母号备注' }).click()
    const workspace = page.getByRole('combobox', { name: '目标工作区', exact: true })
    await workspace.getByText(longName, { exact: false }).first().waitFor()
    await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).locator('..').click()
    rows[0].maintenance.workspaces = [{ id: 'workspace-new', name: '新工作区', planType: 'business', available: true }]
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await page.getByText('请重新选择工作区', { exact: true }).first().waitFor()
    assert.equal(await page.getByRole('button', { name: '团队操作', exact: true }).count(), 0)
    assert.equal(await page.getByRole('checkbox', { name: '选择 child-26@example.invalid', exact: true }).isChecked(), false)
    rows[0].team.mother = false
    await page.getByRole('button', { name: '刷新页面', exact: true }).click()
    await workspace.waitFor({ state: 'hidden' })
    await chooseRole('普通账号')
    await page.locator('[data-team-entry="mother"]').waitFor()
    assert.equal(await page.locator('[data-mother-mark]').count(), 0)
    await page.getByText('28 / 28 个账号', { exact: true }).waitFor()
    await motherBox.locator('..').click()
    assert.equal(await page.getByRole('button', { name: '团队操作', exact: true }).count(), 0)
    assert.equal(await page.getByRole('button', { name: '批量维护', exact: true }).isEnabled(), true)
    await page.getByRole('button', { name: '更多操作', exact: true }).click()
    await page.getByRole('button', { name: '批量开启自动重登', exact: true }).waitFor()
    await page.keyboard.press('Escape')
    const requeue = page.getByRole('button', { name: '批量重登', exact: true })
    await requeue.click()
    const queueDialog = page.getByRole('dialog', { name: '立即重登', exact: true })
    await queueDialog.getByRole('button', { name: '加入队列', exact: true }).waitFor()
    paused = true
    const pausedButton = queueDialog.getByRole('button', { name: '队列已暂停', exact: true })
    await pausedButton.waitFor({ timeout: 10000 })
    assert.equal(await pausedButton.isDisabled(), true)
    await queueDialog.getByRole('button', { name: '取消', exact: true }).click()
    await queueDialog.waitFor({ state: 'hidden' })
    assert.equal(await requeue.isDisabled(), true)
    await page.getByRole('button', { name: '维护设置', exact: true }).click()
    const settings = page.getByRole('dialog', { name: '维护设置', exact: true })
    await settings.getByRole('button', { name: '恢复重登队列', exact: true }).waitFor()
    await settings.getByRole('button', { name: '取消', exact: true }).click()
    await settings.waitFor({ state: 'hidden' })
    assert.deepEqual(errors, [])
    assert.deepEqual(external, [])
    console.log('Team maintenance: redirects, filters, badges, drag selection, frozen targets, import/register, membership actions, enrollment form, task controls/export, native reads, paused queue, no mothers and six theme/viewport layouts passed.')
  }
  catch (error) {
    console.log('Browser errors:', errors)
    console.log('Current path:', page && new URL(page.url()).pathname)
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
