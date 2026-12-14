import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp,h,ref} from 'vue'
import {Circle} from '@lucide/vue'
import {i18n,setLocale} from '/src/i18n/index.ts'
import {resolveTheme,applyResolvedTheme} from '/src/theme/index.ts'
import Picker from '/src/components/base/BaseIconPicker/index.vue'
import Input from '/src/components/base/BaseInput.vue'
import Modal from '/src/components/base/BaseModal/index.vue'
import Field from '/src/components/PlatformIconField.vue'
import Icons from '/src/components/ProviderIconGroup.vue'
import Config from '/src/views/api-keys/components/ApiKeyUseModal.vue'
import Color from '/src/components/base/BaseColorPicker/index.vue'
import ProviderSelect from '/src/components/ProviderSelect.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const opened=ref(false),config=ref(false),value=ref(),icon=ref(),copied=ref(''),first=ref('#112233'),second=ref('#445566'),provider=ref('openai')
const options=Array.from({length:65},(_,i)=>({value:String(i),label:'图标 '+i,icon:Circle,disabled:i===1}))
window.qa={opened,value,icon,copied,provider,first,second,theme:v=>applyResolvedTheme(document.documentElement,resolveTheme(v,'qianxing','#1677ff'))}
window.qa.theme('light')
createApp({render:()=>h('main',{style:'padding:24px;max-width:720px;margin:auto;display:grid;gap:16px'},[
 h('div',{'data-provider-select':true},[h(ProviderSelect,{modelValue:provider.value,'onUpdate:modelValue':v=>provider.value=v,ariaLabel:'平台文字模式',class:'provider-fallthrough'}),h(ProviderSelect,{modelValue:provider.value,'onUpdate:modelValue':v=>provider.value=v,ariaLabel:'平台图标模式',display:'icon',class:'w-full'})]),
 h('button',{onClick:()=>opened.value=true},'编辑图标'),
 h('button',{onClick:()=>config.value=true},'客户端配置'),
 h(Field,{modelValue:icon.value,'onUpdate:modelValue':v=>icon.value=v,provider:'openai',disabled:false}),
 h('div',{'data-icons':true},['openai','xai','antigravity'].map(provider=>h(Icons,{provider,platformIcon:icon.value}))),
 h(Color,{modelValue:first.value,'onUpdate:modelValue':v=>first.value=v,label:'颜色一'}),
 h(Color,{modelValue:second.value,'onUpdate:modelValue':v=>second.value=v,label:'颜色二',allowAlpha:true}),
 h(Modal,{modelValue:opened.value,'onUpdate:modelValue':v=>opened.value=v,title:'编辑',size:'sm'}, {default:()=>[
 h(Input,{'aria-label':'前一项'}),
 h(Picker,{options,modelValue:value.value,'onUpdate:modelValue':v=>value.value=v,'aria-label':'测试图标'}),
 h(Input,{'aria-label':'后一项'}),
 ],footer:()=>h('button',{onClick:()=>opened.value=false},'完成')}),
 h(Config,{modelValue:config.value,'onUpdate:modelValue':v=>config.value=v,apiKey:{name:'Fixture',key:'synthetic-client-key'},apiBaseUrl:'https://gateway.example/v1',onCopy:v=>copied.value=v})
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
      name: 'platform-icons-regression',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/icon-qa.js' ? '\0icon-qa' : undefined },
      load(id) { return id === '\0icon-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true })
      try {
        for (const width of [1280, 390]) {
          const page = await browser.newPage({ viewport: { width, height: 760 }, reducedMotion: 'reduce' })
          page.setDefaultTimeout(15000)
          const errors = []
          page.on('pageerror', error => errors.push(error.message))
          await page.route('**/*', (route) => {
            const url = new URL(route.request().url())
            assert.equal(url.origin, base)
            assert.ok(!url.pathname.includes('/api/'))
            if (url.pathname === '/qa')
              return route.fulfill({ contentType: 'text/html', body: '<div id="app"></div><script type="module" src="/icon-qa.js"></script>' })
            return route.continue()
          })
          await page.goto(`${base}/qa`)
          await page.locator('[data-icons] svg').first().waitFor()
          assert.equal(await page.locator('[data-icons] svg').count(), 3)
          assert.equal((await page.locator('[data-provider-select]').textContent()).includes(':class='), false, 'provider selector must not render a misplaced directive as text')
          const labeledProviders = page.getByRole('radiogroup', { name: '平台文字模式', exact: true })
          assert.match(await labeledProviders.getAttribute('class'), /provider-fallthrough/)
          assert.match(await labeledProviders.textContent(), /Codex/)
          const iconProviders = page.getByRole('radiogroup', { name: '平台图标模式', exact: true })
          await iconProviders.getByRole('radio', { name: 'xAI', exact: true }).click()
          assert.equal(await page.evaluate(() => window.qa.provider.value), 'xai')
          const providerSvg = iconProviders.getByRole('radio', { name: 'xAI', exact: true }).locator('svg')
          await providerSvg.waitFor()
          assert.equal(await providerSvg.evaluate(el => getComputedStyle(el).width), '13px')

          const custom = page.getByRole('button', { name: '账号图标', exact: true })
          await custom.click()
          await page.getByRole('textbox', { name: '搜索图标', exact: true }).fill('DeepSeek')
          await page.getByRole('grid').getByRole('button', { name: 'DeepSeek', exact: true }).click()
          assert.equal(await page.evaluate(() => window.qa.icon.value), 'DeepSeek')
          await page.getByRole('button', { name: '恢复默认', exact: true }).click()
          assert.equal(await page.evaluate(() => window.qa.icon.value), undefined)
          const errorIds = new Set()
          for (const [label, inputName, valid, key, expected] of [
            ['颜色一', 'HEX 颜色', '#123456', 'first', '#123456'],
            ['颜色二', 'RGBA 颜色', 'rgba(18, 52, 86, 0.5)', 'second', '#12345680'],
          ]) {
            await page.getByRole('button', { name: label, exact: true }).click()
            const colorDialog = page.getByRole('dialog', { name: label, exact: true })
            const colorInput = colorDialog.getByRole('textbox', { name: inputName, exact: true })
            await colorInput.fill('invalid')
            await colorInput.press('Enter')
            const errorId = await colorInput.getAttribute('aria-describedby')
            assert.ok(errorId && !errorIds.has(errorId), 'color errors have per-instance IDs')
            errorIds.add(errorId)
            assert.equal(await page.locator(`[id="${errorId}"]`).count(), 1)
            await colorInput.fill(valid)
            await colorInput.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
            assert.equal(await colorDialog.isVisible(), true, 'composition cannot confirm a color')
            await colorInput.dispatchEvent('keydown', { key: 'Enter', keyCode: 229 })
            assert.equal(await colorDialog.isVisible(), true)
            await colorInput.press('Enter')
            await colorDialog.waitFor({ state: 'hidden' })
            assert.equal(await page.evaluate(key => window.qa[key].value, key), expected)
          }
          for (const theme of ['light', 'dark']) {
            await page.evaluate(theme => window.qa.theme(theme), theme)
            await page.getByRole('button', { name: '编辑图标', exact: true }).click()
            const dialog = page.getByRole('dialog', { name: '编辑', exact: true })
            const trigger = dialog.getByRole('button', { name: '测试图标', exact: true })
            await trigger.click()
            const search = page.getByRole('textbox', { name: '搜索图标', exact: true })
            const picker = page.getByRole('dialog', { name: '测试图标', exact: true })
            await search.waitFor()
            const grid = picker.getByRole('grid')
            const columns = await grid.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length)
            assert.equal(await grid.getAttribute('aria-colcount'), String(columns))
            assert.equal(await grid.getAttribute('aria-rowcount'), String(Math.ceil(65 / columns)))
            assert.equal(await grid.getByRole('row').count(), 7)
            assert.equal(await grid.getByRole('button').count(), columns * 7)
            await search.fill('图标 3')
            await search.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
            assert.equal(await picker.isVisible(), true, 'IME Enter must not select')
            await search.dispatchEvent('keydown', { key: 'Enter', keyCode: 229 })
            assert.equal(await picker.isVisible(), true, 'legacy IME Enter must not select')
            await search.fill('')
            await page.keyboard.press('ArrowDown')
            assert.equal(await page.getByRole('button', { name: '图标 0', exact: true }).evaluate(el => el === document.activeElement), true)
            await page.keyboard.press('ArrowRight')
            assert.equal(await page.getByRole('button', { name: '图标 2', exact: true }).evaluate(el => el === document.activeElement), true)
            await page.getByRole('tooltip').waitFor()
            await picker.evaluate((el) => {
              const scroll = [...el.querySelectorAll('*')].find(item => item.scrollHeight > item.clientHeight && getComputedStyle(item).overflowY === 'auto')
              if (!scroll)
                throw new Error('missing icon scroll container')
              scroll.scrollTop = 80
            })
            await page.getByRole('tooltip').waitFor({ state: 'detached' })
            await page.keyboard.press('Control+End')
            const last = page.getByRole('button', { name: '图标 64', exact: true })
            assert.equal(await last.evaluate(el => el === document.activeElement), true)
            const bounds = await picker.boundingBox()
            const triggerBounds = await trigger.boundingBox()
            assert.ok(Math.abs(bounds.width - triggerBounds.width) <= 1)
            assert.ok(bounds.y >= 7 && bounds.y + bounds.height <= 753)
            await page.keyboard.press('Enter')
            assert.equal(await page.evaluate(() => window.qa.value.value), '64')
            await trigger.click()
            await page.keyboard.press('Escape')
            assert.equal(await dialog.isVisible(), true)
            await picker.waitFor({ state: 'hidden' })
            await trigger.click()
            await page.keyboard.press('Tab')
            assert.equal(await dialog.getByRole('textbox', { name: '后一项' }).evaluate(el => el === document.activeElement), true)
            await page.screenshot({ path: `${output}/platform-icons-${engine}-${width}-${theme}.png` })
            await dialog.getByRole('button', { name: '完成', exact: true }).click()
            await dialog.waitFor({ state: 'hidden' })
            await page.evaluate(() => {
              window.qa.value.value = undefined
            })
          }
          await page.setViewportSize({ width, height: 640 })
          await page.getByRole('button', { name: '客户端配置', exact: true }).click()
          const config = page.getByRole('dialog').filter({ hasText: '~/.codex/config.toml' })
          await config.waitFor()
          const copyButtons = config.getByRole('button', { name: '复制', exact: true })
          assert.equal(await copyButtons.count(), 2, 'Codex auth.json compatibility is preserved')
          for (let index = 0; index < 2; index++) {
            const button = copyButtons.nth(index)
            const bounds = await button.boundingBox()
            assert.ok(bounds.y >= 0 && bounds.y + bounds.height <= 640)
            await button.click()
            assert.ok(await page.evaluate(() => window.qa.copied.value.length > 0))
          }
          assert.ok(await config.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
          await page.screenshot({ path: `${output}/client-config-${engine}-${width}.png` })
          assert.deepEqual(errors, [])
          await page.close()
        }
      }
      finally { await browser.close() }
    }
    process.stdout.write('PASS: custom/default icons, lazy grid, IME, keyboard, tooltip scrolling, nested dialog, client copy; Chromium/WebKit desktop/mobile light/dark\n')
  }
  finally { await server.close() }
}
main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
