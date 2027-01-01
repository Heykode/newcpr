import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { toc } from '@lobehub/icons-vue/es/toc'
import { createServer } from 'vite'

const root = fileURLToPath(new URL('../..', import.meta.url))
const entry = `
import { createApp, h, ref } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import UsageTable from '/src/views/usage/components/UsageRecordsTable.vue'
import UsageQueryFilters from '/src/views/usage/components/UsageQueryFilters.vue'
import { usageFilterParams } from '/src/views/usage/utils/filters'
import ForecastCapacity from '/src/views/accounts/components/AccountQuotaForecastModal/ForecastCapacity.vue'
import UpdateModal from '/src/layout/components/SystemUpdateModal/index.vue'
import { useSystemUpdateStore } from '/src/stores/modules/system-update.ts'
import { useThemeStore } from '/src/stores/modules/theme.ts'
import '@fontsource-variable/inter'
import '@fontsource-variable/jetbrains-mono'
import '/src/styles/index.css'
const pinia = createPinia()
const open = ref(false)
const observedTier = ref('ultrafast')
const filters = ref({})
const notes = 'Synthetic current note: ' + 'long note '.repeat(30)
const app = createApp({
  setup() {
    const store = useSystemUpdateStore(pinia)
    window.qa = { store, open, observedTier, filterParams: () => usageFilterParams(filters.value) }
    return () => h('main', { style: 'padding:16px;max-width:1100px;margin:auto' }, [
      h('h1', { style: 'font-size:20px;margin-bottom:16px' }, 'Stable update verification'),
      h(UsageQueryFilters, {
        errors: false, range: { startTime: '2026-09-01T00:00:00Z', endTime: '2026-09-02T00:00:00Z' },
        modelValue: filters.value, 'onUpdate:modelValue': value => filters.value = value
      }),
      h(UsageTable, { columns: [
        { key: 'accountEmail', label: 'Account', width: 240 },
        { key: 'model', label: 'Model', width: 200 },
        { key: 'clientApiKeyName', label: 'Key', width: 144 },
        { key: 'billing', label: 'Billing', width: 144 },
        { key: 'upstreamTransport', label: 'Transport', width: 100 },
        { key: 'errorMessage', label: 'Error', width: 160 }
      ], rows: [{
        id: 'synthetic-usage', accountEmail: 'synthetic@example.invalid',
        accountCustomName: notes, model: 'synthetic-model',
        clientApiKeyName: 'Synthetic Key ' + 'long name '.repeat(20),
        billing: { longContextBillingApplied: true, totalAmountDisplay: '$1.23',
          inputAmountDisplay:'$1.00',outputAmountDisplay:'$0.23',cacheReadAmountDisplay:'$0.00',
          cacheWriteAmountDisplay:'$0.00',inputPriceDisplay:'$2.00',outputPriceDisplay:'$4.00',
          cacheWritePriceDisplay:'$0.00',serviceTierDisplay:'Fast',multiplierDisplay:'1.00x',
          standardAmountDisplay:'$1.23' }
      }, {
        id: 'synthetic-unpriced', billing: null, serviceTier: observedTier.value,
        outcome: 'failed', errorOrigin: 'connection', errorMessage: 'Synthetic connection error',
      }, {
        id: 'synthetic-local', billing: null, upstreamTransport: 'local_tokenizer',
        costCoverage: { notBillable: 1, known: 0, partial: 0, unknown: 0 },
        outcome: 'succeeded', model: 'local-count'
      }] }),
      h('div', { style: 'max-width:480px;margin-top:20px' }, [
        h(ForecastCapacity, { forecast: {
          source: { usedPercent: 30, usedPercentDisplay: '30%', tokensDisplay: '3,000', usdDisplay: '$3.00' },
          estimatedTokensDisplay: '10,000', estimatedUsdDisplay: '$10.00',
          remainingTokensDisplay: '7,000', remainingUsdDisplay: '$7.00',
          targetDays: 7, extrapolated: false, lowSample: false
        } })
      ]),
      h(UpdateModal, { modelValue: open.value, 'onUpdate:modelValue': value => open.value = value })
    ])
  }
})
app.use(pinia).use(i18n)
await setLocale('zh-Hans')
useThemeStore(pinia).initializeTheme()
app.mount('#app')
`

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
    ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href
    : 'playwright')
  const server = await createServer({
    // Preload the virtual catalog's lazy dependencies before assertions start.
    optimizeDeps: { include: toc.map(({ id }) => `@lobehub/icons-vue/es/${id}/components/Mono`) },
    root,
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'stable-upstream-isolated-qa',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/stable-qa.js' ? '\0stable-qa' : undefined },
      load(id) { return id === '\0stable-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  const output = process.env.QA_OUTPUT_DIR
  if (output)
    await mkdir(output, { recursive: true })
  let browser
  try {
    browser = await chromium.launch({
      headless: true,
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}),
    })
    for (const viewport of [{ width: 1440, height: 1000 }, { width: 390, height: 844 }]) {
      const page = await browser.newPage({ viewport })
      await page.emulateMedia({ reducedMotion: 'reduce' })
      const errors = []
      const unexpected = []
      const writes = []
      let completed = false
      let previousFailure = false
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', async (route) => {
        const request = route.request()
        const url = new URL(request.url())
        if (url.origin !== base) {
          unexpected.push(url.origin)
          return route.abort()
        }
        if (url.pathname === '/stable-qa') {
          return route.fulfill({
            contentType: 'text/html',
            body: '<!doctype html><html lang="en" data-theme="light"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/stable-qa.js"></script></html>',
          })
        }
        const path = url.pathname.replace(/^\/dev(?=\/api\/)/, '')
        if (!path.startsWith('/api/'))
          return route.continue()
        if (request.method() !== 'GET')
          writes.push(`${request.method()} ${path}`)
        if (path.endsWith('/events'))
          return route.fulfill({ contentType: 'text/event-stream', body: ': connected\n\n' })
        let body
        if (path.endsWith('/status')) {
          body = {
            currentVersion: completed ? '3.2.0' : '3.1.0',
            needRestart: completed && !previousFailure,
            operation: previousFailure
              ? { operationId: 'previous', kind: 'update', status: 'failed', targetVersion: '3.2.0', finishedAt: '2026-10-05T00:00:00Z', error: 'Previous migration failure' }
              : { operationId: 'synthetic-update', kind: 'update', status: completed ? 'succeeded' : 'running' },
          }
        }
        else if (path.endsWith('/detail')) {
          body = {
            currentVersion: '3.1.0',
            policy: { channel: 'stable', availableChannels: ['stable'] },
            latestVersion: '3.2.0',
            hasUpdate: true,
            buildType: 'release',
            updateSupported: true,
            deploymentMode: 'binary',
            notes: '# Synthetic release\n\nStable compatibility fixes.',
          }
        }
        else if (path.endsWith('/version')) {
          body = { version: '3.1.0', latestVersion: '3.2.0', hasUpdate: true, updateChannel: 'stable', deploymentMode: 'binary' }
        }
        else {
          unexpected.push(path)
          return route.abort()
        }
        return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) })
      })
      await page.goto(`${base}/stable-qa`)
      const note = page.getByRole('button', { name: /^Synthetic current note:/ })
      await note.waitFor()
      assert.equal(await note.evaluate(element => element.scrollWidth > element.clientWidth), true)
      const keyName = page.getByText(/^Synthetic Key /)
      await keyName.waitFor()
      assert.equal(await keyName.evaluate(element => element.scrollWidth > element.clientWidth), true)
      const billing = page.getByRole('button', { name: '查看长上下文计费明细' })
      assert.equal(await billing.count(), 1)
      assert.equal(await page.getByRole('button', { name: 'Fast 模式', exact: true }).locator('svg').count(), 1)
      const unpriced = page.getByRole('row').filter({ hasText: 'Synthetic connection error' })
      assert.equal(await unpriced.getByRole('button', { name: 'Ultrafast 模式' }).locator('svg').count(), 2)
      assert.equal(await unpriced.getByRole('button', { name: /费用明细|计费明细/ }).count(), 0)
      const origin = unpriced.getByRole('button', { name: '连接发生错误，现有记录无法确定由哪一方引起' })
      assert.equal(await origin.evaluate(el => getComputedStyle(el).backgroundColor), 'rgba(0, 0, 0, 0)')
      await page.evaluate(() => {
        window.qa.observedTier.value = 'priority'
      })
      assert.equal(await unpriced.getByRole('button', { name: 'Fast 模式', exact: true }).locator('svg').count(), 1)
      assert.match(await billing.getAttribute('class'), /warning/)
      await billing.hover()
      const billingTitle = page.getByText('长上下文计费明细', { exact: true })
      await billingTitle.waitFor()
      const billingBounds = await billingTitle.boundingBox()
      assert.ok(billingBounds.x >= 0 && billingBounds.x + billingBounds.width <= viewport.width)
      await page.mouse.move(0, 0)
      assert.equal(await page.getByText('本周期预计总量', { exact: true }).count(), 1)
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
      if (output)
        await page.screenshot({ path: join(output, `usage-forecast-${viewport.width}.png`), fullPage: true, animations: 'disabled' })
      const local = page.getByRole('row').filter({ hasText: 'local-count' })
      assert.equal(await local.getByText('不计费', { exact: true }).count(), 1)
      assert.equal(await local.getByText('本地计数', { exact: true }).count(), 1)
      assert.equal(await unpriced.getByText('不计费', { exact: true }).count(), 0)
      await page.getByRole('button', { name: '更多筛选' }).click()
      await page.locator('button[aria-label="客户端传输"]').click()
      await page.getByRole('option', { name: 'WebSocket' }).waitFor()
      assert.equal(await page.getByRole('option', { name: '本地计数' }).count(), 0)
      await page.keyboard.press('Escape')
      await page.locator('button[aria-label="上游传输"]').click()
      await page.getByRole('option', { name: '本地计数' }).click()
      assert.deepEqual(await page.evaluate(() => window.qa.filterParams()), { upstreamTransport: 'local_tokenizer' })
      await page.getByText('上游传输：本地计数', { exact: true }).waitFor()
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
      if (output)
        await page.screenshot({ path: join(output, `local-count-${viewport.width}.png`), fullPage: true, animations: 'disabled' })
      await page.getByRole('button', { name: '清除上游传输条件' }).click()
      assert.deepEqual(await page.evaluate(() => window.qa.filterParams()), {})
      await page.getByRole('button', { name: '更多筛选' }).click()
      await page.evaluate(() => {
        window.qa.open.value = true
      })
      const dialog = page.getByRole('dialog', { name: '系统更新', exact: true })
      await dialog.waitFor()
      await page.waitForFunction(() => window.qa.store.updating)
      assert.equal(await dialog.getByRole('button', { name: '更新中', exact: true }).isDisabled(), true)
      await dialog.getByRole('button', { name: '关闭', exact: true }).click()
      await dialog.waitFor({ state: 'detached' })
      completed = true
      await page.evaluate(() => {
        window.qa.open.value = true
      })
      await page.waitForFunction(() => window.qa.store.needRestart)
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      await page.waitForFunction(() => {
        const panel = document.querySelector('[role="dialog"]')
        return panel && getComputedStyle(panel.parentElement).opacity === '1'
      })
      const bounds = await dialog.boundingBox()
      assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= viewport.width)
      assert.ok(bounds.y >= 0 && bounds.y + bounds.height <= viewport.height)
      assert.equal(await dialog.getByText('Stable compatibility fixes.', { exact: true }).count(), 1)
      if (output)
        await page.screenshot({ path: join(output, `update-${viewport.width}.png`), fullPage: true, animations: 'disabled' })
      const message = `Migration conflict:\n${'runtime_settings_'.repeat(160)}`
      await page.evaluate((message) => {
        window.qa.store.updateError = message
      }, message)
      const badge = dialog.getByRole('button', { name: '异常', exact: true })
      await badge.waitFor()
      await badge.hover()
      const detail = page.getByRole('tooltip').filter({ hasText: 'Migration conflict:' })
      await detail.waitFor()
      const rect = await detail.boundingBox()
      assert.ok(rect.x >= 0 && rect.x + rect.width <= viewport.width + 1)
      assert.equal(await detail.locator('[tabindex="0"]').evaluate(el => el.scrollHeight > el.clientHeight && getComputedStyle(el).userSelect === 'text'), true)
      await page.keyboard.press('Escape')
      await detail.waitFor({ state: 'hidden' })
      await badge.press('Enter')
      await detail.waitFor()
      assert.equal(await badge.getAttribute('aria-expanded'), 'true')
      await page.keyboard.press('Escape')
      await detail.waitFor({ state: 'hidden' })
      await badge.click()
      await detail.waitFor()
      if (output)
        await page.screenshot({ path: join(output, `update-error-${viewport.width}.png`), animations: 'disabled' })
      await page.keyboard.press('Escape')
      await detail.waitFor({ state: 'hidden' })
      previousFailure = true
      await page.evaluate(() => window.qa.store.loadSystem(false))
      const previous = dialog.getByRole('button', { name: '上次操作失败' })
      await previous.click()
      const history = page.getByRole('tooltip').filter({ hasText: 'Previous migration failure' })
      await history.waitFor()
      assert.equal(await history.getByText('目标版本 v3.2.0').count(), 1)
      assert.equal(await history.locator('time').count(), 1)
      assert.equal(await badge.count(), 0)
      assert.deepEqual(writes, [], 'reopening must never submit an update or restart')
      assert.deepEqual(unexpected, [], 'all data must stay in synthetic fixtures')
      assert.deepEqual(errors, [])
      await page.close()
    }
    process.stdout.write('Desktop/mobile notes, cycle forecast and update reopen verification passed.\n')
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
