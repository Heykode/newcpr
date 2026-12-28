import assert from 'node:assert/strict'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp, h, ref, provide} from 'vue'
import {createPinia} from 'pinia'
import {i18n, setLocale} from '/src/i18n'
import {formOverflowKey} from '/src/components/base/BaseForm/context'
import Item from '/src/components/base/BaseForm/FormItem.vue'
import Refresh from '/src/components/TableRefreshButton.vue'
import Windows from '/src/views/accounts/components/AccountQuotaSummaryCell/WindowGroup.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const label = ref('Account '.repeat(18).trim())
const description = ref('Description '.repeat(12).trim())
const busy = ref(false)
const comfortable = ref(false)
const windows = [18000,604800,86400].map((windowSeconds,i)=>({
  key:String(i), windowSeconds, usedPercent:50, usedPercentDisplay:'50%', resetAt:null,
}))
window.qa={label,description,busy,comfortable,clicks:0}
const Settings = {
  setup(){
    provide(formOverflowKey, true)
    return ()=>h('section', {style:'width:180px',id:'settings'},[
      h(Item,{for:'field',label:label.value,description:description.value,required:true},{
        default:()=>h('input',{type:'checkbox',id:'field'}),
        'label-extra':()=>h('button',{id:'help'},'?'),
      }),
      h(Item,{label:label.value},{label:()=>h('b',{id:'custom'},'Slot'),default:()=>h('input')}),
    ])
  },
}
createApp({render:()=>h('main',{style:'padding:80px 8px 0;max-width:500px'},[
  h(Settings),
  h(Item,{label:label.value,id:'ordinary'},()=>h('input')),
  h(Refresh,{label:'Refresh',refreshing:busy.value,onRefresh:()=>{window.qa.clicks++;busy.value=true}}),
  h(Windows,{label:'Quota',windows,comfortable:comfortable.value}),
])}).use(createPinia()).use(i18n).mount('#app')
`

async function measureBars(page) {
  const bars = page.getByRole('progressbar')
  assert.equal(await bars.count(), 3)
  const boxes = await bars.evaluateAll(els => els.map((el) => {
    const { x, y, width, height } = el.getBoundingClientRect()
    // Isolate the rendered fill from the rest of the screenshot.
    const fill = el.firstElementChild
    fill.style.transition = 'none'
    fill.style.backgroundColor = 'rgb(255, 0, 255)'
    return { x, y, width, height, fill: fill.style.width }
  }))
  assert.ok(boxes.every(b => b.fill === '50%' && b.width > 40 && b.height === boxes[0].height))
  const png = (await page.screenshot()).toString('base64')
  return page.evaluate(async ({ png, boxes }) => {
    const image = new Image()
    image.src = `data:image/png;base64,${png}`
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const ctx = canvas.getContext('2d')
    ctx.drawImage(image, 0, 0)
    const scale = image.width / window.innerWidth
    return boxes.map(({ x, y, width, height }) => {
      const pixels = ctx.getImageData(Math.round((x + width / 4) * scale), Math.floor(y * scale) - 2, 1, Math.ceil(height * scale) + 5).data
      let count = 0
      for (let i = 0; i < pixels.length; i += 4) {
        if (pixels[i] > 230 && pixels[i + 1] < 100 && pixels[i + 2] > 230)
          count++
      }
      return count
    })
  }, { png, boxes })
}

async function check(page, base, width, scale) {
  const errors = []
  page.on('pageerror', e => errors.push(e.message))
  page.setDefaultTimeout(8000)
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url())
    assert.equal(url.origin, base)
    if (url.pathname === '/qa')
      return route.fulfill({ contentType: 'text/html', body: '<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/fixture.js"></script>' })
    return route.continue()
  })
  await page.goto(`${base}/qa`, { timeout: 60000 })
  const label = page.locator('#settings label .truncate')
  const description = page.locator('#settings p.truncate')
  const tooltip = page.getByRole('tooltip')
  await page.locator('#settings label .truncate[tabindex="0"]').waitFor()
  assert.equal(await page.locator('#ordinary .truncate,#custom[tabindex]').count(), 0)
  assert.equal(await page.locator('#custom').textContent(), 'Slot')
  assert.ok(await page.locator('#help').isVisible())
  assert.ok((await page.locator('#settings label').textContent()).includes('*'))
  assert.equal(await description.getAttribute('tabindex'), '0')
  if (width > 600) {
    await label.hover()
    await tooltip.waitFor()
    assert.equal(await tooltip.textContent(), await label.textContent())
    await page.mouse.move(1, 1)
    await tooltip.waitFor({ state: 'hidden' })
    await page.keyboard.press('Tab')
    assert.ok(await label.evaluate(el => el === document.activeElement))
    await tooltip.waitFor()
    await page.keyboard.press('Escape')
    await tooltip.waitFor({ state: 'hidden' })
    await label.click()
  }
  else {
    await label.tap()
    await tooltip.waitFor()
    assert.equal(await tooltip.textContent(), await label.textContent())
    await page.touchscreen.tap(4, 4)
    await tooltip.waitFor({ state: 'hidden' })
  }
  assert.ok(await page.locator('#field').isChecked())
  await page.evaluate(() => {
    window.qa.label.value = 'Short'
  })
  await page.locator('#settings label .truncate:not([tabindex])').waitFor()
  assert.equal(await description.getAttribute('tabindex'), '0')
  if (width > 600)
    await description.hover()
  else
    await description.tap()
  await tooltip.waitFor()
  assert.equal(await tooltip.textContent(), await description.textContent())
  await page.evaluate(() => {
    window.qa.description.value = 'Short'
  })
  await tooltip.waitFor({ state: 'hidden' })
  assert.equal(await description.getAttribute('tabindex'), null)
  const refresh = page.getByRole('button', { name: 'Refresh' })
  await refresh.hover()
  await page.waitForTimeout(600)
  assert.equal(await tooltip.count(), 0)
  await refresh.click()
  assert.equal(await refresh.getAttribute('aria-busy'), 'true')
  assert.ok(await refresh.isDisabled())
  assert.equal(await page.evaluate(() => window.qa.clicks), 1)
  await page.evaluate(() => {
    window.qa.busy.value = false
  })
  await page.locator('button[aria-label=Refresh]:enabled').waitFor()
  for (const comfortable of [false, true]) {
    await page.evaluate((value) => {
      window.qa.comfortable.value = value
    }, comfortable)
    const thickness = await measureBars(page)
    process.stdout.write(`${width}px @${scale} comfortable=${comfortable}: ${thickness.join(',')} physical pixels\n`)
    assert.ok(thickness[0] > 0 && thickness.every(n => n === thickness[0]))
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
  }
  assert.deepEqual(errors, [])
}

async function main() {
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'isolated-v3700',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/fixture.js' ? '\0fixture' : undefined },
      load(id) { return id === '\0fixture' ? entry : undefined },
    }],
  })
  let browser
  try {
    const runtime = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await runtime[process.env.QA_BROWSER || 'chromium'].launch()
    for (const [width, scale] of [[1280, 1.25], [390, 1.5], [320, 1.75]]) {
      const page = await browser.newPage({ viewport: { width, height: 800 }, hasTouch: width < 600, deviceScaleFactor: scale })
      await check(page, base, width, scale)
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
