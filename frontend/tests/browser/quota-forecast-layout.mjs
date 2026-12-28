import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { toc } from '@lobehub/icons-vue/es/toc'
import { createServer } from 'vite'

const entry = `
import {createApp,h,ref} from 'vue'
import {createPinia} from 'pinia'
import {i18n,setLocale} from '/src/i18n/index.ts'
import {resolveTheme,applyResolvedTheme} from '/src/theme/index.ts'
import Forecast from '/src/views/accounts/components/AccountQuotaForecastModal/index.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const open=ref(false)
window.qa={theme:value=>applyResolvedTheme(document.documentElement,resolveTheme(value,'qianxing','#1677ff'))}
window.qa.theme('light')
const account={id:'forecast-fixture',name:'额度预测长名称'.repeat(12),email:'forecast@example.invalid',provider:'openai',platformIcon:'DeepSeek',planType:'team',planTypeDisplay:'Team'}
createApp({render:()=>h('main',[
 h('button',{onClick:()=>open.value=true},'打开预测'),
 h(Forecast,{modelValue:open.value,'onUpdate:modelValue':v=>open.value=v,account})
])}).use(createPinia()).use(i18n).mount('#app')
`

async function main() {
  const runtime = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    optimizeDeps: { include: toc.map(({ id }) => `@lobehub/icons-vue/es/${id}/components/Mono`) },
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'quota-forecast-layout-regression',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/forecast-qa.js' ? '\0forecast-qa' : undefined },
      load(id) { return id === '\0forecast-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true })
      try {
        for (const width of [1280, 390, 320]) {
          const page = await browser.newPage({ viewport: { width, height: 760 }, reducedMotion: 'reduce' })
          const errors = []
          let requests = 0
          page.on('pageerror', error => errors.push(error.message))
          await page.route('**/*', (route) => {
            const url = new URL(route.request().url())
            assert.equal(url.origin, base)
            if (url.pathname === '/qa')
              return route.fulfill({ contentType: 'text/html', body: '<meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/forecast-qa.js"></script>' })
            if (!/^\/(?:dev\/)?api\//.test(url.pathname))
              return route.continue()
            assert.equal(route.request().method(), 'GET', 'viewing forecasts must not refresh upstream quota')
            assert.ok(url.pathname.endsWith('/accounts/quota-forecast'))
            assert.equal(url.searchParams.get('accountId'), 'forecast-fixture')
            requests++
            const forecasts = ['weekly', 'monthly'].map((period, index) => ({
              period,
              targetDays: index ? 30 : 7,
              extrapolated: false,
              lowSample: false,
              source: { label: index ? '月额度' : '周额度', usedPercent: index ? 70 : 30, usedPercentDisplay: index ? '70%' : '30%', resetAt: '2099-01-01T00:00:00Z', tokensDisplay: '3,000', usdDisplay: '$3.00' },
              estimatedTokensDisplay: index ? '40,000' : '10,000',
              estimatedUsdDisplay: '$10.00',
              remainingTokensDisplay: '7,000',
              remainingUsdDisplay: '$7.00',
            }))
            return route.fulfill({ json: { code: 200, message: 'ok', data: { accountId: 'forecast-fixture', forecasts } } })
          })
          await page.goto(`${base}/qa`)
          await page.waitForLoadState('networkidle')
          for (const theme of ['light', 'dark']) {
            await page.evaluate(theme => window.qa.theme(theme), theme)
            await page.getByRole('button', { name: '打开预测', exact: true }).click()
            const dialog = page.getByRole('dialog', { name: '额度预测', exact: true })
            await dialog.getByText('10,000', { exact: false }).waitFor()
            const progress = dialog.getByRole('progressbar', { name: '本周期已用', exact: true })
            const checkProgress = async (percent) => {
              assert.equal(await progress.count(), 1)
              assert.equal(await progress.getAttribute('aria-valuenow'), String(percent))
              assert.equal(await progress.getAttribute('aria-valuetext'), `本周期已用 ${percent}%，其余为推算区域`)
              assert.ok(await dialog.getByText(`${percent}%`, { exact: true }).isVisible())
              assert.ok(await progress.evaluate((el, value) => el.offsetHeight === 12
                && getComputedStyle(el.firstElementChild).borderTopStyle === 'dashed'
                && Math.abs(el.lastElementChild.offsetWidth - el.clientWidth * value / 100) <= 1, percent))
              const metric = dialog.getByText('Token 容量', { exact: true })
              const background = await metric.evaluate(el => getComputedStyle(el.parentElement).backgroundColor)
              assert.equal(await progress.evaluate(el => getComputedStyle(el).backgroundColor), background)
            }
            await checkProgress(30)
            await dialog.getByRole('button', { name: 'DeepSeek', exact: true }).locator('svg').waitFor()
            const name = '额度预测长名称'.repeat(12)
            const identity = dialog.getByRole('button', { name, exact: true })
            assert.ok(await identity.evaluate(el => el.scrollWidth > el.clientWidth))
            await identity.click()
            const identityHint = page.getByRole('tooltip').filter({ hasText: 'forecast@example.invalid' })
            await identityHint.waitFor()
            await identityHint.getByText(name, { exact: true }).waitFor()
            assert.ok(await identityHint.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
            await page.keyboard.press('Escape')
            await identityHint.waitFor({ state: 'hidden' })
            assert.equal(await dialog.isVisible(), true)
            assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
            const bounds = await dialog.boundingBox()
            assert.ok(bounds.x >= -1 && bounds.x + bounds.width <= width + 1)
            const periods = dialog.getByRole('radiogroup', { name: '预测周期', exact: true })
            await periods.getByRole('radio', { name: '月额度', exact: true }).click()
            await dialog.getByText('40,000', { exact: false }).waitFor()
            await checkProgress(70)
            await dialog.getByRole('button', { name: '预测说明', exact: true }).click()
            await page.getByRole('tooltip').waitFor()
            await page.keyboard.press('Escape')
            await page.getByRole('tooltip').waitFor({ state: 'hidden' })
            assert.equal(await dialog.isVisible(), true)
            await page.screenshot({ path: `${output}/quota-forecast-${engine}-${width}-${theme}.png` })
            await dialog.locator('footer').getByRole('button', { name: '关闭', exact: true }).click()
            await dialog.waitFor({ state: 'hidden' })
          }
          assert.ok(requests >= 2)
          assert.deepEqual(errors, [])
          await page.close()
        }
      }
      finally { await browser.close() }
    }
    process.stdout.write('PASS: quota forecast name/icon, period switch, nested explanation and layout; Chromium/WebKit 1280/390/320 light/dark\n')
  }
  finally { await server.close() }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
