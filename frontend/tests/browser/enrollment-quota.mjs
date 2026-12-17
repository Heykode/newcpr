/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, writeFile } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { fixtureBinding } from '../fixtures/enrollment-plan-preview.mjs'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5261'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-enrollment-quota'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/account-relogin-preview.mjs'], { env: { ...process.env, QA_PORT: port, QA_ENROLLMENT: '1' }, stdio: 'ignore' })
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
    browser = await chromium.launch({ headless: true })
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
    const errors = []
    const saved = []
    const batches = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('request', (request) => {
      if (request.method() !== 'POST')
        return
      if (request.url().endsWith('/relogin/enrollment-plan'))
        saved.push(request.postDataJSON())
      if (request.url().endsWith('/relogin/import/plans'))
        batches.push(request.postDataJSON())
    })
    await page.goto(`${base}/team-maintenance`)
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('new-one')
    const dialog = page.getByRole('dialog', { name: '安排入池', exact: true })
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('new-one')
        await page.waitForFunction(() => [...document.querySelectorAll('button')].filter(button => /^(?:安排入池|查看安排)$/.test(button.textContent.trim())).length === 1)
        await page.getByRole('button', { name: /^(?:安排入池|查看安排)$/ }).click()
        for (const radio of await dialog.getByRole('radio').all()) {
          const box = await radio.boundingBox()
          assert.ok(box.x >= 0 && box.x + box.width <= width + 1)
        }
        await dialog.getByRole('radio', { name: '按条件触发', exact: true }).click()
        await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
        if (saved.length === 0)
          await dialog.getByRole('alert').filter({ hasText: '请选择监控账号' }).waitFor()
        const picker = dialog.getByRole('combobox', { name: '监控 Codex 账号', exact: true })
        await picker.click()
        await page.getByRole('option', { name: /sample-1/ }).click()
        const weekly = dialog.getByRole('checkbox', { name: '周额度已用达到', exact: true })
        await weekly.locator('..').click()
        assert.ok(await dialog.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).isDisabled())
        await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
        await dialog.getByRole('alert').filter({ hasText: '请至少选择一个触发条件' }).waitFor()
        await weekly.locator('..').click()
        const quality = dialog.getByRole('checkbox', { name: '智商异常', exact: true })
        await quality.locator('..').click()
        await dialog.getByText('监控账号未配置状态探针', { exact: true }).waitFor()
        if (width === 1440)
          await quality.locator('..').click()
        await dialog.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).fill('85')
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
        const bounds = await dialog.boundingBox()
        assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width + 1)
        await page.screenshot({ path: `${output}/quota-rule-${theme}-${width}.png`, fullPage: true })
        await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
        await dialog.waitFor({ state: 'hidden' })
        assert.deepEqual(saved.at(-1).quotaRule, { accountId: 'acct_sample_1', monitorBinding: fixtureBinding('acct_sample_1'), usedPercent: 85, ...(width === 1440 ? {} : { conditions: ['quality_abnormal'] }) })
        assert.equal(saved.at(-1).mode, 'quota')
        assert.equal(saved.at(-1).when, null)
        await page.getByText('等待触发', { exact: true }).waitFor()
        await page.getByRole('button', { name: '查看安排', exact: true }).click()
        assert.equal(await dialog.getByRole('radio', { name: '按条件触发', exact: true }).getAttribute('aria-checked'), 'true')
        assert.equal(await quality.isChecked(), width !== 1440)
        assert.equal(await dialog.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).inputValue(), '85')
        await dialog.getByRole('button', { name: '取消规则', exact: true }).click()
        await dialog.waitFor({ state: 'hidden' })
        assert.equal(saved.at(-1).mode, 'cancel')
      }
    }
    // Bulk import uses the actual plan endpoint, and closing/reopening keeps its rule.
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('')
    await page.getByRole('button', { name: '添加示例资料', exact: true }).click()
    const batch = page.getByRole('dialog', { name: '安排入池 · 2 个账号', exact: true })
    await batch.getByRole('textbox', { name: '每账号月成本', exact: true }).fill('50')
    await batch.getByRole('textbox', { name: '每账号售价', exact: true }).fill('0.40')
    await batch.getByRole('radio', { name: '按条件触发', exact: true }).click()
    await batch.getByRole('combobox', { name: '监控 Codex 账号', exact: true }).click()
    await page.getByRole('option', { name: /sample-2/ }).click()
    await batch.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).fill('100')
    await batch.getByRole('checkbox', { name: '智商异常', exact: true }).locator('..').click()
    await batch.getByText('监控账号的状态探针已暂停', { exact: true }).waitFor()
    await batch.getByRole('button', { name: '保存触发规则', exact: true }).click()
    await batch.waitFor({ state: 'hidden' })
    assert.equal(Object.keys(batches.at(-1).revisions).length, 2)
    assert.deepEqual(batches.at(-1).newAccount.settings.purchaseCost, { amountCny: '50', salePriceCnyPerUsd: '0.40' })
    assert.deepEqual(batches.at(-1).quotaRule, { accountId: 'acct_sample_2', monitorBinding: fixtureBinding('acct_sample_2'), usedPercent: 100, conditions: ['quality_abnormal'] })
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('sample-1@example.invalid')
    await page.getByRole('button', { name: '查看安排', exact: true }).click()
    assert.equal(await dialog.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).inputValue(), '100')
    assert.equal(await dialog.getByRole('textbox', { name: '每账号售价', exact: true }).inputValue(), '0.40')
    await dialog.getByRole('radio', { name: '立即执行', exact: true }).click()
    await dialog.getByRole('button', { name: '立即执行', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    assert.equal(saved.at(-1).mode, 'now')
    assert.equal('quotaRule' in saved.at(-1), false)
    // The server hides the label on a changed binding, even if its old ID still exists.
    let stale = false
    await page.route('**/admin/relogin', async (route) => {
      const response = await route.fetch()
      const json = await response.json()
      const row = json.data.items.find(item => item.id === 'sample-2')
      Object.assign(row.enrollmentPlan, {
        state: 'quota_triggered',
        quotaAccountLabel: stale ? '原工作区' : null,
        quotaMonitorBinding: stale ? fixtureBinding('previous-workspace') : null,
        quotaTriggerReason: 'quality_abnormal',
        quotaTriggeredAt: '2026-01-01T12:34:56Z',
      })
      await route.fulfill({ response, json })
    })
    await page.reload()
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('sample-2@example.invalid')
    await page.getByText('已触发待执行', { exact: true }).waitFor()
    await page.getByText('监控账号 · 智商异常', { exact: true }).waitFor()
    await page.locator('time[datetime="2026-01-01T12:34:56Z"]').waitFor()
    await page.getByRole('button', { name: '查看安排', exact: true }).click()
    await dialog.getByText('原监控账号已移除或身份已变化，请重新选择', { exact: true }).waitFor()
    await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
    await dialog.getByRole('alert').filter({ hasText: '请选择监控账号' }).waitFor()
    stale = true
    await page.reload()
    await page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true }).fill('sample-2@example.invalid')
    await page.getByRole('button', { name: '查看安排', exact: true }).click()
    await dialog.getByText('监控账号身份已变化，请重新选择', { exact: true }).waitFor()
    const before = saved.length
    await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
    await dialog.getByRole('alert').filter({ hasText: '请选择监控账号' }).waitFor()
    assert.equal(saved.length, before)
    await dialog.getByRole('combobox', { name: '监控 Codex 账号', exact: true }).click()
    await page.getByRole('option', { name: /sample-2/ }).click()
    await dialog.getByRole('button', { name: '保存触发规则', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    assert.equal(saved.at(-1).quotaRule.monitorBinding, fixtureBinding('acct_sample_2'))
    await page.unrouteAll({ behavior: 'wait' })
    assert.deepEqual(errors, [])
    console.log('PASS: desktop/mobile light/dark; rule validation/save/restore/cancel; bulk plan; manual early execution; no page errors')
  }
  catch (error) {
    if (page) {
      await writeFile(`${output}/quota-rule-failure.txt`, (await page.locator('body').textContent()) ?? '')
      await page.screenshot({ path: `${output}/quota-rule-failure.png`, fullPage: true })
    }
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
