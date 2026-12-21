import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp,h,ref} from 'vue'
import Segmented from '/src/components/base/BaseSegmented.vue'
import Select from '/src/components/base/BaseSelect.vue'
import Table from '/src/components/base/BaseTable/index.vue'
import Secondary from '/src/views/accounts/components/AccountSecondaryText.vue'
import Toast from '/src/components/base/BaseToast/BaseToast.vue'
import {toast} from '/src/components/base/BaseToast/toast.ts'
import {resolveTheme,applyResolvedTheme} from '/src/theme/index.ts'
import '/src/styles/index.css'
const selected=ref('a'), option=ref(), requested=ref(''), long='synthetic-long-email-'.repeat(12)+'@example.com'
window.qa={selected,requested,toast}
applyResolvedTheme(document.documentElement,resolveTheme('light','qianxing','#1677ff'))
createApp({render:()=>h('main',{style:'padding:24px;max-width:900px;margin:auto;display:grid;gap:24px'},[
 h(Segmented,{label:'异步选项',modelValue:selected.value,'onUpdate:modelValue':v=>requested.value=v,options:[{value:'disabled',label:'不可用',disabled:true},{value:'a',label:'选项 A'},{value:'b',label:'选项 B'}]}),
 h('button',{onClick:()=>selected.value=requested.value},'确认异步结果'),
 h(Select,{modelValue:option.value,'onUpdate:modelValue':v=>option.value=v,'aria-label':'模型',filterable:true,options:Array.from({length:20},(_,i)=>({value:String(i),label:'Model '+i,description:'upstream-model-identifier-'+i+'-'.repeat(30)}))}),
 h('div',{style:'width:150px'},h(Secondary,{text:long,label:'完整邮箱'})),
 h('div',{style:'width:100%;max-width:300px'},h(Table,{rows:[{id:'row',text:long}],columns:[{key:'text',label:'文本',kind:'text',width:150}]})),
 h('button',{onClick:()=>toast.info('Synthetic toast '+long,{duration:600})},'显示通知'),
 h(Toast)
])}).mount('#app')
`

async function main() {
  const runtime = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'shared-v3580',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/shared-qa.js' ? '\0shared-qa' : undefined },
      load(id) { return id === '\0shared-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true })
      try {
        for (const width of [1440, 390]) {
          const page = await browser.newPage({ viewport: { width, height: 1000 }, reducedMotion: 'reduce' })
          const errors = []
          page.on('pageerror', error => errors.push(error.message))
          await page.route('**/*', (route) => {
            const url = new URL(route.request().url())
            assert.equal(url.origin, base)
            assert.ok(!url.pathname.includes('/api/'))
            if (url.pathname === '/qa')
              return route.fulfill({ contentType: 'text/html', body: '<div id="app"></div><script type="module" src="/shared-qa.js"></script>' })
            return route.continue()
          })
          await page.goto(`${base}/qa`)
          const a = page.getByRole('radio', { name: '选项 A', exact: true })
          const b = page.getByRole('radio', { name: '选项 B', exact: true })
          await b.click()
          assert.equal(await a.getAttribute('aria-checked'), 'true', 'async controlled state waits for the actual owner')
          await page.getByRole('button', { name: '确认异步结果' }).click()
          assert.equal(await b.getAttribute('aria-checked'), 'true')
          assert.equal(await page.getByRole('radio', { name: '不可用' }).getAttribute('tabindex'), '-1')
          await page.getByRole('combobox', { name: '模型', exact: true }).fill('Model 19')
          await page.getByRole('option').filter({ hasText: 'Model 19' }).click()
          assert.equal(await page.getByRole('combobox', { name: '模型', exact: true }).getAttribute('aria-expanded'), 'false')
          await page.getByRole('button', { name: '完整邮箱', exact: true }).click()
          const email = page.getByRole('dialog', { name: '完整邮箱', exact: true })
          await email.waitFor()
          const bounds = await email.boundingBox()
          assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width + 1)
          await page.keyboard.press('Escape')
          await email.waitFor({ state: 'detached' })
          const cell = page.locator('[data-overflow-tooltip]').first()
          assert.ok(await cell.evaluate(el => el.scrollWidth > el.clientWidth))
          const tooltip = page.getByRole('tooltip')
          await cell.hover()
          await page.waitForTimeout(100)
          assert.equal(await tooltip.count(), 0, 'brief hover should not flash a tooltip')
          await cell.evaluate(el => el.parentElement.dispatchEvent(new Event('scroll')))
          await page.waitForTimeout(400)
          assert.equal(await tooltip.count(), 0, 'ancestor scroll should cancel the pending tooltip')
          await page.mouse.move(width - 1, 999)
          await cell.hover()
          await page.keyboard.press('Escape')
          await page.waitForTimeout(400)
          assert.equal(await tooltip.count(), 0, 'Escape should cancel the pending tooltip')
          await page.mouse.move(width - 1, 999)
          await cell.hover()
          await tooltip.waitFor()
          assert.equal((await tooltip.textContent()).trim(), (await cell.textContent()).trim())
          await page.mouse.move(width - 1, 999)
          await tooltip.waitFor({ state: 'detached' })
          await page.getByRole('button', { name: '显示通知' }).click()
          const notification = page.getByRole('status').filter({ hasText: 'Synthetic toast' })
          await notification.hover()
          await page.waitForTimeout(800)
          assert.equal(await notification.count(), 1, 'hover pauses countdown')
          await notification.getByRole('button').focus()
          await page.mouse.move(width - 1, 999)
          await page.waitForTimeout(800)
          assert.equal(await notification.count(), 1, 'focus independently holds countdown')
          await page.getByRole('button', { name: '显示通知' }).focus()
          await notification.waitFor({ state: 'detached' })
          await page.screenshot({ path: `${output}/shared-v3580-${engine}-${width}.png` })
          assert.deepEqual(errors, [])
          await page.close()
        }
      }
      finally {
        await browser.close()
      }
    }
    process.stdout.write('PASS: shared v3580 controlled input, popover bounds/Escape, table overflow, notification pause; Chromium/WebKit desktop/mobile\n')
  }
  finally {
    await server.close()
  }
}
main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
