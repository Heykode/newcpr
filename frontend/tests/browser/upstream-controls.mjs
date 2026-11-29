/* eslint-disable no-console -- Isolated browser regression. */
import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

async function main() {
  const browsers = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const server = await createServer({ root: fileURLToPath(new URL('../..', import.meta.url)), server: { host: '127.0.0.1', port: 0 }, plugins: [{
    name: 'isolated-controls',
    configResolved(config) { config.server.proxy = {} },
  }] })
  await server.listen()
  const output = process.env.QA_OUTPUT_DIR || '/tmp/cpr-controls'
  await mkdir(output, { recursive: true })
  try {
    for (const engine of ['chromium', 'webkit']) {
      const browser = await browsers[engine].launch({ headless: true })
      try {
        for (const theme of ['light', 'dark']) {
          const page = await browser.newPage({ viewport: { width: 390, height: 844 }, reducedMotion: 'reduce' })
          const errors = []
          page.on('pageerror', error => errors.push(error.message))
          await page.route('**/api/admin/client-keys/budget-reference-accounts*', route => route.fulfill({ json: { code: 200, message: 'ok', data: { items: [
            { id: 'named', name: 'Named account', email: 'named@example.test', provider: 'openai' },
            { id: 'same', name: 'same@example.test', email: 'same@example.test', provider: 'xai' },
            { id: 'blank', name: '  ', email: 'blank@example.test', provider: 'antigravity' },
            { id: 'identifier', name: '', email: null, provider: 'openai' },
          ], nextCursor: null } } }))
          await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/tests/fixtures/upstream-controls.html?theme=${theme}`)
          await page.getByRole('button', { name: 'Open second', exact: true }).click()
          await page.getByRole('button', { name: 'Remove first', exact: true }).click()
          await page.getByRole('dialog', { name: 'First', exact: true }).waitFor({ state: 'detached' })
          assert.equal(await page.evaluate(() => document.body.style.overflow), 'hidden', 'remaining dialog retains lock')
          await page.keyboard.press('Escape')
          await page.getByRole('dialog', { name: 'Second', exact: true }).waitFor({ state: 'hidden' })
          assert.notEqual(await page.evaluate(() => document.body.style.overflow), 'hidden')
          const textarea = page.getByRole('textbox', { name: 'Autosize', exact: true })
          await textarea.fill('Long line\n'.repeat(12))
          const tall = await textarea.evaluate(el => el.getBoundingClientRect().height)
          await textarea.fill('Short')
          await page.waitForFunction(tall => document.querySelector('textarea').getBoundingClientRect().height < tall, tall)
          const select = page.getByRole('combobox', { name: 'Search choice', exact: true })
          assert.equal(await page.getByText('Hidden description', { exact: true }).count(), 0)
          const edge = await select.evaluate((el) => {
            const container = el.closest('[class*="input"], [role="combobox"]') || el
            return { shadow: getComputedStyle(container).boxShadow, edge: getComputedStyle(document.documentElement).getPropertyValue('--cp-input-edge-color') }
          })
          assert.equal(edge.edge.trim(), 'transparent')
          await select.click()
          await page.getByRole('option', { name: /One/ }).waitFor()
          await page.keyboard.press('Escape')
          const reference = page.getByRole('region', { name: 'Reference fixture' }).getByRole('combobox')
          await reference.click()
          await page.getByRole('option', { name: /Named account/ }).waitFor()
          assert.equal((await page.getByRole('option', { name: /same@example.test/ }).textContent()).split('same@example.test').length - 1, 1)
          assert.equal((await page.getByRole('option', { name: /blank@example.test/ }).textContent()).split('blank@example.test').length - 1, 1)
          await page.getByRole('option', { name: /identifier/ }).click()
          assert.equal(await reference.getAttribute('placeholder'), 'identifier')
          const usage = page.getByRole('region', { name: 'Usage fixture' })
          const failure = usage.getByRole('button')
          assert.match(await failure.textContent(), /^\s*upstream_capacity_unavailable/)
          assert.ok(!(await failure.textContent()).includes('Raw upstream fixture'))
          await failure.click()
          await page.getByText('Raw upstream fixture', { exact: true }).waitFor()
          await page.keyboard.press('Escape')
          assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1))
          await page.screenshot({ path: `${output}/controls-${engine}-${theme}.png`, fullPage: false })
          assert.deepEqual(errors, [])
          await page.close()
        }
      }
      finally { await browser.close() }
    }
    console.log('Passed nested dialog lock, textarea shrink, select search and theme checks in Chromium and WebKit')
  }
  finally { await server.close() }
}
main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
