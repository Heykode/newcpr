import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'
import { accounts } from '../fixtures/relogin-count-data.mjs'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{ name: 'isolated-credits-test', configResolved(config) { config.server.proxy = {} } }],
  })
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-account-credits-qa'
  let browser
  try {
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || undefined })
    await mkdir(output, { recursive: true })
    for (const provider of (process.env.TEST_PROVIDER ? [process.env.TEST_PROVIDER] : ['openai', 'antigravity'])) {
      for (const width of [1440, 390, 320]) {
        const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 1000 }, reducedMotion: 'reduce' })
        const errors = []
        const unexpected = []
        let resetReads = 0
        let deviceReads = 0
        let autoPolicy = { accountId: accounts[0].id, revision: 0, config: { enabled: false, fiveHourUsedMillis: 100000, sevenDayUsedMillis: 100000 }, checkedAt: null, message: null }
        let autoWrites = 0
        let failSave = false
        const row = structuredClone(accounts[0])
        row.provider = provider
        row.authenticationKind = 'oauth'
        if (provider === 'openai')
          row.capabilities = { automaticReset: true, resetCredits: true, quotaCredits: true, devices: true, profile: true, quotaRefresh: true }
        row.autoUseQuotaCredits = false
        const creditLabel = provider === 'antigravity' ? 'Google AI 点数' : 'Codex 点数'
        let creditWrites = 0
        row.quota.credits = { hasCredits: true, unlimited: false, balance: '123.45' }
        page.on('pageerror', error => errors.push(error.message))
        const fulfill = (route, data) => route.fulfill({ json: { code: 200, message: 'ok', data } })
        await page.route('**/*', (route) => {
          const request = route.request()
          const url = new URL(request.url())
          if (url.origin !== base) {
            unexpected.push('external request')
            return route.abort()
          }
          if (!url.pathname.startsWith('/dev/api/'))
            return route.continue()
          const path = url.pathname.replace(/^\/dev/, '')
          if (path === '/api/admin/accounts/batch-update' && request.method() === 'POST') {
            const body = request.postDataJSON()
            assert.deepEqual(body.accountIds, [row.id])
            row.autoUseQuotaCredits = body.autoUseQuotaCredits
            creditWrites++
            return fulfill(route, { updated: 1, accounts: [row] })
          }
          if (path === '/api/admin/accounts/reset-credits/automatic') {
            if (request.method() === 'POST') {
              autoWrites++
              if (failSave)
                return route.fulfill({ status: 503, json: { code: 503, message: 'fixture unavailable' } })
              const body = request.postDataJSON()
              assert.equal(body.accountId, row.id)
              assert.equal(body.revision, autoPolicy.revision)
              autoPolicy = { ...autoPolicy, config: body.config, revision: autoPolicy.revision + 1 }
            }
            return fulfill(route, autoPolicy)
          }
          if (path === '/api/admin/auth/refresh' && request.method() === 'POST')
            return fulfill(route, { authenticated: true })
          if (['/api/admin/relogin/accounts/query', '/api/admin/accounts/reset-credits/cache'].includes(path) && request.method() === 'POST')
            return fulfill(route, [])
          if (request.method() !== 'GET') {
            unexpected.push(`${request.method()} ${path}`)
            return route.abort()
          }
          switch (path) {
            case '/api/admin/auth/status': return fulfill(route, { authenticated: true })
            case '/api/admin/system/update/detail': return fulfill(route, { status: 'idle', events: [] })
            case '/api/admin/system/version': return fulfill(route, { version: 'local-fixture', buildType: 'test' })
            case '/api/admin/accounts': return fulfill(route, {
              items: [row],
              page: { page: 1, pageSize: 20, total: 1, totalPages: 1 },
              summary: { total: 1, normal: 1, disabled: 0, error: 0, rateLimited: 0, quotaExhausted: 0 },
            })
            case '/api/admin/account-groups': return fulfill(route, { items: [], page: { page: 1, pageSize: 200, total: 0, totalPages: 0 } })
            case '/api/admin/account-templates':
            case '/api/admin/accounts/import-tasks': return fulfill(route, { items: [] })
            case '/api/admin/accounts/reset-credits/cache': return fulfill(route, [])
            case '/api/admin/accounts/reset-credits/batches': return fulfill(route, [])
            case '/api/admin/accounts/devices':
              deviceReads++
              assert.equal(url.searchParams.get('accountId'), row.id)
              return fulfill(route, { version: 'a'.repeat(64), checkedAtDisplay: '12:00', devices: [] })
            case '/api/admin/relogin': return fulfill(route, { items: [], settings: { concurrency: 1, paused: false } })
            case '/api/admin/accounts/reset-credits':
              resetReads++
              return fulfill(route, { availableCount: 0, credits: [], pending: null })
            default:
              unexpected.push(path)
              return route.abort()
          }
        })
        try {
          await page.goto(`${base}/accounts`)
          const tableRow = page.locator(width < 768 ? `[data-account-card="${row.id}"]` : `tr[data-row-key="${row.id}"]`)
          const listBalance = tableRow.getByLabel(creditLabel, { exact: true }).getByText('123.45', { exact: true })
          await listBalance.waitFor()
          if (width >= 1000) {
            assert.ok(await listBalance.evaluate((el) => {
              const bounds = el.getBoundingClientRect()
              const hit = document.elementFromPoint(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
              return hit === el || el.contains(hit)
            }), 'sticky actions must not cover the compact balance')
          }
          assert.equal(resetReads, 0, 'showing credits must not require reset-card lookup')
          await tableRow.getByRole('button', { name: '展开统计', exact: true }).click()
          const panel = page.locator('section').filter({ has: page.getByRole('heading', { name: '账号额度', exact: true }) }).last()
          const credits = panel.getByLabel(creditLabel, { exact: true })
          await credits.getByText('123.45', { exact: true }).waitFor()
          await credits.scrollIntoViewIfNeeded()
          if (provider === 'openai') {
            const heading = panel.getByRole('heading', { name: '账号额度', exact: true })
            const title = await heading.boundingBox()
            const action = await panel.getByRole('button', { name: '登录设备', exact: true }).boundingBox()
            assert.ok(Math.abs(title.y + title.height / 2 - action.y - action.height / 2) < 2, 'quota tools align with the title')
            const header = heading.locator('../..')
            assert.ok(await header.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'quota tools stay inside the panel')
            const details = await header.locator(':scope > p').boundingBox()
            assert.ok(details.y >= Math.max(title.y + title.height, action.y + action.height) - 1, 'quota details start below the tools')
          }
          assert.equal(await credits.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
          const bounds = await credits.getByText('123.45', { exact: true }).boundingBox()
          assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width, 'balance must be inside the viewport, not merely in the DOM')
          await page.screenshot({ path: `${output}/credits-${width}.png` })
          const devices = panel.getByRole('button', { name: '登录设备', exact: true })
          assert.equal(deviceReads, 0)
          if (provider === 'antigravity') {
            assert.equal(await devices.count(), 0)
            const toggle = panel.getByRole('switch', { name: '自动使用额度点数', exact: true })
            assert.equal(await toggle.isChecked(), false)
            assert.equal(creditWrites, 0)
            const saved = page.waitForResponse(response => response.url().endsWith('/accounts/batch-update') && response.request().method() === 'POST')
            await toggle.locator('..').click()
            assert.equal((await saved).status(), 200)
            await panel.locator('input[role="switch"]:checked').waitFor({ state: 'attached' })
            assert.equal(row.autoUseQuotaCredits, true)
            assert.equal(creditWrites, 1)
            await page.reload()
            await tableRow.getByRole('button', { name: '展开统计', exact: true }).click()
            assert.equal(await page.getByRole('switch', { name: '自动使用额度点数', exact: true }).isChecked(), true)
            await page.screenshot({ path: `${output}/credits-antigravity-${width}.png` })
            assert.deepEqual(errors, [])
            assert.deepEqual(unexpected, [])
            process.stdout.write(`PASS Antigravity ${width}px: Google credits, toggle persistence, no reset-card calls.\n`)
            continue
          }
          await devices.click()
          const deviceDialog = page.getByRole('dialog', { name: '登录设备', exact: true })
          await deviceDialog.getByText('12:00', { exact: false }).waitFor()
          assert.ok(await deviceDialog.getByText('暂无设备', { exact: true }).isVisible())
          assert.equal(await deviceDialog.getByRole('alert').count(), 0)
          assert.ok(await deviceDialog.getByRole('button', { name: '登出全部设备' }).isEnabled())
          assert.equal(deviceReads, 1)
          await page.keyboard.press('Escape')
          await deviceDialog.waitFor({ state: 'hidden' })
          await panel.getByRole('button', { name: '查看主动重置卡', exact: true }).click()
          await page.getByRole('dialog').getByText('可用 0 次', { exact: true }).waitFor()
          const auto = page.getByRole('dialog').getByRole('region', { name: '自动使用重置卡' })
          const toggle = auto.getByRole('switch', { name: '自动重置', exact: true })
          await toggle.waitFor()
          assert.equal(await toggle.isChecked(), false)
          assert.equal(autoWrites, 0, 'opening controls must not authorize consumption')
          await toggle.locator('..').click()
          assert.equal(await toggle.isChecked(), true)
          await auto.getByRole('spinbutton', { name: '5 小时已用阈值', exact: true }).fill('75.5')
          await auto.getByRole('spinbutton', { name: '7 天已用阈值', exact: true }).fill('0')
          await auto.getByRole('button', { name: '保存自动重置', exact: true }).click()
          await auto.getByText('设置已保存；已发送的重置请求不受关闭操作影响。').waitFor()
          assert.deepEqual(autoPolicy.config, { enabled: true, fiveHourUsedMillis: 75500, sevenDayUsedMillis: 0, maxWeeklyRemainingPercent: null, onLowWeeklyQuota: false, alsoOnExpiry: false, expiryEnabled: false, expiryLeadMinutes: 10 })
          assert.ok(await auto.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
          await auto.scrollIntoViewIfNeeded()
          await page.screenshot({ path: `${output}/auto-reset-${width}.png`, animations: 'disabled' })
          failSave = true
          await toggle.locator('..').click()
          await auto.getByRole('button', { name: '保存自动重置', exact: true }).click()
          await auto.getByRole('alert').waitFor()
          assert.equal(await auto.getByRole('button', { name: '保存自动重置', exact: true }).isDisabled(), true)
          failSave = false
          await auto.getByRole('button', { name: '刷新自动重置设置', exact: true }).click()
          await auto.getByRole('alert').waitFor({ state: 'hidden' })
          await auto.locator('input[role="switch"]:checked').waitFor({ state: 'attached' })
          assert.equal(await toggle.isChecked(), true, 'fresh authoritative policy wins after uncertain save')
          await auto.getByRole('switch', { name: '周额度不足时使用重置卡' }).locator('..').click()
          const combined = auto.getByRole('switch', { name: '临期也使用，不受周额度限制' })
          assert.equal(await combined.isChecked(), false)
          assert.equal(await auto.getByText('到期提前量', { exact: true }).count(), 0)
          await combined.locator('..').click()
          for (const label of ['到期提前量', '周剩余额度不高于']) {
            const heading = auto.getByText(label, { exact: true })
            assert.ok(await heading.isVisible(), `missing visible label: ${label}`)
            assert.ok(await heading.locator('..').getByRole('spinbutton', { name: label }).isVisible())
          }
          assert.ok(await auto.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
          await auto.getByRole('spinbutton', { name: '到期提前量' }).fill('30')
          await auto.getByRole('spinbutton', { name: '周剩余额度不高于' }).fill('12')
          await auto.getByRole('button', { name: '保存自动重置' }).click()
          await auto.getByText('设置已保存；已发送的重置请求不受关闭操作影响。').waitFor()
          assert.equal(autoPolicy.config.alsoOnExpiry, true)
          assert.equal(autoPolicy.config.expiryLeadMinutes, 30)
          assert.equal(autoPolicy.config.maxWeeklyRemainingPercent, 12)
          assert.equal(autoPolicy.config.onLowWeeklyQuota, true)
          assert.equal(autoPolicy.config.fiveHourUsedMillis, 75500)
          autoPolicy.nextConsumeAt = new Date(Date.now() + 3600000).toISOString()
          await auto.getByRole('button', { name: '刷新自动重置设置' }).click()
          await auto.getByText(/临期用卡时间/).waitFor()
          await auto.getByRole('switch', { name: '周额度不足时使用重置卡' }).locator('..').click()
          assert.equal(await auto.getByRole('switch', { name: '限制消费时的周剩余额度' }).isChecked(), false)
          assert.equal(await auto.getByText(/临期用卡时间/).count(), 0)
          assert.equal(await auto.getByText('到期提前量', { exact: true }).count(), 0)
          assert.equal(await auto.getByText('周剩余额度不高于', { exact: true }).count(), 0)
          for (const name of ['到期前自动使用', '限制消费时的周剩余额度'])
            await auto.getByRole('switch', { name }).locator('..').click()
          assert.ok(await auto.getByText('到期提前量', { exact: true }).isVisible())
          assert.ok(await auto.getByText('周剩余额度不高于', { exact: true }).isVisible())
          assert.ok(await auto.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
          assert.equal(resetReads, 1)
          assert.equal(await credits.getByText('123.45', { exact: true }).count(), 1)

          row.capabilities.automaticReset = false
          row.capabilities.modelCatalogDownload = false
          await page.reload()
          await tableRow.getByRole('button', { name: '更多操作', exact: true }).click()
          const menu = page.getByRole('menu', { name: '更多操作', exact: true })
          await menu.getByRole('menuitem', { name: '测试连接', exact: true }).waitFor()
          assert.equal(await menu.getByRole('menuitem', { name: '导出模型目录', exact: true }).count(), 0)
          await page.keyboard.press('Escape')
          await tableRow.getByRole('button', { name: '展开统计', exact: true }).click()
          await panel.getByRole('button', { name: '查看主动重置卡', exact: true }).click()
          await toggle.waitFor()
          assert.equal(await toggle.isChecked(), true)
          assert.equal(await auto.getByRole('button', { name: '保存自动重置', exact: true }).isDisabled(), true)
          await toggle.locator('..').click()
          await auto.getByRole('button', { name: '保存自动重置', exact: true }).click()
          await auto.getByText('设置已保存；已发送的重置请求不受关闭操作影响。').waitFor()
          assert.equal(autoPolicy.config.enabled, false)
          assert.equal(await toggle.isDisabled(), true, 'ineligible accounts can turn an old policy off but cannot enable it')

          for (const [value, expected] of [
            [{ hasCredits: false, unlimited: false, balance: '0' }, '0'],
            [{ hasCredits: false, unlimited: false, balance: null }, '暂无可用点数'],
            [{ hasCredits: true, unlimited: false, balance: null }, '未提供余额'],
            [{ hasCredits: true, unlimited: true, balance: null }, '无限'],
            [{ hasCredits: true, unlimited: false, balance: '12345678901234567890.125' }, '12,345,678,901,234,567,890.125'],
            [null, '未提供余额'],
          ]) {
            row.quota.credits = value
            await page.reload()
            await tableRow.getByLabel(creditLabel, { exact: true }).getByText(expected, { exact: true }).waitFor()
            await tableRow.getByRole('button', { name: '展开统计', exact: true }).click()
            await credits.getByText(expected, { exact: true }).waitFor()
            assert.equal(await credits.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
            const valueBounds = await credits.getByText(expected, { exact: true }).boundingBox()
            assert.ok(valueBounds.x >= 0 && valueBounds.x + valueBounds.width <= width)
          }
          row.provider = 'xai'
          row.capabilities = { automaticReset: false, resetCredits: false, quotaCredits: false }
          await page.reload()
          await tableRow.waitFor()
          assert.equal(await tableRow.getByLabel(creditLabel, { exact: true }).count(), 0)
          await tableRow.getByRole('button', { name: '展开统计', exact: true }).click()
          await panel.waitFor()
          assert.equal(await panel.getByLabel(creditLabel, { exact: true }).count(), 0)
          assert.equal(await panel.getByRole('button', { name: '查看主动重置卡', exact: true }).count(), 0)
          assert.deepEqual(errors, [])
          assert.deepEqual(unexpected, [])
          process.stdout.write(`PASS ${width}px: list/panel, no reset card, zero/unknown/unlimited/precision, provider isolation; no account writes.\n`)
        }
        catch (error) {
          await page.screenshot({ path: `${output}/failure-${width}.png`, fullPage: true })
          console.error({ errors, unexpected })
          throw error
        }
        finally { await page.close() }
      }
    }
  }
  finally {
    await browser?.close()
    await server.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
