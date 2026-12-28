import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp,h,ref} from 'vue'
import {i18n,setLocale} from '/src/i18n'
import Dashboard from '/src/views/dashboard/components/AccountOverviewCard.vue'
import Quota from '/src/views/accounts/components/AccountQuotaSummaryCell/index.vue'
import {mobileAccounts} from '/tests/fixtures/mobile-account-data.mjs'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const row = structuredClone(mobileAccounts[0])
row.usage.requestCount = 0
const capacity = ref({usedSlots:1,totalSlots:10000})
window.setCapacity = value => capacity.value = value
const weekly = (totalTokens, totalTokensDisplay) => ({
  ...row, provider:'antigravity', quota:{...row.quota,windows:[]},
  usage:{...row.usage,windowKind:'recent_week',windowLabelDisplay:'近七日',totalTokens,totalTokensDisplay}
})
const account = {
  id:'synthetic',email:'snapshot@example.invalid',provider:'openai',authenticationKind:'oauth',
  metric:'tokens',metricValue:'0',metricValueRaw:0,lastUsedRelative:null,lastUsed:'从未',
  usageWindow:null
}
createApp({render:()=>h('main',{class:'grid gap-6 p-3'},[
  h('div',{id:'missing'},[h(Dashboard,{accounts:[account]})]),
  h('div',{id:'known'},[h(Dashboard,{capacity:capacity.value,accounts:[{...account,usageWindow:row.quota.windows[0]}]})]),
  h('div',{id:'quota',class:'max-w-96'},[h(Quota,{account:row})]),
  h('div',{id:'weekly',class:'max-w-96'},[h(Quota,{account:weekly(6400,'6.4K')})]),
  h('div',{id:'unknown',class:'max-w-96'},[h(Quota,{account:weekly(null,'—')})]),
  h('div',{id:'zero',class:'max-w-96'},[h(Quota,{account:weekly(0,'0')})])
])}).use(i18n).mount('#app')
`

async function checkZoom(page, output) {
  await page.locator('#quota button[aria-haspopup="dialog"]').first().click()
  const track = page.getByRole('dialog').getByRole('progressbar').first()
  await track.evaluate((el) => {
    const grid = document.createElement('div')
    grid.id = 'zoom'
    grid.style.cssText = 'position:fixed;inset:0 auto auto 0;z-index:99999;display:grid;zoom:1.6;width:80px;gap:4px;padding:4px;background:white'
    for (let i = 0; i < 5; i++) {
      const bar = el.cloneNode(true)
      bar.style.margin = '0'
      Object.assign(bar.firstElementChild.style, { width: '100%', background: 'black', transition: 'none' })
      grid.append(bar)
    }
    document.body.append(grid)
  })
  const png = await page.locator('#zoom').screenshot({ path: `${output}/zoom.png` })
  const heights = await page.evaluate(async (data) => {
    const image = new Image()
    image.src = `data:image/png;base64,${data}`
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const ctx = canvas.getContext('2d')
    ctx.drawImage(image, 0, 0)
    const pixels = ctx.getImageData(Math.floor(image.width / 2), 0, 1, image.height).data
    const runs = []
    for (let i = 0; i < pixels.length; i += 4) {
      if (pixels[i] >= 128)
        continue
      if (!i || pixels[i - 4] >= 128)
        runs.push(0)
      runs[runs.length - 1]++
    }
    return runs
  }, png.toString('base64'))
  process.stdout.write(`160%: ${heights.join(',')} physical pixels\n`)
  assert.equal(heights.length, 5)
  assert.ok(heights.every(h => h === heights[0]))
}

async function checkCapacity(page) {
  const track = page.locator('#known .bg-cp-progress-remaining')
  assert.equal(await track.getAttribute('aria-hidden'), 'true')
  assert.equal(await track.evaluate(el => el.offsetHeight), 10)
  for (const [usedSlots, totalSlots, expected] of [[1, 10000, 3], [5, 5, 'full'], [7, 5, 'full'], [0, 5, 0], [null, 5, 0], [1, 0, 0]]) {
    await page.evaluate(value => window.setCapacity(value), { usedSlots, totalSlots })
    const [width, fill] = await track.evaluate(el => [el.clientWidth, el.firstElementChild.offsetWidth])
    assert.equal(fill, expected === 'full' ? width : expected)
    if (usedSlots > totalSlots && totalSlots > 0)
      assert.ok(await page.locator('#known').getByText('7 / 5', { exact: true }).isVisible())
  }
}

async function main() {
  const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-post-v3360-ui'
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    cacheDir: `${output}/vite-cache`,
    server: { host: '127.0.0.1', port: 0, hmr: false, ws: false },
    plugins: [{
      name: 'post-v3360-isolated-preview',
      configResolved(config) { config.server.proxy = {} },
      transformIndexHtml() { return '<html><body><div id="app"></div><script type="module" src="/post-v3360-qa.js"></script></body></html>' },
      resolveId(id) { return id === '/post-v3360-qa.js' ? '\0post-v3360-qa' : undefined },
      load(id) { return id === '\0post-v3360-qa' ? entry : undefined },
    }],
  })
  let browser
  try {
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await chromium.launch({ headless: true, args: ['--no-proxy-server'] })
    for (const width of [1440, 390, 320]) {
      const page = await browser.newPage({ viewport: { width, height: 1000 }, reducedMotion: 'reduce', serviceWorkers: 'block' })
      const errors = []
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', route => route.request().url().startsWith(base)
        ? route.continue()
        : route.abort())
      await page.goto(base)
      try {
        await page.locator('#known [role="progressbar"]').waitFor()
      }
      catch (error) {
        console.error({ errors, text: await page.locator('body').textContent() })
        await page.screenshot({ path: `${output}/failed-${width}.png`, fullPage: true })
        throw error
      }
      assert.equal(await page.locator('#missing [role="progressbar"]').count(), 0)
      assert.equal(await page.locator('#missing').getByText('额度待观测', { exact: true }).count(), 0)
      assert.ok(await page.locator('#quota [role="progressbar"]').count() > 0)
      assert.equal(await page.locator('#quota').getByText('Tokens', { exact: true }).count(), 0)
      for (const id of ['weekly', 'unknown', 'zero']) {
        const cell = page.locator(`#${id}`)
        const text = await cell.textContent()
        assert.match(text, /近七日/)
        assert.equal(text.match(/Tokens/g)?.length ?? 0, id === 'weekly' ? 1 : 0)
        if (id === 'weekly')
          assert.match(text, /6\.4K\s*Tokens/)
        assert.equal(await cell.evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
      }
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false)
      assert.deepEqual(errors, [])
      await page.screenshot({ path: `${output}/quota-${width}.png`, fullPage: true })
      if (width === 1440)
        await checkZoom(page, output)
      await checkCapacity(page)
      await page.close()
      process.stdout.write(`PASS ${width}px: missing window hidden, native quota visible with zero requests\n`)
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
