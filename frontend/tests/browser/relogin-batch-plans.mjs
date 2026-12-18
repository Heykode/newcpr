/* eslint-disable no-console -- standalone browser regression runner. */
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, writeFile } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { fixtureBinding } from '../fixtures/enrollment-plan-preview.mjs'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5262'
  const base = `http://127.0.0.1:${port}`
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-batch-plans'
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
    browser = await chromium.launch({ headless: true, ...(process.env.CHROMIUM_PATH ? { executablePath: process.env.CHROMIUM_PATH } : {}) })
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
    const errors = []
    const commands = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('request', (request) => {
      if (request.method() === 'POST' && request.url().endsWith('/relogin/enrollment-plan/batch'))
        commands.push(request.postDataJSON())
    })
    await page.goto(`${base}/team-maintenance`)
    const search = page.getByRole('textbox', { name: '搜索账号名称或邮箱', exact: true })
    const single = page.getByRole('dialog', { name: '安排入池', exact: true })
    const batch = page.getByRole('dialog', { name: /^批量安排 ·/ })
    const nameInput = root => root.getByRole('textbox', { name: '自定义账号名称', exact: true })
    async function choose(id) {
      await search.fill(id)
      const checkbox = page.getByRole('checkbox', { name: `选择 ${id}@example.invalid`, exact: true })
      if (!await checkbox.isChecked())
        await checkbox.locator('..').click()
    }
    async function openPair() {
      await choose('new-one')
      await choose('verify')
      await page.getByRole('button', { name: '批量安排', exact: true }).click()
      await batch.waitFor()
    }
    async function saved() {
      await batch.waitFor({ state: 'hidden' })
      await page.getByText('已选 0 项', { exact: true }).waitFor()
    }
    // One previously arranged row and one imported row without any plan.
    await search.fill('new-one')
    await page.getByRole('button', { name: '安排入池', exact: true }).click()
    await nameInput(single).fill('Preserved account')
    await single.getByRole('button', { name: '保存草稿', exact: true }).click()
    await single.waitFor({ state: 'hidden' })
    const firstName = page.locator('[data-team-entry="new-one"]')
    await firstName.getByText('Preserved account', { exact: true }).waitFor()
    await page.getByText('new-one@example.invalid', { exact: true }).waitFor()
    await openPair()
    await batch.getByText('下方设置仅用于尚未保存入池设置的账号。', { exact: true }).waitFor()
    await nameInput(batch).fill('New account default')
    await batch.getByRole('button', { name: '保存草稿', exact: true }).click()
    await saved()
    assert.equal(commands.at(-1).keepExistingSettings, true)
    assert.equal(Object.keys(commands.at(-1).revisions).length, 2)
    for (const [id, expected] of [['new-one', 'Preserved account'], ['verify', 'New account default']]) {
      await search.fill(expected.toLowerCase())
      await page.locator(`[data-team-entry="${id}"]`).getByText(expected, { exact: true }).waitFor()
      await page.getByRole('button', { name: '查看安排', exact: true }).click()
      assert.equal(await nameInput(single).inputValue(), expected)
      await single.getByRole('button', { name: '关闭', exact: true }).last().click()
      await single.waitFor({ state: 'hidden' })
    }
    // The exact same batch controls work in both themes and narrow mobile layouts.
    for (const theme of ['light', 'dark']) {
      await page.setViewportSize({ width: 1440, height: 1000 })
      if (await page.locator('html').getAttribute('data-theme') !== theme)
        await page.getByRole('button', { name: theme === 'dark' ? '切换暗黑模式' : '切换浅色模式', exact: true }).click()
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 })
        await search.fill('new-one@example.invalid')
        await firstName.getByText('Preserved account', { exact: true }).waitFor()
        await page.getByText('new-one@example.invalid', { exact: true }).waitFor()
        await openPair()
        assert.equal(await nameInput(batch).count(), 0)
        await batch.getByRole('radio', { name: '按条件触发', exact: true }).click()
        await batch.getByRole('combobox', { name: '监控 Codex 账号', exact: true }).click()
        await page.getByRole('option', { name: /sample-1/ }).click()
        await batch.getByRole('spinbutton', { name: '周额度已使用阈值', exact: true }).fill('85')
        if (width !== 1440)
          await batch.getByRole('checkbox', { name: '周额度已用达到' }).locator('..').click()
        for (const name of ['原工作区不可访问', '账号已封禁', '凭据过期且自动重登失败'])
          await batch.getByRole('checkbox', { name, exact: true }).locator('..').click()
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
        await page.screenshot({ path: `${output}/batch-${theme}-${width}.png`, fullPage: true })
        await batch.getByRole('button', { name: '保存触发规则', exact: true }).click()
        await saved()
        assert.equal('newAccount' in commands.at(-1), false)
        assert.deepEqual(commands.at(-1).quotaRule, { accountId: 'acct_sample_1', monitorBinding: fixtureBinding('acct_sample_1'), ...(width === 1440 ? { usedPercent: 85 } : {}), conditions: ['recovery_failed', 'account_banned', 'workspace_unavailable'] })
        await openPair()
        assert.equal(await batch.getByRole('radio', { name: '按条件触发', exact: true }).getAttribute('aria-checked'), 'true')
        assert.equal(await batch.getByRole('checkbox', { name: '周额度已用达到' }).isChecked(), width === 1440)
        assert.ok(await batch.getByRole('checkbox', { name: '原工作区不可访问' }).isChecked())
        await batch.getByRole('button', { name: '批量取消安排', exact: true }).click()
        await saved()
        assert.equal(commands.at(-1).mode, 'cancel')
      }
    }
    // Explicit replacement is opt-in, including for existing plans.
    await page.setViewportSize({ width: 1440, height: 1000 })
    await openPair()
    await batch.getByRole('combobox', { name: '入池设置', exact: true }).click()
    await page.getByRole('option', { name: '统一修改入池设置', exact: true }).click()
    await nameInput(batch).fill('Explicit batch name')
    await batch.getByRole('button', { name: '保存草稿', exact: true }).click()
    await saved()
    assert.equal(commands.at(-1).keepExistingSettings, false)
    assert.equal(commands.at(-1).newAccount.settings.customName, 'Explicit batch name')
    await search.fill('new-one')
    await firstName.getByText('Explicit batch name', { exact: true }).waitFor()
    // Switching back to preservation ignores invalid values in the hidden form.
    await openPair()
    await batch.getByRole('combobox', { name: '入池设置', exact: true }).click()
    await page.getByRole('option', { name: '统一修改入池设置', exact: true }).click()
    await nameInput(batch).fill('x'.repeat(513))
    await batch.getByRole('combobox', { name: '入池设置', exact: true }).click()
    await page.getByRole('option', { name: '保留各账号已有设置', exact: true }).click()
    await batch.getByRole('button', { name: '保存草稿', exact: true }).click()
    await saved()
    assert.equal('newAccount' in commands.at(-1), false)
    // A partial failure stays visible and retains only the failed selection.
    await openPair()
    const reviewed = { ...commands.at(-1).revisions }
    await page.route('**/relogin/enrollment-plan/batch', async (route) => {
      const body = route.request().postDataJSON()
      const ids = Object.keys(body.revisions)
      body.revisions[ids[0]] = 0
      const response = await route.fetch({ postData: JSON.stringify(body) })
      await route.fulfill({ response })
    }, { times: 1 })
    await batch.getByRole('button', { name: '保存草稿', exact: true }).click()
    await batch.getByRole('alert').waitFor()
    assert.equal(await batch.getByRole('button', { name: '保存草稿', exact: true }).count(), 0)
    await batch.getByText('已完成的账号已取消勾选。以下账号未完成，请关闭窗口核对后重新安排。', { exact: true }).waitFor()
    await page.getByText('已选 1 项', { exact: true }).waitFor()
    assert.equal(Object.keys(reviewed).length, 2)
    await batch.getByRole('button', { name: '关闭', exact: true }).last().click()
    await batch.waitFor({ state: 'hidden' })
    // Reopen the remaining row and schedule it through the real time picker.
    await page.getByRole('button', { name: '批量安排', exact: true }).click()
    await batch.getByRole('radio', { name: '定时执行', exact: true }).click()
    await batch.getByRole('button', { name: '选择日期和时间', exact: true }).click()
    const picker = page.getByRole('dialog', { name: '选择执行时间', exact: true })
    await picker.getByRole('button', { name: '下个月', exact: true }).click()
    await picker.getByRole('button', { name: /^\d{4}-\d{2}-01$/ }).click()
    await picker.getByRole('textbox', { name: '小时', exact: true }).fill('12')
    await picker.getByRole('textbox', { name: '分钟', exact: true }).fill('00')
    await picker.getByRole('button', { name: '确定', exact: true }).click()
    await batch.getByRole('button', { name: '确认定时', exact: true }).click()
    await saved()
    assert.equal(commands.at(-1).mode, 'scheduled')
    assert.ok(Date.parse(commands.at(-1).when) > Date.now())
    assert.deepEqual(errors, [])
    console.log('PASS: mixed saved/new plans; preserve/replace; quota/cancel; partial failure selection; scheduled; desktop/mobile light/dark')
  }
  catch (error) {
    if (page) {
      await writeFile(`${output}/failure.txt`, (await page.locator('body').textContent()) ?? '')
      await page.screenshot({ path: `${output}/failure.png`, fullPage: true })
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
