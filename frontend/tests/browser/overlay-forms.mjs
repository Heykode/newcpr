import assert from 'node:assert/strict'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import { createApp, h, ref } from 'vue'
import Modal from '/src/components/base/BaseModal/index.vue'
import Help from '/src/components/HelpPopover.vue'
import Segmented from '/src/components/base/BaseSegmented.vue'
import Switch from '/src/components/base/BaseSwitch.vue'
import Checkbox from '/src/components/base/BaseCheckbox.vue'
import Radio from '/src/components/base/BaseRadio.vue'
import ProviderSelect from '/src/components/ProviderSelect.vue'
import Select from '/src/components/base/BaseSelect.vue'
import { applyResolvedTheme, resolveTheme } from '/src/theme/index.ts'
import '/src/styles/index.css'
const open = ref(false), busy = ref(false), selected = ref('7'), width = ref('100%')
const provider = ref('openai')
const options = Array.from({length:8}, (_,i) => ({label:'分组 '+i,value:String(i)}))
const mode = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
const primary = resolveTheme(mode, 'qianxing', '#1677ff').tokens['--cp-color-primary']
applyResolvedTheme(document.documentElement, resolveTheme(mode, 'qianxing', '#1677ff', {
  tokenOverrides: {'--cp-button-primary-color':primary, '--cp-button-primary-bg':'#FFFFFF'},
}))
createApp({render: () => h('main', [
  h('button', {onClick: () => open.value = true}, '打开'),
  h(Switch, {modelValue:false, inlinePrompt:true, inactiveText:'关', label:'通知', style:{'--cp-switch-unchecked-color':'#123456'}}),
  h('div', {id:'choices'}, [
    h(Checkbox, {indeterminate:true, label:'mixed'}),
    ...[{}, {disabled:true}, {'aria-invalid':true}].flatMap(props => [
      h(Checkbox, {...props, modelValue:true, label:'check'}),
      h(Radio, {...props, modelValue:'one', value:'one', label:'radio'}),
    ]),
  ]),
  h(Modal, {title:'编辑', modelValue:open.value, 'onUpdate:modelValue': v => open.value = v}, {default: () => [
    h(Help, {label:'说明',content:'帮助内容',hoverDelay:3000}),
    h(Select, {options,modelValue:'1','aria-label':'选择'}),
    h('div', {style:{width:width.value}}, h(Segmented, {options, modelValue:selected.value})),
    h(ProviderSelect, {class:'w-full', size:'lg', ariaLabel:'账号平台', leadingOption:{value:'batch',label:'批量导入'},modelValue:provider.value,'onUpdate:modelValue':v => provider.value = v}),
    h('button', {onClick: () => width.value = '160px'}, '缩窄'),
    h('button', {onClick: () => selected.value = '0'}, '回到首项'),
    h('button', {disabled:busy.value,onClick: () => busy.value = true}, '禁用')
  ]})
])}).mount('#app')
`

async function checkChoiceColors(page) {
  const colors = await page.locator('#choices input:is(:checked, :indeterminate)').evaluateAll(inputs => inputs.map((input) => {
    const box = input.nextElementSibling
    const mark = input.indeterminate ? box.firstElementChild : box.lastElementChild
    const style = getComputedStyle(mark)
    const expected = input.disabled ? 'text-disabled' : input.ariaInvalid === 'true' ? 'white' : 'text-light-solid'
    const probe = document.createElement('span')
    probe.style.color = `var(--cp-color-${expected})`
    box.append(probe)
    const foreground = getComputedStyle(probe).color
    probe.remove()
    return {
      background: getComputedStyle(box).backgroundColor,
      actual: input.type === 'radio' ? style.backgroundColor : style.stroke,
      opacity: style.opacity,
      foreground,
    }
  }))
  assert.equal(colors.length, 7)
  for (const { actual, background, foreground, opacity } of colors) {
    assert.equal(opacity, '1')
    assert.equal(actual, foreground)
    assert.notEqual(actual, background)
  }
}

async function main() {
  const runtime = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'overlay-forms',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/qa.js' ? '\0overlay-forms' : undefined },
      load(id) { return id === '\0overlay-forms' ? entry : undefined },
    }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await runtime[engine].launch({ headless: true, executablePath: engine === 'chromium' ? process.env.CHROME_PATH : undefined })
      try {
        for (const width of [320, 390, 1440]) {
          for (const colorScheme of ['light', 'dark']) {
            const page = await browser.newPage({ viewport: { width, height: 800 }, colorScheme, reducedMotion: 'reduce' })
            page.setDefaultTimeout(8000)
            const errors = []
            page.on('pageerror', error => errors.push(error.message))
            await page.route('**/*', (route) => {
              const url = new URL(route.request().url())
              assert.equal(url.origin, base)
              if (url.pathname === '/qa')
                return route.fulfill({ contentType: 'text/html', body: '<div id="app"></div><script type="module" src="/qa.js"></script>' })
              return route.continue()
            })
            // Cold Vite dependency optimization can outlast the interaction timeout.
            await page.goto(`${base}/qa`, { timeout: 60000 })
            const button = name => page.getByRole('button', { name, exact: true })
            assert.equal(await page.getByText('关', { exact: true }).evaluate(el => getComputedStyle(el).color), 'rgb(18, 52, 86)')
            await checkChoiceColors(page)
            await button('打开').focus()
            await page.keyboard.press('Enter')
            const modal = page.getByRole('dialog', { name: '编辑' })
            await modal.waitFor()
            await button('缩窄').click()
            const visible = () => page.waitForFunction(() => {
              const radio = document.querySelector('[role=radio][aria-checked=true]')
              const option = radio.getBoundingClientRect()
              const track = radio.parentElement.getBoundingClientRect()
              return track.width <= 161 && option.left >= track.left - 1 && option.right <= track.right + 1
            })
            await visible()
            await button('回到首项').click()
            await visible()
            const platforms = modal.getByRole('radiogroup', { name: '账号平台' })
            await platforms.getByRole('radio', { name: 'Codex', exact: true }).focus()
            for (const [key, name] of [['ArrowRight', 'Antigravity'], ['End', 'xAI'], ['Home', '批量导入']]) {
              await page.keyboard.press(key)
              const radio = platforms.getByRole('radio', { name, exact: true, checked: true })
              await radio.waitFor()
              assert.ok(await radio.evaluate((el) => {
                const box = el.getBoundingClientRect()
                const track = el.parentElement.getBoundingClientRect()
                return document.activeElement === el && box.left >= track.left - 1 && box.right <= track.right + 1
              }))
            }
            await button('说明').focus()
            await page.keyboard.press('Enter')
            const help = page.getByRole('dialog', { name: '说明' })
            await help.waitFor()
            await page.keyboard.press('Escape')
            await help.waitFor({ state: 'detached' })
            assert.equal(await modal.isVisible(), true)
            await page.getByRole('combobox').focus()
            await page.keyboard.press('ArrowDown')
            await page.getByRole('listbox').waitFor()
            await page.keyboard.press('Escape')
            await page.getByRole('listbox').waitFor({ state: 'detached' })
            await button('禁用').focus()
            await page.keyboard.press('Enter')
            await page.waitForFunction(() => document.activeElement?.getAttribute('role') === 'dialog')
            assert.ok(await modal.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
            await page.keyboard.press('Escape')
            await modal.waitFor({ state: 'detached' })
            assert.ok(await button('打开').evaluate(el => document.activeElement === el))
            assert.deepEqual(errors, [])
            process.stdout.write(`PASS ${engine} ${width} ${colorScheme}\n`)
            await page.close()
          }
        }
      }
      finally {
        await browser.close()
      }
    }
  }
  finally {
    await server.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
