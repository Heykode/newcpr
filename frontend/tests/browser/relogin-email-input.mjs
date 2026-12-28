/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = '5276'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-email-input'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '1', QA_DISABLE_HMR: '1' }, stdio: 'ignore' })
  const row = {
    id: 'email-fixture',
    revision: 7,
    email: 'demo@example.invalid',
    displayName: '邮箱验证测试',
    hasTotp: true,
    automatic: true,
    status: 'running',
    message: '正在重登',
    planType: 'team',
    workspaceId: 'workspace-fixture',
    preferredWorkspaceId: null,
    workspaceMode: 'original',
    workspaceChoices: [],
    pushTargets: [],
    credentialStatus: 'none',
    poolStatus: 'absent',
    poolAccountIds: [],
    poolAccounts: [],
    reloginAccountId: null,
    reloginCount: 0,
    lastReloginAt: null,
    verifiedAt: null,
    expiresAt: null,
    lastAttemptAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
    maintenance: { action: 'force_login', state: 'running', message: '正在登录', checkedAt: new Date().toISOString(), sessionState: 'expired', sessionCheckedAt: null, devices: [], workspaces: [], totpEnabled: true, passwordEnabled: true, pendingTotp: false, uncertain: false, loginPaused: false },
  }
  let sequence = 0
  let failResend = false
  function waiting(notice = 'required') {
    row.emailVerification = { challengeId: `challenge-${++sequence}`, expiresAt: new Date(Date.now() + 180000).toISOString(), state: 'waiting', notice, automatic: false }
  }
  const commands = []
  const errors = []
  let browser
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
    for (const viewport of [{ width: 1440, height: 1000 }, { width: 390, height: 844 }]) {
      const page = await browser.newPage({ viewport, reducedMotion: 'reduce' })
      let completeMaintenance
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
          data = { settings: { concurrency: 1, paused: false, maxRetries: 2, retryIntervalSeconds: 30 }, items: [row] }
        }
        else if (path === '/api/admin/relogin/input') {
          const command = route.request().postDataJSON()
          assert.equal(command.id, row.id)
          assert.equal(command.challengeId, row.emailVerification.challengeId)
          commands.push(command)
          if (command.action === 'email_otp' && command.code === '111111') {
            waiting('incorrect')
          }
          else if (command.action === 'resend_email') {
            if (failResend) {
              row.emailVerification = null
              row.status = 'failed'
              row.message = '邮箱验证码发送结果未确认，请重新登录后重试'
              row.maintenance.state = 'failed'
              row.maintenance.message = row.message
            }
            else {
              waiting('resent')
            }
          }
          else {
            row.emailVerification = null
          }
          if (!row.emailVerification)
            completeMaintenance?.()
          data = null
        }
        else if (path === '/api/admin/relogin/maintain') {
          row.status = 'running'
          row.maintenance.state = 'running'
          waiting()
          await new Promise((resolve) => {
            completeMaintenance = resolve
          })
          completeMaintenance = undefined
          row.status = 'ready'
          row.revision++
          row.maintenance.state = 'succeeded'
          data = row.maintenance
        }
        else if (path === '/api/admin/relogin/history') {
          data = { items: [], nextCursor: null }
        }
        else {
          await route.fallback()
          return
        }
        await route.fulfill({ json: { code: 200, message: 'ok', data } })
      })
      waiting()
      await page.goto(`${base}/relogin`)
      const input = page.getByRole('textbox', { name: `${row.email} 邮箱验证码`, exact: true })
      await input.waitFor()
      assert.equal(await page.getByRole('button', { name: '提交邮箱验证码', exact: true }).isDisabled(), true)
      await input.fill('111111')
      await input.press('Enter')
      await page.getByText('验证码错误，请重输', { exact: true }).waitFor()
      assert.equal(await input.inputValue(), '')
      await page.getByRole('button', { name: '重发邮箱验证码', exact: true }).click()
      await page.getByText('重发请求已接受', { exact: true }).waitFor()
      assert.equal(await input.getAttribute('autocomplete'), 'one-time-code')
      assert.equal(await input.getAttribute('inputmode'), 'numeric')
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1)
      assert.equal(overflow, false)
      await page.screenshot({ path: `${output}/${viewport.width}-waiting.png`, fullPage: true })
      await input.fill('123456')
      await input.press('Enter')
      await input.waitFor({ state: 'hidden' })
      assert.equal(await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }).includes('123456')), false)

      // API acceptance is not an upstream delivery acknowledgement.
      waiting()
      failResend = true
      await page.reload()
      await input.waitFor()
      await page.getByRole('button', { name: '重发邮箱验证码', exact: true }).click()
      await input.waitFor({ state: 'hidden' })
      const failedStatus = page.getByLabel('邮箱验证码发送结果未确认，请重新登录后重试', { exact: true }).first()
      await failedStatus.waitFor()
      assert.match(await failedStatus.textContent() ?? '', /失败/)
      await failedStatus.click()
      const detail = page.getByRole('tooltip').filter({ hasText: '邮箱验证码发送结果未确认，请重新登录后重试' })
      await detail.waitFor()
      const bounds = await detail.boundingBox()
      assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= viewport.width && bounds.y >= 0 && bounds.y + bounds.height <= viewport.height)
      assert.equal(await page.getByRole('dialog').count(), 0)
      assert.equal(await page.getByText('重发请求已接受', { exact: true }).count(), 0)
      await page.screenshot({ path: `${output}/${viewport.width}-resend-failed.png`, fullPage: true })
      await page.keyboard.press('Escape')
      await detail.waitFor({ state: 'hidden' })
      await page.keyboard.press('Tab')
      await page.keyboard.press('Shift+Tab')
      assert.equal(await failedStatus.evaluate(element => element === document.activeElement), true)
      await detail.waitFor()
      await page.keyboard.press('Escape')
      await detail.waitFor({ state: 'hidden' })
      await page.getByRole('button', { name: viewport.width < 768 ? '查看操作历史' : '密码与 2FA 重登', exact: true }).click()
      const history = page.getByRole('dialog', { name: '操作记录', exact: true })
      await history.waitFor()
      await history.getByText('暂无此类操作记录', { exact: true }).waitFor()
      await page.keyboard.press('Escape')
      await history.waitFor({ state: 'hidden' })
      failResend = false
      row.message = '正在重登'
      row.maintenance.message = '正在登录'

      // The initiating request is still pending when polling exposes the challenge.
      row.status = 'ready'
      row.maintenance.state = 'succeeded'
      await page.reload()
      await page.getByRole('button', { name: '更多账号操作', exact: true }).click()
      await page.getByText('登录与授权', { exact: true }).click()
      const modal = page.getByRole('dialog', { name: '账号维护', exact: true })
      await modal.getByRole('button', { name: '密码与 2FA 重登', exact: true }).click()
      const modalInput = modal.getByRole('textbox', { name: `${row.email} 邮箱验证码`, exact: true })
      await modalInput.waitFor()
      await modalInput.fill('654321')
      await page.screenshot({ path: `${output}/${viewport.width}-modal.png`, fullPage: true })
      await modal.getByRole('button', { name: '取消邮箱验证', exact: true }).click()
      await modalInput.waitFor({ state: 'hidden' })
      assert.equal(commands.at(-1).action, 'cancel')
      assert.equal('code' in commands.at(-1), false)

      waiting('mailbox_timeout')
      await page.goto(`${base}/team-maintenance`)
      await page.getByRole('radio', { name: '母号管理', exact: true }).click()
      const pendingRegion = page.getByRole('region', { name: '待完成邮箱验证', exact: true })
      await pendingRegion.getByText('自动收码超时，请手动输入', { exact: true }).waitFor()
      const motherInput = pendingRegion.getByRole('textbox', { name: `${row.email} 邮箱验证码`, exact: true })
      await motherInput.fill('123456')
      await motherInput.press('Enter')
      await motherInput.waitFor({ state: 'hidden' })
      await page.close()
    }
    assert.equal(commands.length, 12)
    assert.equal(commands.filter(command => command.action === 'resend_email').every(command => !('code' in command)), true)
    assert.deepEqual(errors, [])
    console.log('Desktop/mobile, pending maintenance modal and mother tab: input, retry, resend, cancel, continuation, clearing and layout passed')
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
