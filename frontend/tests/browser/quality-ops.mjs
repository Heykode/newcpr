import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'
import { CANDY_PROMPT, CANDY_REFERENCE_ANSWER, DEFAULT_JUDGE_PROMPT } from '../../src/views/quality-ops/presets.ts'

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  const port = process.env.QA_PORT || '5197'
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-quality-ui'
  await mkdir(output, { recursive: true })
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], {
    env: { ...process.env, QA_PORT: port },
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  let serverOutput = ''
  let serverError = ''
  server.stdout.on('data', (chunk) => {
    serverOutput += chunk
  })
  server.stderr.on('data', (chunk) => {
    serverError += chunk
  })
  let browser
  try {
    let ready = false
    for (let i = 0; i < 100; i++) {
      assert.equal(server.exitCode, null, `fixture server exited: ${serverError}`)
      try {
        if (serverOutput.includes('Local sample only:') && (await fetch(`http://127.0.0.1:${port}/quality-ops`)).ok) {
          ready = true
          break
        }
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    assert.ok(ready)
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || undefined })
    const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
    const errors = []
    page.on('pageerror', (error) => {
      errors.push(error.message)
      console.error('Quality fixture browser error:', error.message)
    })
    const fulfill = (route, data) => route.fulfill({ json: { code: 200, message: 'ok', data } })
    const now = new Date().toISOString()
    const template = {
      id: 'quality-template',
      revision: 2,
      config: {
        name: '账号异常处置',
        enabled: true,
        concurrencyLimit: 5,
        weight: 20,
        groupIds: ['quality-group'],
        outboundProxyId: null,
        egressMode: 'random_ipv6_reuse',
      },
    }
    const recoveryTemplate = { ...template, id: 'recovery-template', config: { ...template.config, name: '正常恢复模板', weight: 30 } }
    await page.route('**/dev/api/admin/relogin/templates', route => fulfill(route, [template, recoveryTemplate]))
    await page.route('**/dev/api/admin/proxies?**', route => fulfill(route, {
      items: [],
      page: { page: 1, pageSize: 50, total: 0, totalPages: 0 },
    }))
    const config = {
      accountId: 'quality-fixture-account',
      model: 'fixture-long-model-name-for-layout',
      enabled: true,
      cron: '0 */6 * * *',
      timezone: 'Asia/Shanghai',
      repetitions: 2,
      prompt: 'fixture question',
      referenceAnswer: 'fixture reference',
      reasoningEffort: null,
      judgeGroupId: 'quality-group',
      judgeModel: 'fixture-judge',
      judgePrompt: 'Compare only.',
      failureAction: 'none',
      failureGroupIds: [],
      autoRestore: false,
    }
    let rules = [{ id: 'quality-rule', revision: 1, config, nextRunAt: now, running: false, pending: false, lastStatus: 'correct', lastRunAt: now }]
    const run = { id: 'quality-run', ruleId: 'quality-rule', accountId: config.accountId, model: config.model, status: 'correct', action: 'excel_disabled_native_recovered', startedAt: now, finishedAt: now, correct: 2, incorrect: 0, unknown: 0, requestErrors: 0 }
    let historyRows = [run]
    let overloadDetail = false
    let enqueues = 0
    let saves = 0
    let failHistory = false
    let failGroups = false
    let failAccounts = false
    let failCreationAccount = ''
    let failRules = false
    let failEditId = ''
    const editRequests = []
    let groupRequests = 0
    const catalogAccounts = [
      { id: config.accountId, name: 'fixture-quality-account@example.test' },
      ...Array.from({ length: 60 }, (_, i) => ({ id: `sample-${i + 1}`, name: `sample-${String(i + 1).padStart(2, '0')}@example.test` })),
    ]
    await page.route('**/dev/api/admin/accounts?**', async (route) => {
      if (failAccounts)
        return route.fulfill({ status: 503, json: { code: 503, message: 'fixture accounts unavailable', data: null } })
      const params = new URL(route.request().url()).searchParams
      const search = params.get('search') || ''
      const current = Number(params.get('page') || 1)
      const size = Number(params.get('pageSize') || 50)
      const items = catalogAccounts.filter(account => account.name.includes(search))
      if (search === 'sample-01')
        await new Promise(resolve => setTimeout(resolve, 500))
      return fulfill(route, { items: items.slice((current - 1) * size, current * size), page: { page: current, pageSize: size, total: items.length, totalPages: Math.ceil(items.length / size) } })
    })
    await page.route('**/dev/api/admin/account-groups?**', (route) => {
      groupRequests++
      assert.ok([null, 'true'].includes(new URL(route.request().url()).searchParams.get('enabled')))
      return failGroups
        ? route.fulfill({ status: 503, json: { code: 503, message: 'fixture groups unavailable', data: null } })
        : fulfill(route, {
            items: [{ id: 'quality-group', name: '独立判题分组', enabled: true, memberCount: 3 }],
            page: { page: 1, pageSize: 50, total: 1, totalPages: 1 },
          })
    })
    let modelMode = 'normal'
    let releaseModel
    await page.route('**/dev/api/admin/quality-ops/**', async (route) => {
      const url = new URL(route.request().url())
      if (url.pathname.endsWith('/models')) {
        const body = route.request().postDataJSON()
        if (modelMode === 'failed')
          return route.fulfill({ status: 503, json: { code: 503, message: 'fixture catalog unavailable', data: null } })
        if (modelMode === 'delayed') {
          await new Promise((resolve) => {
            releaseModel = resolve
          })
          return fulfill(route, { models: [{ id: 'stale-fixture', name: 'Stale fixture', reasoningEfforts: null }], nextPage: null, matchedAccounts: 1, knownAccounts: 1, failedAccounts: 0 })
        }
        if (body.page === 2) {
          assert.equal(modelMode, 'paged')
          return fulfill(route, { models: [{ id: 'fixture-page-two', name: 'Page two', reasoningEfforts: null }], nextPage: null, matchedAccounts: 1, knownAccounts: 1, failedAccounts: 0 })
        }
        assert.equal(body.page, 1)
        return fulfill(route, {
          models: [
            { id: 'fixture-reasoning', name: 'Fixture reasoning', reasoningEfforts: body.accountIds?.length === 1 ? ['high', 'max'] : null },
            { id: 'fixture-model-with-a-very-long-name-for-mobile-bounds', name: 'Long fixture', reasoningEfforts: null },
          ],
          nextPage: modelMode === 'paged' ? 2 : null,
          matchedAccounts: 1,
          knownAccounts: 1,
          failedAccounts: 0,
        })
      }
      if (url.pathname.endsWith('/rules') && failRules)
        return route.fulfill({ status: 503, json: { code: 503, message: 'fixture rules unavailable', data: null } })
      if (url.pathname.endsWith('/rules'))
        return fulfill(route, rules)
      if (url.pathname.endsWith('/runs') && failHistory)
        return route.fulfill({ status: 503, json: { code: 503, message: 'fixture history unavailable', data: null } })
      if (url.pathname.endsWith('/runs'))
        return fulfill(route, historyRows)
      if (url.pathname.endsWith('/detail')) {
        if (overloadDetail) {
          return fulfill(route, { ...run, answers: [{
            index: 1,
            answer: '',
            verdict: 'overloaded',
            reason: '上游服务器过载，纳入连续异常判定',
            elapsedMs: 150,
            returnedModel: null,
            judgeAccountId: null,
            probe: run.detectionMode === 'state_probe' ? { verdict: 'inconclusive', reason: 'upstream_overloaded', shots: [] } : null,
          }] })
        }
        return fulfill(route, { ...run, answers: [{
          ...(run.detectionMode === 'state_probe'
            ? { probe: {
                verdict: 'degraded',
                reason: 'changed',
                shots: [
                  { transport: 'http_sse', status: 200, ticketLength: 332, changed: null, reason: null },
                  { transport: 'http_sse', status: 200, ticketLength: 332, changed: true, reason: null },
                ],
              } }
            : {}),
          index: 1,
          answer: '<script>window.__qualityExecuted = true</script>',
          verdict: run.detectionMode === 'state_probe' ? 'incorrect' : 'correct',
          reason: run.detectionMode === 'state_probe' ? '观察到异常换票' : 'fixture comparison',
          elapsedMs: 1350,
          returnedModel: 'fixture-model',
          judgeAccountId: 'judge-account',
        }] })
      }
      if (url.pathname.endsWith('/run')) {
        enqueues++
        assert.deepEqual(route.request().postDataJSON(), { id: rules[0].id, revision: rules[0].revision })
        assert.equal(rules[0].pending, false)
        assert.equal(rules[0].running, false)
        rules[0].pending = true
        return fulfill(route, null)
      }
      if (url.pathname.endsWith('/save')) {
        saves++
        const body = route.request().postDataJSON()
        if (body.id === null) {
          assert.equal(body.revision, null)
          if (body.config.accountId === failCreationAccount)
            return route.fulfill({ status: 503, json: { code: 503, message: 'fixture save failed', data: null } })
          assert.ok(!rules.some(rule => rule.config.accountId === body.config.accountId))
          const result = { id: `new-${body.config.accountId}`, revision: 1, config: body.config, nextRunAt: now, running: false, pending: false, lastStatus: null, lastRunAt: null }
          rules.push(result)
          return fulfill(route, result)
        }
        editRequests.push(body)
        if (body.id === failEditId)
          return route.fulfill({ status: 503, json: { code: 503, message: 'fixture edit failed', data: null } })
        const index = rules.findIndex(rule => rule.id === body.id)
        assert.ok(index >= 0)
        assert.equal(body.config.accountId, rules[index].config.accountId)
        assert.equal(body.revision, rules[index].revision)
        rules[index] = { ...rules[index], config: body.config, revision: rules[index].revision + 1, pending: false, excelFailureStreak: 0 }
        return fulfill(route, rules[index])
      }
      if (url.pathname.endsWith('/delete')) {
        rules = []
        return fulfill(route, null)
      }
      return route.abort()
    })
    await page.goto(`http://127.0.0.1:${port}/quality-ops`)
    await page.getByRole('heading', { name: '质量运维', exact: true }).waitFor().catch(async (error) => {
      await page.screenshot({ path: `${output}/quality-load-failure.png`, fullPage: true })
      console.error(await page.locator('body').textContent())
      throw error
    })
    await page.getByRole('button', { name: '查看结果', exact: true }).waitFor()
    const firstEnqueue = page.waitForResponse(response => response.url().endsWith('/quality-ops/run'))
    await page.getByRole('button', { name: '立即检测', exact: true }).dblclick()
    await firstEnqueue
    assert.equal(enqueues, 1)
    await page.getByRole('button', { name: '暂停定时检测', exact: true }).click()
    await page.getByRole('button', { name: '启用定时检测', exact: true }).waitFor()
    assert.equal(await page.getByRole('button', { name: '立即检测', exact: true }).isDisabled(), false)
    assert.equal(saves, 1)
    assert.match(await page.locator('.quality-rule').getByText('已暂停', { exact: true }).getAttribute('class'), /text-cp-text-secondary/)
    await page.getByRole('button', { name: '立即检测', exact: true }).dblclick()
    await page.locator('.quality-rule').getByText('已排队', { exact: true }).waitFor()
    assert.equal(enqueues, 2)
    assert.equal(saves, 1)
    assert.equal(rules[0].config.enabled, false)
    assert.equal(await page.getByRole('button', { name: '立即检测', exact: true }).isDisabled(), true)
    rules[0].pending = false
    rules[0].running = true
    await page.reload()
    await page.locator('.quality-rule').getByText('检测中', { exact: true }).waitFor()
    assert.equal(await page.getByRole('button', { name: '立即检测', exact: true }).isDisabled(), true)
    rules[0].running = false
    await page.reload()
    await page.locator('.quality-rule').getByText('已暂停', { exact: true }).waitFor()
    assert.equal(await page.getByRole('button', { name: '立即检测', exact: true }).isDisabled(), false)
    assert.equal(saves, 1)
    await page.getByRole('button', { name: '编辑规则', exact: true }).click()
    const editor = page.getByRole('dialog', { name: '编辑检测规则' })
    await editor.waitFor()
    await editor.getByRole('combobox', { name: '后续恢复执行动作', exact: true }).waitFor()
    const models = editor.getByRole('combobox', { name: /^检测模型/ })
    modelMode = 'failed'
    await models.click()
    await editor.getByRole('alert').filter({ hasText: '目录读取失败' }).waitFor()
    assert.equal(await models.inputValue(), config.model)
    modelMode = 'paged'
    await editor.getByRole('button', { name: '重试', exact: true }).click()
    await editor.getByRole('option', { name: 'fixture-reasoning', exact: true }).waitFor()
    await editor.getByRole('button', { name: '加载更多', exact: true }).click()
    await editor.getByRole('option', { name: 'fixture-page-two', exact: true }).waitFor()
    modelMode = 'delayed'
    await editor.getByRole('button', { name: '刷新模型目录', exact: true }).click()
    for (let attempt = 0; attempt < 100; attempt++) {
      if (releaseModel)
        break
      await page.waitForTimeout(10)
    }
    assert.ok(releaseModel, 'catalog refresh request started')
    await models.press('Escape')
    modelMode = 'normal'
    await models.click()
    await editor.getByRole('option', { name: 'fixture-reasoning', exact: true }).waitFor()
    releaseModel()
    await page.waitForTimeout(50)
    assert.equal(await editor.getByRole('option', { name: 'stale-fixture', exact: true }).count(), 0)
    assert.equal(await models.inputValue(), config.model)
    await models.press('Escape')
    assert.equal(await editor.getByRole('textbox', { name: /^题目/ }).inputValue(), config.prompt)
    assert.equal(await editor.getByRole('textbox', { name: /^参考答案/ }).inputValue(), config.referenceAnswer)
    assert.equal(await editor.getByRole('textbox', { name: /^判题提示词/ }).inputValue(), config.judgePrompt)
    await editor.getByText(/保留原定时：0 \*\/6 \* \* \*/).waitFor()
    await editor.getByRole('textbox', { name: /^题目/ }).fill('Changed fixture question')
    await editor.getByRole('button', { name: '保存', exact: true }).click()
    await editor.waitFor({ state: 'hidden' })
    assert.equal(rules[0].config.prompt, 'Changed fixture question')
    assert.equal(rules[0].config.cron, '0 */6 * * *')
    assert.equal(rules[0].config.intervalSeconds, null)
    await page.getByRole('button', { name: '编辑规则', exact: true }).click()
    await editor.getByRole('button', { name: '改为秒数间隔', exact: true }).click()
    assert.equal(await editor.getByRole('spinbutton', { name: '检测频率', exact: true }).inputValue(), '120')
    await editor.getByRole('spinbutton', { name: '检测频率', exact: true }).fill('')
    await editor.getByRole('spinbutton', { name: '检测频率', exact: true }).pressSequentially('17', { delay: 100 })
    assert.equal(await editor.getByRole('spinbutton', { name: '检测频率', exact: true }).inputValue(), '17')
    await editor.getByRole('button', { name: '保存', exact: true }).click()
    await editor.waitFor({ state: 'hidden' })
    assert.equal(rules[0].config.intervalSeconds, 17)
    await page.getByText('每 17 秒 · 异常时沿用每 17 秒', { exact: true }).waitFor()
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      await page.mouse.move(0, 0)
      await page.screenshot({ path: `${output}/quality-${width}.png`, fullPage: true, animations: 'disabled' })
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1))
      if (width < 640) {
        const result = page.getByRole('article')
        assert.equal(await result.count(), 1)
        assert.ok(await result.getByText('通过', { exact: true }).first().isVisible())
        assert.ok(await result.getByText('错误', { exact: true }).isVisible())
        const resultBox = await result.boundingBox()
        assert.ok(resultBox && resultBox.x >= 0 && resultBox.x + resultBox.width <= width + 1)
      }
      await page.getByRole('button', { name: '查看结果', exact: true }).click()
      const drawer = page.getByRole('dialog', { name: '检测详情' })
      await drawer.getByText('fixture comparison').waitFor()
      await drawer.getByText('原生通道恢复正常，已关闭本规则开启的 Excel', { exact: true }).waitFor()
      assert.equal(await page.evaluate(() => window.__qualityExecuted), undefined)
      const box = await drawer.boundingBox()
      assert.ok(box && box.x >= 0 && box.x + box.width <= width + 1)
      await page.screenshot({ path: `${output}/quality-detail-${width}.png`, fullPage: true, animations: 'disabled' })
      await drawer.getByRole('button', { name: '关闭', exact: true }).click()
      await page.getByRole('button', { name: '编辑规则', exact: true }).click()
      await editor.waitFor()
      assert.equal(await editor.getByRole('spinbutton', { name: '检测频率', exact: true }).inputValue(), '17')
      const modelInput = editor.getByRole('combobox', { name: /^检测模型/ })
      const oldModel = await modelInput.inputValue()
      await modelInput.click()
      await editor.getByRole('option', { name: 'fixture-reasoning', exact: true }).waitFor()
      await modelInput.fill('fixture-reasoning')
      await modelInput.press('ArrowDown')
      await modelInput.press('Enter')
      assert.equal(await modelInput.inputValue(), 'fixture-reasoning')
      await modelInput.fill('manually-entered-unlisted-model')
      await modelInput.press('Enter')
      assert.equal(await modelInput.inputValue(), 'manually-entered-unlisted-model')
      await modelInput.fill(oldModel)
      await modelInput.press('Escape')
      await page.screenshot({ path: `${output}/quality-editor-${width}.png`, fullPage: true, animations: 'disabled' })
      assert.ok(await editor.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      const saveBox = await editor.getByRole('button', { name: '保存', exact: true }).boundingBox()
      assert.ok(saveBox && saveBox.y >= 0 && saveBox.y + saveBox.height <= 1000)
      await editor.getByRole('button', { name: '取消', exact: true }).click()
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('button', { name: '切换暗黑模式', exact: true }).click()
    await page.getByRole('button', { name: '切换浅色模式', exact: true }).waitFor()
    await page.mouse.move(0, 0)
    await page.screenshot({ path: `${output}/quality-dark.png`, fullPage: true, animations: 'disabled' })
    await page.getByRole('button', { name: '编辑规则', exact: true }).click()
    await editor.waitFor()
    await page.screenshot({ path: `${output}/quality-editor-dark.png`, fullPage: true, animations: 'disabled' })
    await editor.getByRole('button', { name: '取消', exact: true }).click()
    failHistory = true
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.getByRole('alert').waitFor()
    assert.equal(await page.getByRole('button', { name: '查看结果', exact: true }).count(), 1)
    failHistory = false
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.getByRole('alert').waitFor({ state: 'hidden' })
    await page.getByRole('button', { name: '删除规则', exact: true }).click()
    await page.getByRole('alertdialog').getByRole('button', { name: '确认', exact: true }).click()
    await page.getByText('暂无规则', { exact: true }).waitFor()
    assert.equal(rules.length, 0)
    failGroups = true
    await page.getByRole('button', { name: '新建规则', exact: true }).click()
    const creation = page.getByRole('dialog', { name: '新建检测规则' })
    assert.equal(await creation.getByRole('combobox', { name: /^检测模型/ }).inputValue(), 'gpt-6-astra')
    assert.equal(await creation.getByRole('spinbutton', { name: '检测频率', exact: true }).inputValue(), '120')
    assert.equal(await creation.getByRole('textbox', { name: /^题目/ }).count(), 0)
    async function chooseAnswer() {
      await creation.getByRole('combobox', { name: /^检测模式/ }).click()
      await page.getByRole('option', { name: '题目检测', exact: true }).click()
    }
    await chooseAnswer()
    assert.equal(await creation.getByRole('textbox', { name: /^题目/ }).inputValue(), CANDY_PROMPT)
    assert.equal(await creation.getByRole('textbox', { name: /^参考答案/ }).inputValue(), CANDY_REFERENCE_ANSWER)
    assert.equal(await creation.getByRole('textbox', { name: /^判题提示词/ }).inputValue(), DEFAULT_JUDGE_PROMPT)
    const accountPicker = creation.getByRole('group', { name: /^被测账号/ })
    await accountPicker.getByRole('checkbox', { name: 'fixture-quality-account@example.test', exact: true }).check()
    await creation.getByText('fixture groups unavailable', { exact: true }).waitFor()
    failGroups = false
    await creation.getByRole('button', { name: '重试加载判题账号分组', exact: true }).click()
    await creation.getByRole('radio', { name: '独立判题分组', exact: true }).waitFor()
    const originalGroupRequests = groupRequests
    await accountPicker.getByRole('button', { name: '加载更多被测账号', exact: true }).click()
    await accountPicker.getByRole('checkbox', { name: 'sample-60@example.test', exact: true }).check()
    const search = accountPicker.getByRole('textbox', { name: '搜索被测账号', exact: true })
    const slowSearch = page.waitForRequest(request => request.url().includes('/accounts?') && new URL(request.url()).searchParams.get('search') === 'sample-01')
    await search.fill('sample-01')
    await slowSearch
    await search.fill('sample-02')
    await accountPicker.getByRole('checkbox', { name: 'sample-02@example.test', exact: true }).waitFor()
    assert.equal(await accountPicker.getByRole('checkbox').count(), 1)
    assert.equal(await accountPicker.getByRole('checkbox', { name: 'sample-01@example.test', exact: true }).count(), 0)
    await accountPicker.getByText('已选 2 项', { exact: true }).waitFor()
    await search.fill('no-such-account')
    await accountPicker.getByText('没有匹配结果', { exact: true }).waitFor()
    await search.fill('')
    await accountPicker.getByRole('checkbox', { name: 'fixture-quality-account@example.test', exact: true }).check()
    assert.equal(groupRequests, originalGroupRequests)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      await accountPicker.scrollIntoViewIfNeeded()
      assert.ok(await creation.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      const list = accountPicker.locator('[aria-label="被测账号列表"]')
      assert.ok(await list.evaluate(element => element.scrollHeight > element.clientHeight && element.clientHeight <= 210))
      await page.screenshot({ path: `${output}/quality-create-${width}.png`, fullPage: true, animations: 'disabled' })
    }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await creation.getByRole('combobox', { name: /^检测模型/ }).fill('fixture-create-model')
    await creation.getByRole('textbox', { name: /^题目/ }).fill('question')
    await creation.getByRole('textbox', { name: /^参考答案/ }).fill('answer')
    await creation.getByRole('radio', { name: '独立判题分组', exact: true }).check()
    await creation.getByRole('combobox', { name: /^判题模型/ }).fill('fixture-judge')
    await creation.getByRole('combobox', { name: '推理强度', exact: true }).click()
    await page.getByRole('option', { name: /^high（/ }).click()
    assert.equal(await creation.getByRole('spinbutton', { name: '检测频率', exact: true }).inputValue(), '120')
    await creation.getByRole('spinbutton', { name: '检测频率', exact: true }).fill('90')
    await creation.getByRole('combobox', { name: '处理方式', exact: true }).click()
    await page.getByRole('option', { name: '移出指定分组', exact: true }).click()
    assert.equal(await creation.getByRole('spinbutton', { name: '连续异常阈值', exact: true }).inputValue(), '1')
    await creation.getByRole('spinbutton', { name: '连续异常阈值', exact: true }).fill('4')
    await creation.getByRole('group', { name: /^处置分组/ }).getByRole('checkbox', { name: '独立判题分组', exact: true }).check()
    await creation.getByRole('combobox', { name: '后续恢复执行动作', exact: true }).click()
    await page.getByRole('option', { name: '应用账号模板', exact: true }).click()
    await creation.getByRole('combobox', { name: '恢复账号模板', exact: true }).click()
    await page.getByRole('option', { name: recoveryTemplate.config.name, exact: true }).click()
    failCreationAccount = 'sample-60'
    await creation.getByRole('button', { name: '保存', exact: true }).click()
    await creation.getByText(/1 项未保存；成功项已保留/).waitFor()
    assert.equal(rules.length, 1)
    await accountPicker.getByText('已选 1 项', { exact: true }).waitFor()
    failCreationAccount = ''
    await creation.getByRole('button', { name: '保存', exact: true }).click()
    await creation.waitFor({ state: 'hidden' })
    assert.equal(rules.length, 2)
    assert.equal(rules[1].config.accountId, 'sample-60')
    assert.equal(rules[1].config.failureAction, 'remove_groups')
    assert.equal(rules[1].config.failureThreshold, 4)
    assert.deepEqual(rules[1].config.failureGroupIds, ['quality-group'])
    assert.equal(rules[1].config.recoveryAction, 'apply_account_template')
    assert.equal(rules[1].config.recoveryTemplate.id, recoveryTemplate.id)
    assert.equal(rules[0].config.accountId, config.accountId)
    assert.equal(rules[0].config.reasoningEffort, 'high')
    assert.equal(rules[0].config.intervalSeconds, 90)
    failAccounts = true
    await page.getByRole('button', { name: '新建规则', exact: true }).click()
    await chooseAnswer()
    await creation.getByText('fixture accounts unavailable', { exact: true }).waitFor()
    await creation.getByRole('radio', { name: '独立判题分组', exact: true }).check()
    failAccounts = false
    await creation.getByRole('button', { name: '重试加载被测账号', exact: true }).click()
    await accountPicker.getByRole('checkbox', { name: 'fixture-quality-account@example.test', exact: true }).waitFor()
    assert.equal(await search.inputValue(), '')
    await creation.getByRole('button', { name: '取消', exact: true }).click()
    await page.getByRole('button', { name: '新建规则', exact: true }).click()
    await chooseAnswer()
    await creation.getByRole('textbox', { name: /^题目/ }).fill('Preserved question')
    await creation.getByRole('combobox', { name: /^检测模式/ }).click()
    await page.getByRole('option', { name: '状态探针', exact: true }).click()
    await creation.getByRole('combobox', { name: '后续恢复执行动作', exact: true }).waitFor()
    assert.equal(await creation.getByRole('textbox', { name: /^题目/ }).count(), 0)
    assert.equal(await creation.getByRole('combobox', { name: /^判题模型/ }).count(), 0)
    assert.equal(await creation.getByRole('spinbutton', { name: '每轮并行答题次数' }).count(), 0)
    await creation.getByRole('combobox', { name: /^检测模式/ }).click()
    await page.getByRole('option', { name: '题目检测', exact: true }).click()
    assert.equal(await creation.getByRole('textbox', { name: /^题目/ }).inputValue(), 'Preserved question')
    await creation.getByRole('combobox', { name: /^检测模式/ }).click()
    await page.getByRole('option', { name: '状态探针', exact: true }).click()
    await accountPicker.getByRole('checkbox', { name: 'sample-02@example.test', exact: true }).check()
    await creation.getByRole('combobox', { name: /^检测模型/ }).fill('fixture-model')
    await creation.getByRole('combobox', { name: '处理方式', exact: true }).click()
    assert.equal(await page.getByRole('option', { name: /^开启Excel模式/ }).count(), 0)
    await page.getByRole('option', { name: '应用账号模板', exact: true }).click()
    assert.equal(await creation.getByRole('button', { name: '保存', exact: true }).isDisabled(), true)
    await creation.getByRole('combobox', { name: '异常处置账号模板', exact: true }).click()
    await page.getByRole('option', { name: template.config.name, exact: true }).click()
    assert.equal(await creation.getByText('关闭Excel模式', { exact: true }).count(), 0)
    await creation.getByRole('combobox', { name: '后续恢复执行动作', exact: true }).click()
    await page.getByRole('option', { name: '应用账号模板', exact: true }).click()
    await creation.getByRole('combobox', { name: '恢复账号模板', exact: true }).click()
    assert.equal(await page.getByRole('option', { name: template.config.name, exact: true }).count(), 0)
    await page.getByRole('option', { name: recoveryTemplate.config.name, exact: true }).click()
    assert.equal(await creation.getByRole('spinbutton', { name: '连续异常阈值', exact: true }).inputValue(), '2')
    await creation.getByRole('spinbutton', { name: '连续异常阈值', exact: true }).fill('3')
    assert.equal(await creation.getByRole('checkbox', { name: '原生通道恢复正常后自动关闭 Excel', exact: true }).count(), 0)
    assert.equal(await creation.getByRole('spinbutton', { name: '连续正常阈值', exact: true }).count(), 0)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      assert.ok(await creation.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      await page.screenshot({ path: `${output}/quality-probe-editor-${width}.png`, fullPage: true, animations: 'disabled' })
      await creation.getByRole('spinbutton', { name: '连续异常阈值', exact: true }).scrollIntoViewIfNeeded()
      await page.screenshot({ path: `${output}/quality-threshold-${width}.png`, fullPage: true, animations: 'disabled' })
    }
    await creation.getByRole('button', { name: '保存', exact: true }).click()
    await creation.waitFor({ state: 'hidden' })
    assert.equal(rules[2].config.detectionMode, 'state_probe')
    assert.equal(rules[2].config.repetitions, 1)
    assert.equal(rules[2].config.failureAction, 'apply_account_template')
    assert.deepEqual(rules[2].config.failureTemplate, template)
    assert.equal(rules[2].config.recoveryAction, 'apply_account_template')
    assert.equal(rules[2].config.autoRestore, false)
    assert.equal('disableExcelOnNativeRecovery' in rules[2].config, false)
    assert.equal(rules[2].config.excelFailureThreshold, 3)
    assert.equal('excelRecoveryThreshold' in rules[2].config, false)
    Object.assign(run, { config: rules[2].config, detectionMode: 'state_probe', status: 'incorrect', correct: 0, incorrect: 1, action: 'template_applied_probe_paused' })
    rules[2].config.enabled = false
    rules[2].lastAction = 'template_applied_probe_paused'
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.getByText('已应用账号模板并暂停状态探针', { exact: true }).waitFor()
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      await page.getByRole('button', { name: '查看结果', exact: true }).click()
      const drawer = page.getByRole('dialog', { name: '检测详情' })
      await drawer.getByText('本轮处置模板：账号异常处置（版本 2）', { exact: true }).waitFor()
      await drawer.getByText('票据已变化', { exact: true }).waitFor()
      assert.equal(await drawer.getByText('智商异常', { exact: true }).count(), 2)
      assert.ok(await drawer.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      await page.screenshot({ path: `${output}/quality-probe-result-${width}.png`, fullPage: true, animations: 'disabled' })
      await drawer.getByRole('button', { name: '关闭', exact: true }).click()
    }
    const originalRun = { ...run }
    overloadDetail = true
    for (const detectionMode of ['answer', 'state_probe']) {
      for (const status of ['overloaded', 'incorrect']) {
        Object.assign(run, {
          detectionMode,
          status,
          correct: 0,
          incorrect: 0,
          requestErrors: 1,
          action: status === 'incorrect' ? 'template_applied' : null,
        })
        await page.getByRole('button', { name: '刷新', exact: true }).click()
        await page.getByRole('button', { name: '查看结果', exact: true }).click()
        const drawer = page.getByRole('dialog', { name: '检测详情' })
        const label = status === 'overloaded' ? '上游过载（待确认）' : detectionMode === 'state_probe' ? '智商异常' : '检测异常'
        await drawer.getByText(label, { exact: true }).waitFor()
        await drawer.getByText('上游服务器过载', { exact: true }).waitFor()
        await drawer.getByText('上游服务器过载，纳入连续异常判定', { exact: true }).waitFor()
        for (const width of [1440, 390, 320]) {
          await page.setViewportSize({ width, height: 1000 })
          assert.ok(await drawer.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
          await page.screenshot({ path: `${output}/quality-overload-${detectionMode}-${status}-${width}.png`, fullPage: true, animations: 'disabled' })
        }
        await drawer.getByRole('button', { name: '关闭', exact: true }).click()
      }
    }
    Object.assign(run, originalRun)
    overloadDetail = false
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('button', { name: '切换浅色模式', exact: true }).click()
    await page.getByRole('checkbox', { name: '选择规则 fixture-quality-account@example.test', exact: true }).locator('..').click()
    assert.equal(await page.getByRole('checkbox', { name: '选择规则 fixture-quality-account@example.test', exact: true }).isChecked(), true)
    await page.getByRole('textbox', { name: '筛选规则', exact: true }).fill('sample-60')
    await page.getByRole('checkbox', { name: '全选搜索结果', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '批量编辑（2）', exact: true }).waitFor()
    await page.getByRole('textbox', { name: '筛选规则', exact: true }).fill('')
    await page.getByRole('button', { name: '批量编辑（2）', exact: true }).click()
    const bulk = page.getByRole('dialog', { name: '批量编辑检测规则', exact: true })
    await bulk.waitFor()
    assert.equal(await bulk.locator('input[type=checkbox]:checked').count(), 0)
    assert.equal(await bulk.getByRole('button', { name: '保存所选字段', exact: true }).isDisabled(), true)
    await bulk.getByRole('checkbox', { name: '修改检测频率', exact: true }).locator('..').click()
    assert.equal(await bulk.getByRole('spinbutton', { name: '异常后的检测频率', exact: true }).count(), 0)
    await bulk.getByRole('spinbutton', { name: '检测频率', exact: true }).fill('75')
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      assert.ok(await bulk.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      const saveBox = await bulk.getByRole('button', { name: '保存所选字段', exact: true }).boundingBox()
      assert.ok(saveBox && saveBox.x >= 0 && saveBox.x + saveBox.width <= width + 1 && saveBox.y + saveBox.height <= 1000)
      await page.screenshot({ path: `${output}/quality-bulk-${width}.png`, fullPage: true, animations: 'disabled' })
    }
    const beforeBulk = editRequests.length
    rules[0].config.exceptionIntervalSeconds = 45
    rules[1].config.exceptionIntervalSeconds = 90
    failRules = true
    await bulk.getByRole('button', { name: '保存所选字段', exact: true }).click()
    await bulk.getByRole('alert').getByText('fixture rules unavailable', { exact: true }).waitFor()
    assert.equal(editRequests.length, beforeBulk)
    failRules = false
    rules[1].revision++
    rules[1].config.judgePrompt = 'Changed after the bulk dialog opened'
    failEditId = rules[1].id
    await bulk.getByRole('button', { name: '保存所选字段', exact: true }).dblclick()
    await bulk.getByRole('button', { name: '重试未完成项', exact: true }).waitFor()
    assert.equal(editRequests.length, beforeBulk + 2)
    assert.equal(rules[0].config.intervalSeconds, 75)
    assert.equal(rules[1].config.intervalSeconds, 90)
    assert.equal(editRequests.at(-1).config.judgePrompt, 'Changed after the bulk dialog opened')
    failEditId = ''
    await bulk.getByRole('button', { name: '重试未完成项', exact: true }).click()
    await bulk.getByText(/待处理 0 条/).waitFor()
    assert.equal(editRequests.length, beforeBulk + 3)
    assert.equal(editRequests.at(-1).id, rules[1].id)
    assert.equal(rules[1].config.intervalSeconds, 75)
    assert.equal(rules[0].config.exceptionIntervalSeconds, 45)
    assert.equal(rules[1].config.exceptionIntervalSeconds, 90)
    assert.equal(rules[1].config.failureAction, 'remove_groups')
    assert.equal(rules[1].config.recoveryAction, 'apply_account_template')
    assert.equal(rules[1].config.recoveryTemplate.id, recoveryTemplate.id)
    assert.equal(rules[2].config.excelFailureThreshold, 3)
    await bulk.getByRole('button', { name: '关闭', exact: true }).last().click()
    await page.getByRole('checkbox', { name: '选择规则 sample-02@example.test', exact: true }).locator('..').click()
    await page.getByRole('button', { name: '批量编辑（1）', exact: true }).click()
    assert.equal(await bulk.locator('input[type=checkbox]:checked').count(), 0)
    await bulk.getByRole('checkbox', { name: '修改异常后的检测频率', exact: true }).locator('..').click()
    assert.equal(await bulk.getByRole('spinbutton', { name: '异常后的检测频率', exact: true }).count(), 1)
    assert.equal(await bulk.getByRole('spinbutton', { name: '检测频率', exact: true }).count(), 0)
    await bulk.getByRole('spinbutton', { name: '异常后的检测频率', exact: true }).fill('37')
    const previousNormalInterval = rules[2].config.intervalSeconds
    await bulk.getByRole('checkbox', { name: '修改连续异常多少轮后执行处置', exact: true }).locator('..').click()
    await bulk.getByRole('spinbutton', { name: '连续异常多少轮后执行处置', exact: true }).fill('5')
    await bulk.getByRole('checkbox', { name: '修改后续恢复执行动作', exact: true }).locator('..').click()
    await bulk.getByRole('combobox', { name: '后续恢复执行动作', exact: true }).click()
    await page.getByRole('option', { name: '应用账号模板', exact: true }).click()
    await bulk.getByRole('combobox', { name: '恢复账号模板', exact: true }).click()
    await page.getByRole('option', { name: recoveryTemplate.config.name, exact: true }).click()
    await bulk.getByRole('checkbox', { name: '修改异常处置账号模板（仅应用模板规则）', exact: true }).locator('..').click()
    await bulk.getByRole('combobox', { name: '异常处置账号模板', exact: true }).click()
    await page.getByRole('option', { name: template.config.name, exact: true }).click()
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 1000 })
      await bulk.getByRole('spinbutton', { name: '连续异常多少轮后执行处置', exact: true }).scrollIntoViewIfNeeded()
      assert.ok(await bulk.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
      await page.screenshot({ path: `${output}/quality-bulk-threshold-${width}.png`, fullPage: true, animations: 'disabled' })
    }
    await bulk.getByRole('button', { name: '保存所选字段', exact: true }).click()
    await bulk.getByText(/待处理 0 条/).waitFor()
    assert.equal(rules[2].config.excelFailureThreshold, 5)
    assert.equal(rules[2].config.exceptionIntervalSeconds, 37)
    assert.equal(rules[2].config.intervalSeconds, previousNormalInterval)
    assert.equal('excelRecoveryThreshold' in rules[2].config, false)
    assert.equal(rules[2].config.recoveryAction, 'apply_account_template')
    assert.equal(rules[2].config.autoRestore, false)
    assert.equal(rules[2].config.enabled, false)
    assert.deepEqual(rules[2].config.failureTemplate, template)
    await bulk.getByRole('button', { name: '关闭', exact: true }).last().click()
    // A live template reference adopts the current revision without reselection.
    template.revision++
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.locator('.quality-rule').filter({ hasText: 'sample-02@example.test' }).getByRole('button', { name: '编辑规则', exact: true }).click()
    await editor.getByRole('combobox', { name: '异常处置账号模板', exact: true }).waitFor()
    assert.equal(await editor.getByText('所选模板已修改或删除，请重新选择并确认配置。', { exact: true }).count(), 0)
    assert.equal(rules[2].config.failureTemplate.revision, 2)
    await editor.getByRole('combobox', { name: '异常处置账号模板', exact: true }).click()
    await page.keyboard.press('Escape')
    await editor.getByRole('button', { name: '保存', exact: true }).click()
    await editor.waitFor({ state: 'hidden' })
    assert.equal(rules[2].config.failureTemplate.revision, 3)
    // A migrated retired rule remains editable as a record-only rule.
    rules[2].config.failureAction = 'none'
    delete rules[2].config.failureTemplate
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.locator('.quality-rule').filter({ hasText: 'sample-02@example.test' }).getByRole('button', { name: '编辑规则', exact: true }).click()
    await editor.getByRole('combobox', { name: '处理方式', exact: true }).click()
    assert.equal(await page.getByRole('option', { name: /开启Excel模式/ }).count(), 0)
    await page.getByRole('option', { name: '仅记录结果', exact: true }).click()
    await editor.getByRole('button', { name: '保存', exact: true }).click()
    await editor.waitFor({ state: 'hidden' })
    assert.equal(rules[2].config.failureAction, 'none')
    // Long account/history lists scroll independently within the desktop panels.
    rules = Array.from({ length: 50 }, (_, index) => ({ ...rules[0], id: `scroll-rule-${index}` }))
    historyRows = Array.from({ length: 100 }, (_, index) => ({ ...run, id: `scroll-run-${index}` }))
    await page.getByRole('button', { name: '刷新', exact: true }).click()
    await page.locator('.quality-rule').first().waitFor()
    await page.waitForFunction(() => document.querySelectorAll('.quality-run-panel tbody tr').length === 100)
    const list = page.locator('.quality-rule-list')
    const records = page.locator('.quality-run-panel')
    await list.scrollIntoViewIfNeeded()
    const bounds = await page.locator('.quality-monitor-panels').boundingBox()
    assert.ok(bounds && bounds.height <= 701)
    for (const panel of [list, records]) {
      assert.ok(await panel.evaluate(element => element.scrollHeight > element.clientHeight))
    }
    const listBox = await list.boundingBox()
    assert.ok(listBox)
    await page.mouse.move(listBox.x + 40, listBox.y + 40)
    await page.mouse.wheel(0, 500)
    await page.waitForFunction(() => document.querySelector('.quality-rule-list').scrollTop > 0)
    assert.equal(await records.evaluate(element => element.scrollTop), 0)
    // Native wheel animation may still be moving after the first scroll event.
    await list.evaluate(element => new Promise((resolve) => {
      let previous = element.scrollTop
      let stable = 0
      const frame = () => {
        stable = element.scrollTop === previous ? stable + 1 : 0
        previous = element.scrollTop
        if (stable >= 6)
          resolve()
        else
          requestAnimationFrame(frame)
      }
      requestAnimationFrame(frame)
    }))
    const leftScroll = await list.evaluate(element => element.scrollTop)
    const recordBox = await records.boundingBox()
    assert.ok(recordBox)
    await page.mouse.move(recordBox.x + 60, recordBox.y + 40)
    await page.mouse.wheel(0, 500)
    await page.waitForFunction(() => document.querySelector('.quality-run-panel').scrollTop > 0)
    assert.equal(await list.evaluate(element => element.scrollTop), leftScroll)
    await page.screenshot({ path: `${output}/quality-independent-scroll.png`, fullPage: true, animations: 'disabled' })
    assert.deepEqual(errors, [])
    process.stdout.write('Quality UI: legacy rules, probe modes, thresholds, selective bulk edits, refresh failure, partial retry, catalogs, schedules and 1440/390/320px layouts passed.\n')
  }
  finally {
    await browser?.close()
    if (server.exitCode === null) {
      const stopped = new Promise(resolve => server.once('exit', resolve))
      server.kill('SIGTERM')
      await stopped
    }
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
