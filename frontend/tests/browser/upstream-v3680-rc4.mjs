import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import { createApp, h, ref } from 'vue'
import { createPinia } from 'pinia'
import { createRouter, createMemoryHistory, RouterView } from 'vue-router'
import { i18n, setLocale } from '/src/i18n'
import Layout from '/src/layout/index.vue'
import Nav from '/src/components/base/BaseSidebar/components/SidebarNav.vue'
import Modal from '/src/components/base/BaseModal/index.vue'
import Select from '/src/components/base/BaseSelect.vue'
import Popover from '/src/components/base/BasePopover.vue'
import { useThemeStore } from '/src/stores/modules/theme.ts'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const pinia = createPinia()
const selected = ref([])
const open = ref(false)
const items = [
  {index:'group',label:'Group',children:[{index:'only',label:'Only'}]},
  {index:'blocked',label:'Blocked',children:[{index:'off',label:'Off',disabled:true}]},
  {index:'more',label:'More',children:[{index:'one',label:'One'},{index:'two',label:'Two',disabled:true},{index:'three',label:'Three'}]},
  {index:'next',label:'Next'},
]
const content = { render: () => h('div', {}, [
  h('div',{style:'width:70px;height:184px'},[h(Nav,{items,collapse:true,defaultActive:'',defaultOpeneds:[],navigationLabel:'Fixture',onSelect:(item,path)=>selected.value.push([item,path])})]),
  h('button',{id:'launch',onClick:()=>{open.value=true}},'Launch'),
  h(Modal,{title:'Settings',modelValue:open.value,'onUpdate:modelValue':v=>open.value=v},()=>[
    h(Select,{options:[{label:'Value',value:1}],'aria-label':'Choice'}),
    h(Popover,{role:'dialog'},{trigger:()=>h('button',{id:'hint'},'Hint'),default:()=>h('button',{id:'inside'},'Inside')}),
  ]),
  h('div',{style:'height:2000px'}),
]) }
const router = createRouter({history:createMemoryHistory(),routes:[{path:'/',component:Layout,children:[{path:'',name:'dashboard',component:content},{path:'accounts',name:'accounts',component:content}]}]})
const app = createApp(RouterView).use(pinia).use(i18n).use(router)
await router.isReady()
useThemeStore(pinia).initializeTheme()
app.mount('#app')
window.qa = {selected,open,router,theme:useThemeStore(pinia)}
`

async function main() {
  const browserName = process.env.QA_BROWSER || 'chromium'
  const playwright = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const output = process.env.QA_OUTPUT_DIR
  if (output)
    await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'isolated-rc4',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/rc4.js' ? '\0rc4' : undefined },
      load(id) { return id === '\0rc4' ? entry : undefined },
    }],
  })
  let browser
  try {
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await playwright[browserName].launch()
    for (const width of [1440, 390]) {
      const page = await browser.newPage({ viewport: { width, height: 845 }, reducedMotion: 'no-preference', colorScheme: 'light' })
      page.setDefaultTimeout(6000)
      const errors = []
      page.on('pageerror', error => errors.push(error.message))
      await page.clock.setFixedTime(new Date('2026-12-24T12:00:00Z'))
      await page.route('**/*', (route) => {
        const url = new URL(route.request().url())
        assert.equal(url.origin, base)
        if (url.pathname === '/qa')
          return route.fulfill({ contentType: 'text/html', body: '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/rc4.js"></script></html>' })
        return route.continue()
      })
      await page.goto(`${base}/qa`, { timeout: 60000 })
      assert.deepEqual(errors, [])
      const scene = page.locator('main > .ambient')
      await scene.waitFor()
      assert.equal(await scene.locator('svg').count(), 16)
      const box = await scene.boundingBox()
      const scroll = page.locator('.page-content')
      assert.ok(await scroll.evaluate((el) => {
        const viewport = el.closest('[tabindex="0"]')
        viewport.scrollTop = 680
        return viewport.scrollTop > 500
      }))
      assert.deepEqual(await scene.boundingBox(), box)
      await scroll.evaluate(el => el.closest('[tabindex="0"]').scrollTop = 0)
      if (output)
        await page.screenshot({ path: `${output}/layout-${width}.png` })
      await page.evaluate(() => {
        window.qa.theme.activeFestival = 'spring'
      })
      assert.equal(await scene.locator('svg').count(), 0)
      assert.equal(await scene.evaluate(el => getComputedStyle(el).getPropertyValue('--spark').trim()), '#ec9200')
      await page.emulateMedia({ reducedMotion: 'reduce' })
      await scene.waitFor({ state: 'detached' })
      await page.emulateMedia({ reducedMotion: 'no-preference' })
      const nav = page.getByRole('navigation', { name: 'Fixture' })
      const shortcut = nav.getByRole('button', { name: 'Only' })
      await shortcut.hover()
      await page.getByRole('tooltip').getByText('Only').waitFor()
      await shortcut.click()
      assert.equal(await nav.getByRole('button', { name: 'Off' }).isDisabled(), true)
      const more = nav.getByRole('button', { name: 'More' })
      await more.click()
      assert.equal(await page.getByRole('button', { name: 'Two' }).isDisabled(), true)
      await page.getByRole('button', { name: 'One' }).click()
      assert.deepEqual(await page.evaluate(() => window.qa.selected.value), [['only', ['group', 'only']], ['one', ['more', 'one']]])
      const group = page.getByRole('group', { name: 'More' })
      const focused = async locator => assert.equal(await locator.evaluate(el => el === document.activeElement), true, `Expected focus on ${locator}`)
      const one = group.getByRole('button', { name: 'One' })
      const three = group.getByRole('button', { name: 'Three' })
      await page.mouse.move(width - 2, 1)
      await group.waitFor({ state: 'hidden' })
      await more.press('Enter')
      await group.waitFor()
      await focused(one)
      await page.keyboard.press('ArrowDown')
      await focused(three)
      await page.keyboard.press('Escape')
      await focused(more)
      await group.waitFor({ state: 'hidden' })
      await more.press('ArrowUp')
      await focused(three)
      await page.keyboard.press('Tab')
      await focused(nav.getByRole('button', { name: 'Next' }))
      await group.waitFor({ state: 'hidden' })
      await page.keyboard.press('Shift+Tab')
      await focused(more)
      await group.waitFor()
      await page.keyboard.press('Enter')
      await focused(one)
      await page.keyboard.press('End')
      await focused(three)
      await page.keyboard.press('Home')
      await focused(one)
      await page.keyboard.press('ArrowUp')
      await page.keyboard.press('Space')
      await group.waitFor({ state: 'hidden' })
      await focused(more)
      assert.deepEqual(await page.evaluate(() => window.qa.selected.value.slice(2)), [['three', ['more', 'three']]])
      for (const popup of ['[role=combobox]', '#hint']) {
        await page.locator('#launch').focus()
        await page.locator('#launch').press('Enter')
        await page.locator(popup).click()
        const floating = page.locator(popup === '#hint' ? '#inside' : '[role=listbox]')
        await floating.waitFor()
        await page.evaluate(() => {
          window.qa.open.value = false
        })
        assert.equal(await floating.evaluateAll(nodes => nodes.every(el => el.closest('[inert]'))), true, `Floating ${popup} outlived modal`)
        await floating.waitFor({ state: 'detached' })
        await page.waitForFunction(() => document.activeElement?.id === 'launch')
      }
      if (width < 961)
        await page.locator('.app-topbar [aria-haspopup=dialog]').click()
      const sidebar = page.locator('aside:visible')
      await sidebar.waitFor()
      assert.equal(await sidebar.locator('nav button:visible').count(), 11)
      for (const collapsed of width < 961 ? [false] : [false, true, false]) {
        if (await sidebar.locator('.sidebar-actions').evaluate(el => el.classList.contains('is-collapsed')) !== collapsed)
          await sidebar.locator('[data-sidebar-toggle]').click()
        await page.waitForFunction(size => [...document.querySelectorAll('aside')].some(el => el.offsetWidth === size), collapsed ? 88 : 251)
        await sidebar.evaluate(async (el) => {
          const root = el.closest('.mobile-sidebar-panel') ?? el
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
          await Promise.all(root.getAnimations({ subtree: true }).filter(a => a instanceof CSSTransition).map(a => a.finished.catch(() => null)))
        })
        const rects = await sidebar.locator('.sidebar-buttons > *:visible').evaluateAll(nodes => nodes.map(el => el.getBoundingClientRect().toJSON()))
        assert.equal(rects.length, 5)
        for (const [i, box] of rects.entries()) {
          const details = JSON.stringify({ width, collapsed, i, rects })
          assert.ok(box.x >= 0 && box.right <= width && box.y >= 0 && box.bottom <= 845, details)
          assert.ok(rects.slice(i + 1).every(other => collapsed ? other.y >= box.bottom : other.x >= box.right), details)
        }
      }
      await sidebar.locator('nav button').nth(1).click()
      await page.waitForFunction(() => window.qa.router.currentRoute.value.path === '/accounts')
      if (width < 961)
        await sidebar.waitFor({ state: 'hidden' })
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
