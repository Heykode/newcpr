import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

async function checkOverrideSources(page) {
  const button = name => page.getByRole('button', { name, exact: true })
  const radio = name => page.getByRole('radio', { name, exact: true })
  const profile = name => page.getByRole('radio', { name }).click()
  const radius = page.getByRole('spinbutton', { name: '卡片圆角', exact: true })
  const surface = async () => {
    await radio('组件').click()
    await page.getByRole('option', { name: /Surface/ }).click()
    await radius.waitFor()
  }
  const saveAndReload = async () => {
    await button('保存并应用').click()
    await button('已保存').waitFor()
    await page.reload()
    await radio('全局').waitFor()
  }
  const background = () => page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--cp-color-bg-container').trim())
  const confirmBackground = async (expected, value) => {
    await button('编辑 基础背景色').click()
    const hex = page.getByRole('textbox', { name: 'HEX 颜色' })
    await hex.waitFor()
    assert.equal(await hex.inputValue(), expected)
    await hex.fill(value)
    await hex.press('Enter')
    await hex.waitFor({ state: 'hidden' })
  }

  await button('恢复默认').click()
  await radio('浅色').click()
  await profile(/星津夜航/)
  await confirmBackground('#FFFFFF', '#FFFFFF')
  await button('重置基础背景色').waitFor()
  await profile(/千行暖白/)
  await saveAndReload()
  assert.equal(await background(), '#FFFFFF')
  await button('重置基础背景色').click()
  await confirmBackground('#FFFEFA', '#DDEEFF')
  await confirmBackground('#DDEEFF', '#FFFFFF')
  await button('重置基础背景色').click()
  await saveAndReload()
  assert.equal(await background(), '#FFFEFA')

  await profile(/星津夜航/)
  await surface()
  await radius.fill('8')
  await radio('全局').click()
  await profile(/粉墙回廊/)
  await saveAndReload()
  await profile(/水墨江汀/)
  await surface()
  assert.equal(await radius.inputValue(), '8')
  await button('撤销草稿').click()
  await button('重置卡片圆角').click()
  assert.equal(await radius.inputValue(), '8')
  await saveAndReload()
  await profile(/水墨江汀/)
  await surface()
  assert.equal(await radius.inputValue(), '6')
}

