import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const root = fileURLToPath(new URL('../..', import.meta.url))
const entry = `
import { createApp, h, computed, ref } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import Pagination from '/src/components/base/BaseTable/BaseTablePagination.vue'
import SidebarNav from '/src/components/base/BaseSidebar/components/SidebarNav.vue'
import MetricCard from '/src/views/dashboard/components/MetricCard.vue'
import RequestTrendCard from '/src/views/dashboard/components/RequestTrendCard.vue'
import { usePagedQuery } from '/src/composables/usePagedQuery.ts'
import { dashboardSnapshotView } from '/src/views/dashboard/composables/useDashboard.ts'
import { useThemeStore } from '/src/stores/modules/theme.ts'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const pinia = createPinia()
createApp({ setup() {
  const pending = []
  const query = usePagedQuery({ initialPageSize:20, load:(params,options)=>new Promise((resolve,reject)=>pending.push({params,options,resolve,reject})) })
  const pagination = computed(()=>({currentPage:query.page.value,pageSize:query.pageSize.value,total:query.total.value}))
  const cards = { credentials:{total:'1',totalValue:1,available:'1',unavailable:'0'},traffic:{todayRequests:'5',todayRequestsValue:5,yesterdayRequestsValue:3,totalRequests:'8'},tokens:{todayTokens:'200',todayTokensValue:200,yesterdayTokensValue:100,totalTokens:'300',totalBillingAmountUsd:'$0.00'},cache:{todayHitRate:'--',todayHitRateValue:null,yesterdayHitRateValue:0.5} }
  const metrics = dashboardSnapshotView({cards,trend:{points:[]},usageRecords:[]}).metrics
  const summary = ['总耗时 P95', '首字 P95', '吞吐 P50'].map((label, index) => ({ label, value:['12,345 ms', '1,234 ms', '123.4 tok/s'][index], tone:'normal' }))
  const collapse = ref(false)
  const items = [{index:'first',label:'概览'},{index:'second',label:'用量记录'}]
  window.qa = {query,pending,collapse}
  void query.execute()
  return ()=>h('main',{style:'padding:12px;max-width:1100px;margin:auto'},[
    h('p',{'data-testid':'rows'},query.items.value.map(item=>item.label).join(',')),
    h('p',{'data-testid':'error'},query.error.value),
    h(Pagination,{pagination:pagination.value,loading:query.loading.value,onPageChange:page=>query.execute({page}),onPageSizeChange:pageSize=>query.execute({page:1,pageSize})}),
    h('div',{'data-testid':'metrics',style:'display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr));gap:12px'},metrics.map(metric=>h(MetricCard,{metric}))),
    h('div',{style:'width:220px;height:120px'},[h(SidebarNav,{items,collapse:collapse.value,defaultActive:'first',defaultOpeneds:[],navigationLabel:'测试导航'})]),
    h(RequestTrendCard, {kind:'latency',points:[],summary}),
  ])
}}).use(pinia).use(i18n).mount('#app')
useThemeStore(pinia).initializeTheme()
`

async function main() {
  const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
    name: 'v3292-fixture',
    configResolved(config) { config.server.proxy = {} },
    resolveId(id) { return id === '/followup-qa.js' ? '\0followup-qa' : undefined },
    load(id) { return id === '\0followup-qa' ? entry : undefined },
  }] })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  let browser
  try {
    browser = await chromium.launch({ headless: true })
    await mkdir(process.env.QA_OUTPUT_DIR, { recursive: true })
    for (const width of [1440, 390, 320]) {
      const page = await browser.newPage({ viewport: { width, height: 900 } })
      const errors = []
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', (route) => {
        const url = new URL(route.request().url())
        assert.equal(url.origin, base)
        if (url.pathname === '/qa')
          return route.fulfill({ contentType: 'text/html', body: '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/followup-qa.js"></script></html>' })
        return route.continue()
      })
      await page.goto(`${base}/qa`)
      await page.waitForFunction(() => window.qa?.pending.length === 1)
      await page.evaluate(() => window.qa.pending[0].resolve({ items: [{ label: 'first page' }], page: { page: 1, pageSize: 20, total: 400, totalPages: 20 } }))
      await page.getByText('first page', { exact: true }).waitFor()
      await page.getByRole('button', { name: '下一页', exact: true }).click()
      await page.evaluate(() => window.qa.pending.at(-1).reject(new Error('Synthetic page failure')))
      await page.getByText('Synthetic page failure', { exact: true }).waitFor()
      const pager = page.getByRole('navigation', { name: '分页' })
      assert.equal(await pager.locator('[aria-current="page"]:visible').textContent(), '1')
      assert.equal(await page.getByTestId('rows').textContent(), 'first page')
      assert.equal(await page.locator('[title="较昨日"]').count(), 2)
      if (width === 1440) {
        for (const [label, number] of [['后跳 5 页', 6], ['前跳 5 页', 1]]) {
          await pager.getByRole('button', { name: label, exact: true }).click()
          await page.evaluate((page) => {
            const task = window.qa.pending.at(-1)
            if (task.params.page !== page)
              throw new Error(`Expected page ${page}, got ${task.params.page}`)
            task.resolve({ items: [{ label: `page ${page}` }], page: { page, pageSize: 20, total: 400, totalPages: 20 } })
          }, number)
          await page.getByText(`page ${number}`, { exact: true }).waitFor()
          assert.equal(await pager.locator('[aria-current="page"]:visible').textContent(), String(number))
        }
      }
      const nav = page.getByRole('navigation', { name: '测试导航' })
      const usage = nav.getByRole('button', { name: '用量记录' })
      await usage.click()
      await nav.getByRole('button', { name: '概览' }).hover()
      assert.equal(await usage.getAttribute('aria-current'), 'page')
      await page.evaluate(() => window.qa.collapse.value = true)
      await nav.getByRole('button', { name: '概览' }).click()
      await page.evaluate(() => window.qa.collapse.value = false)
      assert.equal(await nav.getByRole('button', { name: '概览' }).getAttribute('aria-current'), 'page')
      assert.equal(await page.getByTestId('metrics').locator('article').count(), 4)
      const trend = page.locator('article button[aria-pressed]')
      assert.equal(await trend.count(), 3)
      const rows = await trend.evaluateAll(items => new Set(items.map(item => item.getBoundingClientRect().top)).size)
      assert.equal(rows, width === 1440 ? 1 : 3, `trend rows at ${width}px`)
      assert.ok(await trend.locator('strong').evaluateAll(values => values.every(value => value.scrollWidth <= value.clientWidth + 1)))
      await trend.first().click()
      assert.equal(await trend.first().getAttribute('aria-pressed'), 'true')
      assert.ok(await page.locator('article').evaluateAll(cards => cards.every(card => card.scrollWidth <= card.clientWidth + 1)))
      await page.screenshot({ path: join(process.env.QA_OUTPUT_DIR, `followup-${width}.png`), fullPage: true })
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false)
      await page.evaluate(() => {
        void window.qa.query.reloadFromStart()
      })
      assert.equal(await page.getByTestId('rows').textContent(), '')
      await page.evaluate(() => window.qa.pending.at(-1).reject(new Error('Synthetic filter failure')))
      await page.getByText('Synthetic filter failure', { exact: true }).waitFor()
      assert.equal(await page.getByTestId('rows').textContent(), '')
      assert.deepEqual(errors, [])
      await page.close()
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
