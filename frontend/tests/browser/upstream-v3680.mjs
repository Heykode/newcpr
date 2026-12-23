import assert from 'node:assert/strict'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import { createApp, h, inject, provide, ref } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import Table from '/src/components/base/BaseTable/index.vue'
import Settings from '/src/components/base/BaseTable/BaseTableColumnSettings.vue'
import { useColumnRuler } from '/src/components/base/BaseTable/useTableResize'
import { useTableColumns } from '/src/components/base/BaseTable/useTableColumns'
import Card from '/src/views/settings/components/error-protection/AccountErrorProtectionCard.vue'
import Chart from '/src/components/charts/BaseChart.vue'
import Popover from '/src/components/base/BasePopover.vue'
import { renderMarkdown } from '/src/components/base/BaseMarkdown/utils/markdown'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const policy = { enabled: false, rules: [], threshold: 3, windowSeconds: 600, durationSeconds: 3600 }
const account = ref({...policy, probeEnabled:false, probeModel:'example'})
const session = ref({...policy, message:'Wait {remaining_seconds}'})
const sorts = ref(0)
const loading = ref(false)
window.qa = {account,session,sorts,loading,renderMarkdown}
const columns = [
  { key:'select', kind:'selection' },
  { key:'model', label:'Model', width:170, sortable:true, resizeMin:96 },
  { key:'detail', label:'Detail', width:560 },
  { key:'actions', label:'Actions', kind:'actions', actionCount:1, hideable:false },
]
const rows = Array.from({length:16}, (_,id)=>({id,model:'Model '+id,detail:'Detail '+id}))
const content = { setup() { const name = inject('panel-name'); return () => h('button', name) } }
const panel = {
  props: ['name'],
  setup(props) {
    provide('panel-name',props.name)
    return () => h(Popover,{role:'dialog'},{
      trigger:()=>h('button',{id:'open-'+props.name},props.name),
      default:()=>h(content),
    })
  }
}
const app = createApp({
  setup(){
    const ruler = useColumnRuler('fixture')
    const state = useTableColumns(columns,'fixture')
    return () => h('div',{style:'width:min(100%,660px)'},[
      h(panel,{name:'first'}),h(panel,{name:'second'}),
      h(Settings,{ruler,label:'Columns',options:state.columnOptions.value,onChange:state.setColumnVisible,onReset:state.resetColumns}),
      h('div',{style:'height:280px'},[h(Table,{ruler,columns:state.visibleColumns.value,rows,loading:loading.value,onSortChange:()=>sorts.value++})]),
      h(Card,{disabled:false,modelValue:account.value,session:session.value,'onUpdate:modelValue':v=>account.value=v,'onUpdate:session':v=>session.value=v}),
      h(Chart,{id:'chart',option:{series:[{type:'pie',data:[{value:1}]}]},height:100,onReady:chart=>window.qa.chart=chart}),
    ])
  }
})
app.use(createPinia()).use(i18n).directive('loading',{}).mount('#app')
`

async function check(page) {
  await page.locator('thead').waitFor()
  const active = page.locator('[data-cp-placement][role=dialog]:not([inert])')
  await page.locator('#open-first').press('Enter')
  await active.getByText('first', { exact: true }).focus()
  const first = await active.elementHandle()
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => document.activeElement?.id === 'open-first')
  await page.waitForFunction(el => !el.isConnected && !el.textContent, first)
  await page.locator('#open-second').click()
  await active.getByText('second', { exact: true }).waitFor()
  assert.ok(await active.evaluate((el, previous) => el === previous, first))
  await page.locator('#open-first').press('Enter')
  await active.getByText('first', { exact: true }).waitFor()
  assert.equal(await active.count(), 1)
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('[data-cp-placement][role=dialog]'))
  assert.equal(await page.evaluate(() => window.qa.renderMarkdown('<b title="duplicate">hint</b><svg><title>extra</title></svg>').content.querySelectorAll('title, [title]').length), 0)
  const header = page.locator('thead [data-column-key=model]')
  assert.equal(await page.locator('thead [role=separator], tfoot [role=separator]').count(), 0)
  const handle = page.locator('tfoot [data-column-key=model] [role=separator]')
  const width = () => header.evaluate(el => el.offsetWidth)
  const settled = () => page.locator('table').evaluate(async (table) => {
    await new Promise(resolve => requestAnimationFrame(resolve))
    await Promise.all(table.getAnimations({ subtree: true }).filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished.catch(() => null)))
  })
  const edit = async () => {
    await page.getByRole('button', { name: 'Columns' }).click()
    await page.getByText('调整列宽', { exact: true }).click()
    await handle.waitFor()
    assert.equal(await page.locator('thead [role=separator]').count(), 0)
    assert.equal(await page.locator('tfoot [role=separator]').count(), 2)
    assert.equal(Number(await handle.getAttribute('aria-valuenow')), await width())
  }
  await edit()
  await handle.press('ArrowRight')
  assert.equal(await width(), 178)
  await handle.press('Escape')
  await handle.waitFor({ state: 'detached' })
  assert.equal(await width(), 170)
  await edit()
  const box = await handle.boundingBox()
  await page.mouse.move(box.x + 2, box.y + 5)
  await page.mouse.down()
  await page.mouse.move(box.x + 32, box.y + 5)
  assert.equal(await width(), 170)
  await page.mouse.up()
  await settled()
  assert.equal(await width(), 200)
  await page.getByRole('button', { name: '保存', exact: true }).click()
  await page.reload()
  await header.waitFor()
  assert.equal(await width(), 200)
  await edit()
  await handle.press('Enter')
  await settled()
  assert.equal(await width(), 170)
  await page.getByRole('button', { name: '取消', exact: true }).click()
  assert.equal(await width(), 200)
  assert.equal(await page.evaluate(() => window.qa.sorts.value), 0)
  await edit()
  await handle.press('ArrowLeft')
  await page.evaluate(() => {
    window.qa.loading.value = true
  })
  await handle.waitFor({ state: 'detached' })
  assert.equal(await width(), 200)
  await page.evaluate(() => {
    window.qa.loading.value = false
  })
  await page.getByText('会话保护', { exact: true }).click()
  await page.getByText('开启会话保护', { exact: true }).click()
  await page.locator('input[aria-label="冻结提示"]').fill('Please wait {remaining_seconds}')
  await page.getByText('账号保护', { exact: true }).click()
  assert.deepEqual(await page.evaluate(() => [
    window.qa.account.value.enabled,
    window.qa.account.value.probeModel,
    window.qa.session.value.enabled,
    window.qa.session.value.message,
  ]), [false, 'example', true, 'Please wait {remaining_seconds}'])
  await page.locator('#chart').scrollIntoViewIfNeeded()
  await page.waitForFunction(() => window.qa.chart?.getWidth() === Math.min(660, document.body.clientWidth))
  await page.setViewportSize({ width: 350, height: 800 })
  await page.locator('#chart').scrollIntoViewIfNeeded()
  await page.waitForFunction(() => window.qa.chart.getWidth() === 350)
  assert.equal(await page.evaluate(() => document.body.scrollWidth), 350)
}

async function main() {
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'isolated-v3680',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/fixture.js' ? '\0fixture' : undefined },
      load(id) { return id === '\0fixture' ? entry : undefined },
    }],
  })
  let browser
  try {
    const playwright = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await playwright[process.env.QA_BROWSER || 'chromium'].launch()
    for (const width of [1280, 390]) {
      const page = await browser.newPage({ viewport: { width, height: 800 } })
      const errors = []
      page.on('pageerror', error => errors.push(error.message))
      page.setDefaultTimeout(8000)
      await page.route('**/*', (route) => {
        const url = new URL(route.request().url())
        assert.equal(url.origin, base)
        if (url.pathname === '/qa')
          return route.fulfill({ contentType: 'text/html', body: '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/fixture.js"></script></html>' })
        return route.continue()
      })
      await page.goto(`${base}/qa`, { timeout: 60000 })
      assert.deepEqual(errors, [])
      await check(page)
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
