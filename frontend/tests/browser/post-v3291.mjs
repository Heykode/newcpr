import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const root = fileURLToPath(new URL('../..', import.meta.url))
const entry = `
import { createApp, h, ref } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import Concurrency from '/src/views/accounts/components/AccountConcurrencyModal.vue'
import Detail from '/src/views/usage/components/UsageDetailModal.vue'
import Diagnostics from '/src/views/usage/components/RequestDiagnosticsPanel.vue'
import Records from '/src/views/usage/components/UsageRecordsTable.vue'
import { useThemeStore } from '/src/stores/modules/theme.ts'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const mode = ref('table'), open = ref(false), detail = ref(null)
const pinia = createPinia()
window.qa = { mode, open, detail }
const app = createApp({ setup: () => () => h('main', { style: 'padding:12px' }, [
  mode.value === 'table' ? h(Records, {
    columns: [{key:'outcome', label:'状态', kind:'custom'}, {key:'errorMessage',label:'最终错误',kind:'custom'}],
    rows: [{id:'a',outcome:'failed',errorMessage:'Final failure summary'}, {id:'b',outcome:'succeeded',errorMessage:'Earlier failure must stay hidden'}, {id:'c',outcome:'incomplete',errorCode:'incomplete_code'}],
  }) : null,
  mode.value === 'error' ? h(Detail, { ref:detail }) : null,
  mode.value === 'diagnostics' ? h(Diagnostics, { requestId:'fail' }) : null,
  mode.value === 'concurrency' ? h(Concurrency, {accountId:'acct_synthetic', modelValue:open.value,'onUpdate:modelValue':v=>open.value=v}) : null,
]) }).use(pinia).use(i18n)
useThemeStore(pinia).initializeTheme()
app.mount('#app')
`

