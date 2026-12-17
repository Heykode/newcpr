import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp,h} from 'vue'
import {i18n,setLocale} from '/src/i18n'
import {resolveTheme,applyResolvedTheme} from '/src/theme'
import Time from '/src/components/LastUsedAtCell.vue'
import Timeline from '/src/views/accounts/components/AccountUsageWindow/AccountRequestTimeline.vue'
import Metrics from '/src/views/accounts/components/AccountProfileModal/Metrics.vue'
import Activity from '/src/views/accounts/components/AccountProfileModal/TokenActivity.vue'
import Preview from '/src/components/request-profile/RequestProfilePreviewPanel.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const theme=new URL(location.href).searchParams.get('theme')||'light'
applyResolvedTheme(document.documentElement,resolveTheme(theme,'qianxing','#1677ff'))
const now=new Date(),date=[now.getFullYear(),String(now.getMonth()+1).padStart(2,'0'),String(now.getDate()).padStart(2,'0')].join('-')
createApp({render:()=>h('main',{style:'padding:16px;max-width:900px;margin:auto;display:grid;gap:24px'},[
 h('div',{'data-timeline':true},h(Timeline,{class:'h-2',showDetails:true,label:'Hourly requests',bars:[{key:'hour',height:'100%',requestCount:7,title:'08:00–09:00 · 7 requests'}]})),
 h('div',{'data-time':true},h(Time,{value:'2026-11-29T08:30:00Z'})),
 h('div',{'data-metrics':true,style:'min-width:0'},h(Metrics,{profile:{summary:{totalTextTokens:1234567,peakTokens:987654,longestTaskDurationMs:360000,currentStreakDays:2,longestStreakDays:3}},loading:false})),
 h(Activity,{dailyUsage:[{date,tokens:1234}]}),
 h('div',{'data-preview':true,style:'min-width:0'},h(Preview,{preview:{userAgent:'Synthetic client',error:'Synthetic version lookup failed',versionSource:'official'},previewing:false,passthrough:false,needsVersionInput:false})),
])}).use(i18n).mount('#app')
`

async function main() {
  const runtime = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'upstream-v3602-details',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/details-qa.js' ? '\0details-qa' : undefined },
      load(id) { return id === '\0details-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true })
      try {
        for (const theme of ['light', 'dark']) {
          for (const width of [1280, 390]) {
            const page = await browser.newPage({ viewport: { width, height: 1000 }, reducedMotion: 'reduce' })
            page.setDefaultTimeout(15000)
            const errors = []
            page.on('pageerror', error => errors.push(error.message))
            await page.route('**/*', (route) => {
              const url = new URL(route.request().url())
              assert.equal(url.origin, base)
              assert.ok(!url.pathname.includes('/api/'))
              if (url.pathname === '/qa')
                return route.fulfill({ contentType: 'text/html', body: '<div id="app"></div><script type="module" src="/details-qa.js"></script>' })
              return route.continue()
            })
            await page.goto(`${base}/qa?theme=${theme}`)
            await page.locator('[data-time] time').waitFor()
            assert.equal(await page.locator('main [title]').count(), 0)
            const timeline = page.locator('[data-timeline] [role=group]')
            assert.equal(await timeline.evaluate(el => getComputedStyle(el).height), '8px')
            await timeline.getByRole('button').focus()
            assert.match(await page.locator('[data-timeline] p').textContent(), /7 requests/)
            const time = page.locator('[data-time] [tabindex="0"]')
            await time.click()
            const tooltip = page.getByRole('tooltip')
            await tooltip.waitFor()
            assert.match(await tooltip.textContent(), /2026\D+11\D+29/)
            await page.keyboard.press('Escape')
            await tooltip.waitFor({ state: 'hidden' })
            const metrics = page.locator('[data-metrics]')
            const values = metrics.locator('dd')
            assert.deepEqual((await values.allTextContents()).slice(0, 2).map(text => text.trim()), ['1.23M', '987.7K'])
            await values.first().click()
            assert.equal(await page.getByRole('tooltip').count(), 0)
            assert.equal(await metrics.locator('[tabindex="0"], button').count(), 0)
            const days = page.locator('[aria-labelledby="profile-token-activity-title"] [role="group"] button:enabled')
            const count = await days.count()
            const cell = days.last()
            assert.equal(await days.evaluateAll(buttons => buttons.filter(button => button.tabIndex === 0).length), 1)
            await cell.click()
            assert.match(await page.locator('[data-activity-detail]').textContent(), /Tokens/)
            assert.match(await page.locator('[data-activity-detail]').textContent(), /1[.,]2/)
            await cell.focus()
            await page.keyboard.press('ArrowLeft')
            const previousWeek = days.nth(count - 8)
            assert.equal(await previousWeek.evaluate(el => el === document.activeElement), true)
            await page.keyboard.press('Tab')
            assert.equal(await days.evaluateAll(buttons => buttons.includes(document.activeElement)), false)
            await page.keyboard.press('Shift+Tab')
            assert.equal(await previousWeek.evaluate(el => el === document.activeElement), true)
            await page.keyboard.press('ArrowRight')
            assert.equal(await cell.evaluate(el => el === document.activeElement), true)
            await page.getByRole('radio', { name: '每周', exact: true }).click()
            await cell.focus()
            assert.match(await page.locator('[data-activity-detail]').textContent(), /所在周/)
            await page.locator('[data-preview] [tabindex="0"]').click()
            await page.getByRole('tooltip').waitFor()
            assert.match(await page.getByRole('tooltip').textContent(), /Synthetic version lookup failed/)
            await page.keyboard.press('Escape')
            assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false)
            assert.deepEqual(errors, [])
            await page.screenshot({ path: `${output}/details-${engine}-${theme}-${width}.png`, fullPage: true })
            await page.close()
            process.stdout.write(`PASS ${engine} ${theme} ${width}: accessible details, activity and no native titles\n`)
          }
        }
      }
      finally { await browser.close() }
    }
  }
  finally { await server.close() }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
