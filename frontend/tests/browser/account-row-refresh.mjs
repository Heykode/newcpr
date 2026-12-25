import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { accounts } from '../fixtures/relogin-count-data.mjs'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  const port = '5197'
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], {
    env: { ...process.env, QA_PORT: port },
    stdio: 'ignore',
  })
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-account-row-refresh'
  await mkdir(output, { recursive: true })
  let browser
  try {
    for (let attempt = 0; attempt < 100; attempt++) {
      try {
        if ((await fetch(`http://127.0.0.1:${port}/accounts`)).ok)
          break
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || undefined })
    for (const width of [1440, 390]) {
      const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 900 }, reducedMotion: 'reduce' })
      const errors = []
      page.on('pageerror', error => errors.push(error.message))
      const rows = structuredClone(accounts)
      rows[0].capabilities = { quota: true, quotaRefresh: true }
      const limited = rows[1]
      limited.provider = 'antigravity'
      limited.status = 'rate_limited'
      limited.quota.windows = [18000, 604800].map(windowSeconds => ({
        key: `group-${windowSeconds}`,
        group: windowSeconds === 18000 ? 'rolling' : 'weekly',
        limitId: 'group',
        limitName: 'Test group with a long name for narrow viewports',
        windowSeconds,
        usedPercent: 50,
        groupDeniedUntil: new Date(Date.now() + 3600_000).toISOString(),
        groupDeniedUntilDisplay: 'fixture-recovery',
      }))
      if (width === 390) {
        const first = limited.quota.windows[0]
        limited.quota.modelRateLimits = Array.from({ length: 6 }, (_, i) => ({
          model: `fixture-model-${i}`,
          until: first.groupDeniedUntil,
          untilDisplay: `model-recovery-${i}`,
        }))
        for (let i = 0; i < 6; i++) {
          limited.quota.windows.push({
            ...first,
            key: `extra-window-${i}`,
            limitId: `extra-${i}`,
            limitName: `Fixture group ${i}`,
            groupDeniedUntilDisplay: `group-recovery-${i}`,
          })
        }
      }
      let listReads = 0
      let quotaWrites = 0
      const fulfill = (route, data) => route.fulfill({ json: { code: 200, message: 'ok', data } })
      await page.route('**/dev/api/admin/accounts?*', (route) => {
        listReads++
        const pageSize = Number(new URL(route.request().url()).searchParams.get('pageSize'))
        return fulfill(route, {
          items: rows,
          page: { page: 1, pageSize, total: rows.length, totalPages: 1 },
          summary: { total: rows.length, normal: rows.filter(r => r.status === 'normal').length, error: 0, rateLimited: rows.filter(r => r.status === 'rate_limited').length, disabled: 0, quotaExhausted: 0 },
        })
      })
      await page.route('**/dev/api/admin/accounts/quota/refresh', (route) => {
        assert.equal(route.request().postDataJSON().accountId, rows[0].id)
        quotaWrites++
        rows[0].quota.refreshedAtDisplay = `refresh-complete-${quotaWrites}`
        rows[0].quota.refreshedAtRelative = { kind: 'absolute', value: rows[0].quota.refreshedAtDisplay }
        return fulfill(route, { account: rows[0] })
      })
      await page.goto(`http://127.0.0.1:${port}/accounts`)
      const row = page.locator(width < 768 ? `[data-account-card="${rows[0].id}"]` : `tr[data-row-key="${rows[0].id}"]`)
      await row.waitFor()
      page.setDefaultTimeout(10_000)
      await row.getByRole('button', { name: '展开统计', exact: true }).click()
      const refresh = page.getByRole('button', { name: '刷新额度', exact: true })
      await refresh.waitFor()
      const originalRow = await row.elementHandle()
      const reads = listReads
      await refresh.click()
      await page.getByText('最近刷新: refresh-complete-1', { exact: false }).waitFor()
      assert.equal(quotaWrites, 1)
      assert.equal(listReads, reads, 'quota refresh must not issue another full-list request')
      assert.equal(await originalRow.evaluate(element => element.isConnected), true)
      const collapse = row.getByRole('button', { name: '收起统计', exact: true })
      assert.equal(await collapse.count(), 1)
      await refresh.scrollIntoViewIfNeeded()
      await page.screenshot({ path: `${output}/account-row-refresh-${width}.png` })
      await collapse.click()
      const target = page.locator(width < 768 ? `[data-account-card="${limited.id}"]` : `tr[data-row-key="${limited.id}"]`)
      const height = width === 390 ? 480 : 900
      await page.setViewportSize({ width, height })
      await target.locator('[data-account-status-mark]').click()
      const recovery = page.getByText('fixture-recovery', { exact: true })
      await recovery.waitFor()
      assert.equal(await recovery.count(), 1)
      const panel = recovery.locator('xpath=ancestor::section[1]')
      const box = await panel.boundingBox()
      assert.ok(box.x >= 0 && box.x + box.width <= width + 1, JSON.stringify(box))
      assert.ok(box.y >= 0 && box.y + box.height <= height + 1, JSON.stringify(box))
      if (width === 390) {
        for (const text of ['group-recovery-5', 'fixture-model-5', '建议操作']) {
          const item = panel.getByText(text, { exact: true })
          await item.scrollIntoViewIfNeeded()
          const bounds = await item.boundingBox()
          assert.ok(bounds.y >= box.y && bounds.y + bounds.height <= box.y + box.height + 1, JSON.stringify(bounds))
        }
      }
      await page.keyboard.press('Escape')
      await recovery.waitFor({ state: 'hidden' })
      await page.setViewportSize({ width, height: 900 })
      await page.route('**/api/admin/accounts/models?*', route => fulfill(route, { models: [{ id: 'fixture-model' }] }))
      await page.route('**/api/admin/accounts/connection-test', (route) => {
        assert.equal(route.request().postDataJSON().accountId, limited.id)
        if (limited.status === 'rate_limited') {
          limited.status = 'normal'
          limited.quota.windows = []
          limited.quota.modelRateLimits = []
        }
        else {
          rows.splice(1, 1)
        }
        return route.fulfill({ contentType: 'text/event-stream', body: 'data: {"type":"test_complete","success":true}\n\n' })
      })
      await target.getByRole('button', { name: '更多操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '测试连接', exact: true }).click()
      const dialog = page.getByRole('dialog').filter({ hasText: '测试接口' })
      await dialog.getByText('限流中', { exact: true }).waitFor()
      await dialog.getByRole('button', { name: '开始测试', exact: true }).click()
      await dialog.getByText('正常', { exact: true }).waitFor()
      await dialog.getByRole('button', { name: '重新测试', exact: true }).click()
      await target.waitFor({ state: 'detached' })
      await dialog.getByText('正常', { exact: true }).waitFor({ state: 'hidden' })
      assert.ok(await dialog.isVisible())
      assert.deepEqual(errors, [])
      await page.close()
    }
    process.stdout.write('Account row refresh: desktop and narrow viewport passed\n')
  }
  finally {
    await browser?.close()
    server.kill('SIGTERM')
    await new Promise(resolve => server.exitCode !== null ? resolve() : server.once('exit', resolve))
  }
}

main().catch((error) => {
  process.stderr.write(`${error.stack}\n`)
  process.exitCode = 1
})