async function main() {
  const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}) })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{ name: 'isolated-theme-preview', configResolved(config) { config.server.proxy = {} } }],
  })
  await server.listen()
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-theme-preview-qa'
  await mkdir(output, { recursive: true })
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' })
  const errors = []
  page.on('pageerror', (error) => {
    errors.push(error.message)
  })
  page.on('console', (message) => {
    if (message.type() === 'error')
      console.error(message.text())
  })
  await page.route(/\/(?:dev\/)?api\//, (route) => {
    const path = new URL(route.request().url()).pathname.replace(/^\/dev(?=\/)/, '')
    if (!path.startsWith('/api/'))
      return route.continue()
    return route.fulfill({ contentType: 'application/json', body: JSON.stringify({ code: 200, message: 'ok', data: { authenticated: true, items: [], version: 'test' } }) })
  })
  let releasePreview
  const previewGate = new Promise((resolve) => {
    releasePreview = resolve
  })
  let requestedPreview
  const requested = new Promise((resolve) => {
    requestedPreview = resolve
  })
  await page.route(/\/ThemeDashboardPreview\.vue(?:\?|$)/, async (route) => {
    requestedPreview()
    await previewGate
    await route.continue()
  })
  let requestTimeout
  try {
    await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/theme`, { waitUntil: 'domcontentloaded' })
    await Promise.race([requested, new Promise((_, reject) => {
      requestTimeout = setTimeout(() => reject(new Error(`No preview request at ${page.url()}`)), 20000)
    })])
    clearTimeout(requestTimeout)
    await page.locator('[data-theme-preview-stage]').waitFor({ state: 'visible' })
    assert.equal((await page.locator('[data-theme-preview-board]').textContent()).trim(), '', 'canvas appears before preview module completes')
    releasePreview()
    await page.waitForFunction(() => document.querySelector('[data-theme-preview-shadow-host]')?.shadowRoot?.querySelector('[data-theme-preview-board]')?.textContent.trim().length > 20)
    await page.getByRole('radio', { name: '组件概览', exact: true }).click()
    await page.locator('[data-theme-preview-board] h1').waitFor()
    const styleCount = await page.locator('[data-theme-preview-shadow-host]').evaluate(host => host.shadowRoot.querySelector('style[data-theme-preview-styles]').textContent.length)
    assert.ok(styleCount > 1000, 'lazy preview keeps application styles in the shadow tree')
    for (const width of [1440, 1120, 820, 390]) {
      await page.setViewportSize({ width, height: 1000 })
      const narrow = await page.locator('.theme-workbench').evaluate(el => el.clientWidth < 760)
      const open = page.getByRole('button', { name: '预览', exact: true })
      assert.equal(await open.isVisible(), narrow)
      if (narrow)
        await open.click()
      else
        assert.equal(await page.locator('.theme-workbench-body > aside').evaluate(el => el.offsetWidth), 370)
      await page.evaluate(() => document.fonts.ready)
      await page.waitForFunction(() => {
        const stage = document.querySelector('[data-theme-preview-stage]')
        return stage && stage.offsetWidth <= stage.parentElement.clientWidth && stage.offsetWidth > 0
      })
      await page.getByRole('radio', { name: '组件概览', exact: true }).click()
      await page.locator('[data-theme-preview-board] h1').waitFor({ state: 'visible' })
      await page.screenshot({ path: `${output}/theme-${width}.png`, fullPage: true })
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1))
      if (narrow)
        await page.getByRole('button', { name: '编辑', exact: true }).click()
    }
    const stored = { themeMode: 'light', themePreset: 'default', themeColor: 'relay-blue', customThemeColor: '#5983F4', themeCustomization: {} }
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.evaluate(value => localStorage.setItem('codex-proxy-rs-theme', JSON.stringify(value)), {
      ...stored,
      themeDesignVersion: 1,
      themePreset: 'soft',
      themeCustomization: { seed: { fontSize: 16 }, component: { cardBorderRadius: 13 }, tokenOverrides: { '--cp-input-bg': '#ABCDEF80' } },
    })
    await page.reload()
    await page.getByRole('radio', { name: /水墨江汀/ }).click()
    await page.getByRole('radio', { name: '深色', exact: true }).click()
    assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'light')
    await page.getByRole('button', { name: '撤销草稿', exact: true }).click()
    assert.equal(await page.getByRole('radio', { name: /星津夜航/ }).getAttribute('aria-checked'), 'true')
    await page.getByRole('radio', { name: /粉墙回廊/ }).click()
    await page.getByRole('button', { name: '保存并应用', exact: true }).click()
    await page.reload()
    await page.waitForFunction(() => document.documentElement.dataset.themeColor === 'signal-violet')
    const saved = await page.evaluate(() => JSON.parse(localStorage.getItem('codex-proxy-rs-theme')))
    assert.equal(saved.themePreset, 'soft')
    assert.equal(saved.themeCustomization.seed.fontSize, 16)
    assert.equal(saved.themeCustomization.seed.controlHeight, 42)
    assert.equal(saved.themeCustomization.component.cardBorderRadius, 13)
    assert.equal(saved.themeCustomization.tokenOverrides['--cp-input-bg'], '#ABCDEF80')
    assert.equal(Object.hasOwn(saved, 'activeFestival'), false)
    await checkOverrideSources(page)
    for (const [value, expected] of [
      [stored, 'qianxing'],
      [{ ...stored, themeCustomization: { seed: { colorBgBase: '#FFF4E0' } } }, 'relay-blue'],
      [{ ...stored, themeDesignVersion: 1 }, 'relay-blue'],
      [{ ...stored, themeColor: 'graphite' }, 'graphite'],
    ]) {
      await page.evaluate(value => localStorage.setItem('codex-proxy-rs-theme', JSON.stringify(value)), value)
      await page.reload()
      await page.waitForFunction(expected => document.documentElement.dataset.themeColor === expected, expected)
      const persisted = await page.evaluate(() => JSON.parse(localStorage.getItem('codex-proxy-rs-theme')))
      assert.equal(persisted.themeDesignVersion, 1)
      assert.deepEqual(persisted.themeCustomization, value.themeCustomization)
    }
    assert.deepEqual(errors, [])
    process.stdout.write(`${JSON.stringify({ result: 'passed', output })}\n`)
  }
  finally {
    clearTimeout(requestTimeout)
    releasePreview()
    await browser.close()
    await server.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