async function main() {
  const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
    name: 'post-v3291-qa',
    configResolved(config) { config.server.proxy = {} },
    resolveId(id) { return id === '/post-qa.js' ? '\0post-qa' : undefined },
    load(id) { return id === '\0post-qa' ? entry : undefined },
  }] })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  const output = process.env.QA_OUTPUT_DIR
  if (output)
    await mkdir(output, { recursive: true })
  let browser
  try {
    browser = await chromium.launch({ headless: true })
    for (const width of [1440, 390, 320]) {
      const page = await browser.newPage({ viewport: { width, height: 900 } })
      const errors = []
      const calls = []
      const captures = []
      const downloads = []
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', async (route) => {
        const url = new URL(route.request().url())
        assert.equal(url.origin, base)
        if (url.pathname === '/qa')
          return route.fulfill({ contentType: 'text/html', body: '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/post-qa.js"></script></html>' })
        const path = url.pathname.replace(/^\/dev\/api\//, '/api/')
        if (!path.startsWith('/api/'))
          return route.continue()
        calls.push(path)
        let data
        if (path === '/api/admin/queues') {
          assert.equal(route.request().method(), 'POST')
          assert.deepEqual(route.request().postDataJSON(), { accountIds: ['acct_synthetic'] })
          data = { accounts: [{ accountId: 'acct_synthetic', ordinary: { waiting: 0, inFlight: 101 }, reserved: { waiting: 4, inFlight: 2 } }], clientKeys: [] }
        }
        else if (path === '/api/admin/accounts/concurrency') {
          assert.equal(url.searchParams.get('accountId'), 'acct_synthetic')
          const pageNumber = Number(url.searchParams.get('page'))
          const ids = pageNumber === 1 ? Array.from({ length: 100 }, (_, i) => i) : [99, 100]
          data = { page: pageNumber, pageSize: 100, total: 101, items: ids.map(id => ({ leaseId: `lease-${id}`, expiresAtMs: Date.now() + 30000, detail: { requestId: `request-${id}`, clientKeyId: 'public-key-id', model: 'test-model', startedAtMs: Date.now() } })) }
        }
        else if (path === '/api/admin/usage/records/detail') {
          const id = url.searchParams.get('id')
          const verified = id !== 'legacy' && id !== 'candidate'
          const failure = { id: verified ? 'fail' : 'legacy', logicalOutcome: 'failed' }
          const recovery = { id: verified ? 'recovery' : 'candidate', logicalOutcome: 'succeeded', inputTokens: 100, cachedInputTokens: 80, uncachedInputTokens: 20 }
          const isRecovery = id === recovery.id
          data = {
            id,
            requestId: id,
            recovered: id === 'legacy' || id === 'fail',
            logicalOutcome: isRecovery ? 'succeeded' : 'failed',
            message: 'Synthetic final failure',
            accountName: 'Synthetic account',
            route: '/v1/responses',
            requestedModel: 'test-model',
            upstreamModel: 'test-model',
            clientTransport: 'http_sse',
            upstreamTransport: 'websocket',
            statusCode: 502,
            clientStatusCode: 502,
            upstreamStatusCode: 429,
            createdAtDisplay: '2026-10-18 12:00',
            latencyMsDisplay: '2 秒',
            firstTokenLatencyMsDisplay: '1 秒',
            attemptCount: 1,
            tokenDetails: {},
            costs: [],
            metadata: {},
            costCoverage: {},
            trace: null,
            attempts: [],
            attemptsComplete: false,
            relatedRequests: id === 'failed-request'
              ? []
              : [{
                  requestId: isRecovery ? failure.id : recovery.id,
                  relation: isRecovery ? 'recovers' : 'recovered_by',
                  outcome: isRecovery ? 'failed' : 'succeeded',
                }],
            replay: id === 'failed-request' ? null : { verified, failure, recovery, first: verified ? recovery : null, history: verified ? 'equal' : null, accountChanged: true },
          }
        }
        else if (path === '/api/admin/request-captures/by-request') {
          captures.push(url.searchParams.get('requestId'))
          data = []
        }
        else if (path === '/api/admin/usage/diagnostics/export') {
          downloads.push(url.searchParams.get('requestId'))
          return route.fulfill({ contentType: 'application/zip', body: 'synthetic' })
        }
        else {
          throw new Error(`Unexpected API request: ${path}`)
        }
        return route.fulfill({ json: { code: 200, message: 'ok', data } })
      })
      await page.goto(`${base}/qa`)
      await page.getByText('Final failure summary', { exact: true }).waitFor()
      await page.getByText('incomplete_code', { exact: true }).waitFor()
      assert.equal(await page.getByText('Earlier failure must stay hidden', { exact: true }).count(), 0)
      assert.equal(calls.length, 0, 'list never fetches diagnostic material')
      await page.evaluate(() => {
        window.qa.mode.value = 'error'
      })
      await page.waitForTimeout(100)
      assert.equal(calls.length, 0, 'closed error dialog must not fetch diagnostics')
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--app-titlebar-inset', '48px')
        window.qa.detail.value.open({ id: 'failed-request', outcome: 'failed' })
      })
      await page.getByRole('dialog', { name: '错误详情', exact: true }).waitFor()
      await page.getByText('Synthetic final failure', { exact: true }).waitFor()
      await page.getByText('尝试记录可能不完整', { exact: true }).waitFor()
      const header = page.locator('.cp-modal-header')
      await header.hover()
      await page.mouse.down()
      await page.mouse.move(width / 2, 0, { steps: 5 })
      await page.mouse.up()
      assert.ok((await header.boundingBox()).y >= 48)
      if (output)
        await page.screenshot({ path: join(output, `error-${width}.png`), fullPage: true })
      await page.getByRole('button', { name: '完整详情', exact: true }).click()
      await page.getByRole('dialog', { name: '使用记录详情', exact: true }).waitFor()
      const reads = () => calls.filter(path => path === '/api/admin/usage/records/detail').length
      const panel = page.locator('section[aria-label="请求诊断"]')
      const related = name => panel.getByRole('button', { name })
      async function checkSelection(id, tab) {
        await panel.getByText(id, { exact: true }).waitFor()
        await panel.getByText('暂无详细采集材料', { exact: false }).waitFor()
        assert.equal(await page.getByRole('radio', { name: tab, exact: true }).isChecked(), true)
        assert.equal(await page.locator('dt').filter({ hasText: /^请求 ID$/ }).locator('..').locator('dd').first().textContent(), id)
        assert.equal(captures.at(-1), id)
        assert.equal(await panel.getByText('当前页面没有错误摘要', { exact: false }).count(), 0)
        const [download] = await Promise.all([page.waitForEvent('download'), related('导出诊断包').click()])
        assert.equal(downloads.at(-1), id)
        assert.equal(download.suggestedFilename(), `diagnostics-${id}.zip`)
        assert.equal(await download.failure(), null)
      }
      assert.equal(reads(), 1)
      await page.evaluate(() => window.qa.detail.value.open({ id: 'fail', outcome: 'failed' }))
      await page.getByText('用量对比', { exact: true }).click()
      await page.getByText('首次重放', { exact: true }).waitFor()
      await related('查看恢复请求').click()
      await checkSelection('recovery', '恢复请求')
      await related('查看先前失败').click()
      await checkSelection('fail', '续写失败')
      await page.getByRole('radio', { name: '恢复请求' }).click()
      await panel.getByText('recovery', { exact: true }).waitFor()
      await page.getByRole('radio', { name: '续写失败' }).click()
      await page.getByText('Synthetic final failure', { exact: true }).waitFor()
      assert.equal(reads(), 3)
      await page.evaluate(() => window.qa.detail.value.open({ id: 'legacy', outcome: 'failed' }))
      await page.getByRole('radio', { name: '候选请求' }).waitFor()
      await page.getByText('未确认', { exact: true }).waitFor()
      assert.equal(await page.getByText('历史重放诊断').count(), 0)
      await page.getByRole('button', { name: '完整详情', exact: true }).click()
      await page.getByText('恢复状态', { exact: true }).waitFor()
      assert.equal(await page.getByText('未确认', { exact: true }).count(), 1)
      assert.equal(await page.getByText('已恢复', { exact: true }).count(), 0)
      await related('查看候选请求').click()
      await checkSelection('candidate', '候选请求')
      await related('查看先前失败').click()
      await checkSelection('legacy', '续写失败')
      const viewport = page.getByRole('dialog').locator('div[tabindex="0"].overflow-auto').first()
      const offset = await viewport.evaluate((el) => {
        el.scrollTop = 80
        return el.scrollTop
      })
      assert.ok(offset > 0)
      await page.getByRole('radio', { name: '候选请求' }).click()
      await panel.getByText('candidate', { exact: true }).waitFor()
      await page.getByRole('radio', { name: '续写失败' }).click()
      await page.getByText('未确认', { exact: true }).waitFor()
      assert.equal(await page.getByText('恢复状态', { exact: true }).count(), 1)
      assert.equal(await viewport.evaluate(el => el.scrollTop), offset)
      assert.equal(reads(), 5)
      await page.evaluate(() => window.qa.mode.value = 'diagnostics')
      await related('查看恢复请求').click()
      await panel.getByText('recovery', { exact: true }).waitFor()
      await related('返回本次请求').click()
      await panel.getByText('fail', { exact: true }).waitFor()
      await related('查看恢复请求').waitFor()
      assert.equal(reads(), 8)
      await page.evaluate(() => {
        window.qa.mode.value = 'concurrency'
        window.qa.open.value = true
      })
      await page.getByText('request-100').waitFor().catch(async () => {
        throw new Error(JSON.stringify({ body: await page.locator('body').textContent(), calls, errors }))
      })
      assert.equal(await page.locator('tbody tr').count(), 101)
      // Rows grow with the table; the modal owns the bounded scrolling area.
      const dialog = page.getByRole('dialog', { name: '账号实时并发' })
      await dialog.locator('[data-account-queue]').getByText('执行中 101').waitFor()
      await dialog.locator('[data-account-queue]').getByText('排队 0').waitFor()
      if (output)
        await page.screenshot({ path: join(output, `account-queue-${width}.png`), fullPage: true })
      const scrollArea = dialog.locator('div[tabindex="0"].overflow-auto').first()
      const lastRow = dialog.locator('tbody tr').last()
      assert.match(await lastRow.textContent(), /request-100/)
      assert.ok(await scrollArea.evaluate(el => el.scrollHeight > el.clientHeight && el.clientHeight < window.innerHeight))
      await lastRow.scrollIntoViewIfNeeded()
      const bounds = await scrollArea.boundingBox()
      const last = await lastRow.boundingBox()
      assert.ok(bounds.y >= 48 && bounds.y + bounds.height <= 900)
      assert.ok(last.y >= bounds.y - 1 && last.y + last.height <= bounds.y + bounds.height + 1)
      assert.ok(await scrollArea.evaluate(el => el.scrollTop > 0))
      if (output)
        await page.screenshot({ path: join(output, `post-concurrency-${width}.png`), fullPage: true })
      await dialog.getByText('Guardian 预留', { exact: true }).click()
      await dialog.locator('[data-account-queue]').getByText('排队 4').waitFor()
      await dialog.getByText('质量检测', { exact: true }).click()
      assert.doesNotMatch(await dialog.locator('[data-account-queue]').textContent(), /排队/)
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
      assert.deepEqual(errors, [])
      await page.close()
    }
    process.stdout.write('Error summary/detail, lazy diagnostics and scrolling concurrency passed at 1440/390/320px.\n')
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
