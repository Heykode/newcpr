import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import {createApp,h,ref} from 'vue'
import {i18n,setLocale} from '/src/i18n'
import {resolveTheme,applyResolvedTheme} from '/src/theme'
import Form from '/src/components/base/BaseForm/index.vue'
import Input from '/src/components/base/BaseInput.vue'
import Select from '/src/components/base/BaseSelect.vue'
import Switch from '/src/components/base/BaseSwitch.vue'
import Profile from '/src/components/request-profile/index.vue'
import ProxyCell from '/src/views/accounts/components/AccountProxyCell.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const theme=new URL(location.href).searchParams.get('theme')
applyResolvedTheme(document.documentElement,resolveTheme(theme,'qianxing','#1677ff'))
const disabled=ref(false),updates=ref({})
const exit={exitIpv4:'192.0.2.1',exitIpv6:null}
const proxy={...exit,enabled:true,name:'Test',lastTestSuccess:true,detectedLocation:{...exit,location:{country:'JP',city:'Tokyo',timezone:'Asia/Tokyo'}}}
const accounts=[
  {outboundProxySummary:proxy},
  {outboundProxySummary:{...proxy,enabled:false}},
  {requestProxySource:'mihomo',outboundProxySummary:proxy},
  {requestProxySource:'proxy_pool',effectiveEgressMode:'fixed_ipv6_reuse'},
  ...['unchanged','fixed_ipv6_fresh','random_ipv6_reuse',null].map(effectiveEgressMode=>({provider:'openai',effectiveEgressMode})),
]
createApp({render:()=>h('main',{style:'padding:16px;max-width:800px;margin:auto;display:grid;grid-template-columns:minmax(0,1fr);gap:24px'},[
 h('button',{id:'toggle',onClick:()=>disabled.value=!disabled.value},'Toggle'),
 h(Form,{disabled:disabled.value},()=>[
  h(Input,{placeholder:'inherited'}),h(Input,{placeholder:'override',disabled:false}),
  h(Select,{options:[{label:'One',value:1}]}),
  h('div',{style:'zoom:1.125'},h(Switch,{modelValue:true,width:57,label:'Test'})),
 ]),
 h('div',{id:'proxies'},accounts.map(account=>h(ProxyCell,{account}))),
 h(Profile,{provider:'xai',allowInherit:true,updates:updates.value,'onUpdate:updates':v=>updates.value=v}),
 h('output',{hidden:true},JSON.stringify(updates.value)),
])}).use(i18n).mount('#app')
`

async function verify(page, base, theme) {
  const errors = []
  const previews = []
  page.on('pageerror', error => errors.push(error.message))
  page.setDefaultTimeout(12000)
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url())
    assert.equal(url.origin, base)
    if (url.pathname === '/qa')
      return route.fulfill({ contentType: 'text/html', body: '<div id="app"></div><script type="module" src="/controls-qa.js"></script>' })
    const path = url.pathname.replace(/^\/dev\//, '/')
    if (path === '/api/admin/settings/client-profiles') {
      assert.equal(url.searchParams.get('provider'), 'xai')
      return route.fulfill({ json: {
        globalConfiguration: { mode: 'passthrough' },
        passthroughConfiguration: { mode: 'passthrough' },
        defaults: { versionMode: 'latest', clientVersion: null, clientIdentifier: 'cli', clientMode: 'headless', targetOs: 'linux', targetArch: 'x86_64' },
      } })
    }
    if (path === '/api/admin/settings/client-profiles/preview') {
      previews.push(route.request().postDataJSON().configuration)
      return route.fulfill({ json: { versionSource: 'custom', source: 'override', userAgent: 'Preview' } })
    }
    assert.ok(!path.startsWith('/api/'))
    return route.continue()
  })
  await page.goto(`${base}/qa?theme=${theme}`)
  const radio = name => page.getByRole('radio', { name, exact: true })
  const output = async () => JSON.parse(await page.locator('output').textContent())
  await radio('透传').waitFor({ timeout: 30000 })
  const select = page.locator('form [role=combobox]')
  await select.click()
  await page.getByRole('listbox').waitFor()
  await page.locator('#toggle').evaluate(el => el.click())
  await page.getByRole('listbox').waitFor({ state: 'hidden' })
  assert.ok(await select.isDisabled())
  assert.ok(await page.getByPlaceholder('inherited').isDisabled())
  assert.ok(await page.getByPlaceholder('override').isEnabled())
  const toggle = page.getByRole('switch')
  assert.ok(await toggle.isDisabled())
  const gap = await toggle.evaluate((el) => {
    const track = el.nextElementSibling
    return track.getBoundingClientRect().right - track.lastElementChild.getBoundingClientRect().right
  })
  assert.ok(gap >= 1 && gap <= 4, `Switch gap: ${gap}`)
  const cells = page.locator('#proxies button')
  await page.waitForFunction(() => document.querySelector('#proxies img')?.naturalWidth > 0)
  assert.equal(await page.locator('#proxies img').count(), 1)
  const expectedLabels = [/Tokyo/, /部署默认出口/, /Mihomo/, /普通代理池/, /部署默认出口/, /固定 IPv6 · 新建连接/, /轮询 IPv6 · 复用连接/, /出口策略未知/]
  for (const [index, expected] of expectedLabels.entries()) {
    await cells.nth(index).click()
    const tooltip = page.getByRole('tooltip')
    await tooltip.waitFor()
    assert.match(await tooltip.textContent(), expected)
    if (index > 0)
      assert.doesNotMatch(await tooltip.textContent(), /Tokyo|192\.0\.2\.1/)
    if ([2, 3, 5, 6, 7].includes(index))
      assert.doesNotMatch(await tooltip.textContent(), /部署默认出口|直连/)
    if (index === 3)
      assert.doesNotMatch(await tooltip.textContent(), /IPv6/)
    await page.keyboard.press('Escape')
    await tooltip.waitFor({ state: 'hidden' })
  }
  assert.equal(await radio('保留').getAttribute('aria-checked'), 'true')
  await radio('独立配置').click()
  await page.locator('main > div:not(#proxies) [role=combobox]').click()
  await page.getByRole('option', { name: '自定义版本' }).click()
  const version = page.getByPlaceholder(/1\.0\.13/)
  await version.fill('1.2.3')
  await page.getByText('Preview', { exact: true }).waitFor()
  assert.equal(previews.at(-1).clientVersion, '1.2.3')
  await radio('透传').click()
  assert.deepEqual(await output(), { xai: { mode: 'passthrough' } })
  assert.ok(await version.isDisabled())
  await page.getByText('沿用请求中的客户端标识和版本').waitFor()
  await radio('独立配置').click()
  assert.equal(await version.inputValue(), '1.2.3')
  await radio('全局配置').click()
  assert.deepEqual(await output(), { xai: null })
  await page.getByText('沿用请求中的客户端标识和版本').waitFor()
  await radio('保留').click()
  assert.deepEqual(await output(), {})
  await radio('透传').click()
  await page.waitForTimeout(350)
  assert.ok(previews.every(value => value && !value.mode))
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false)
  assert.deepEqual(errors, [])
}

async function main() {
  const runtime = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'upstream-v3660-controls',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/controls-qa.js' ? '\0controls-qa' : undefined },
      load(id) { return id === '\0controls-qa' ? entry : undefined },
    }],
  })
  await server.listen()
  try {
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true })
      try {
        for (const theme of ['light', 'dark']) {
          for (const width of [1280, 390]) {
            const page = await browser.newPage({ viewport: { width, height: 950 }, reducedMotion: 'reduce' })
            await verify(page, base, theme)
            await page.screenshot({ path: `${output}/controls-${engine}-${theme}-${width}.png`, fullPage: true })
            await page.close()
            process.stdout.write(`PASS ${engine} ${theme} ${width}: profile, proxy and form controls\n`)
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
