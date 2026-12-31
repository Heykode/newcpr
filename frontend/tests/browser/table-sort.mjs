import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

async function main() {
  const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR
  await mkdir(output, { recursive: true })
  const port = '5196'
  const base = `http://127.0.0.1:${port}`
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], {
    env: { ...process.env, QA_PORT: port, QA_DISABLE_HMR: '1' },
    stdio: 'ignore',
  })
  let browser
  try {
    for (let i = 0; i < 150; i++) {
      try {
        if ((await fetch(`${base}/accounts`)).ok)
          break
      }
      catch {}
      await new Promise(resolve => setTimeout(resolve, 100))
    }
    browser = await chromium.launch({ headless: true })
    for (const width of [1440, 390, 320]) {
      const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 1000 }, reducedMotion: 'reduce' })
      page.setDefaultTimeout(30000)
      const errors = []
      let queueReads = 0
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', (route) => {
        const url = new URL(route.request().url())
        assert.equal(url.origin, base, 'fixture must not contact any external backend')
        if (url.pathname === '/dev/api/admin/queues') {
          assert.equal(route.request().method(), 'POST')
          assert.deepEqual(route.request().postDataJSON(), { clientKeyIds: ['synthetic-key'] })
          queueReads++
          return route.fulfill({ json: { code: 200, message: 'ok', data: {
            accounts: [],
            clientKeys: [{ clientKeyId: 'synthetic-key', inFlight: 1, waiting: queueReads === 1 ? 0 : 3 }],
          } } })
        }
        if (url.pathname === '/dev/api/admin/client-keys') {
          return route.fulfill({ json: { code: 200, message: 'ok', data: { items: [{
            id: 'synthetic-key',
            name: 'Synthetic key',
            label: null,
            prefix: 'qa',
            enabled: true,
            maxConcurrency: 2,
            requestsPerMinute: 10,
            dailyLimitUsd: '10',
            weeklyLimitUsd: '50',
            dailyUsedUsd: '1',
            weeklyUsedUsd: '2',
            dailyResetsAt: null,
            weeklyResetsAt: null,
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            lastUsedAt: null,
            routingScope: 'all',
            groups: [],
            providerKinds: ['openai'],
          }], nextCursor: null, total: 1 } } })
        }
        return route.continue()
      })
      for (const [path, endpoint, key] of [
        ['accounts', 'accounts', 'name'],
        ['api-keys', 'client-keys', 'name'],
      ]) {
        const isListRequest = request => new URL(request.url()).pathname === `/dev/api/admin/${endpoint}`
        await Promise.all([page.waitForRequest(isListRequest), page.goto(`${base}/${path}`)])
        if (path === 'api-keys') {
          await page.locator('[data-key-concurrency]').filter({ hasText: '1 / 2' }).first().waitFor()
          assert.equal((await page.locator('[data-key-waiting]').first().textContent()).trim(), '0')
          await page.getByRole('button', { name: '刷新并发和排队' }).click()
          await page.locator('[data-key-waiting]').filter({ hasText: '3' }).first().waitFor()
          assert.equal(queueReads, 2)
          if (width < 768) {
            const name = page.getByText('Synthetic key', { exact: true })
            const nameBox = await name.boundingBox()
            const actions = await page.locator('tbody td[data-column-key="actions"]').first().boundingBox()
            assert.ok(nameBox.x + nameBox.width <= actions.x, `key name under actions at ${width}px`)
          }
          for (const selector of ['[data-key-concurrency]', '[data-key-waiting]']) {
            const readable = await page.locator(selector).first().evaluate((el) => {
              const range = document.createRange()
              range.selectNodeContents(el)
              return [...range.getClientRects()].every(r =>
                el.contains(document.elementFromPoint(r.right - 1, r.top + r.height / 2)))
            })
            assert.ok(readable, `${selector} covered in the ${width}px initial viewport`)
          }
          await page.screenshot({ path: `${output}/queues-${width}.png`, fullPage: true })
        }
        const storageKey = `codex-proxy:table-sort:${path}`
        if (width === 1440) {
          const query = page.waitForRequest((request) => {
            const url = new URL(request.url())
            return url.pathname === `/dev/api/admin/${endpoint}` && url.searchParams.get('sortBy') === key
          })
          await page.locator('th[data-column-key="identity"] [data-sort-button]').click()
          assert.equal(new URL((await query).url()).searchParams.get('sortDirection'), 'asc')
        }
        else {
          await page.evaluate(({ storageKey, key }) => localStorage.setItem(storageKey, JSON.stringify({ key, direction: 'asc' })), { storageKey, key })
        }
        const [query] = await Promise.all([page.waitForRequest(isListRequest), page.reload()])
        const params = new URL(query.url()).searchParams
        assert.equal(params.get('sortBy'), key)
        assert.equal(params.get('sortDirection'), 'asc')
        if (width === 1440)
          assert.equal(await page.locator('th[data-column-key="identity"]').getAttribute('aria-sort'), 'ascending')
        if (path === 'accounts') {
          const waitForSort = (fields, directions) => page.waitForRequest((request) => {
            const params = new URL(request.url()).searchParams
            return isListRequest(request) && params.get('sortBy') === fields && params.get('sortDirection') === directions
          })
          const status = page.locator('th[data-column-key="status"]')
          const add = waitForSort('name,status', 'asc,asc')
          if (width === 1440) {
            await status.locator('[data-sort-button]').click()
            assert.equal(await status.getAttribute('aria-sort'), null)
            assert.equal(await status.locator('[data-sort-priority]').textContent(), '2')
            assert.equal(await status.locator('[data-sort-button]').getAttribute('aria-description'), '第 2 排序条件，升序')
            await page.evaluate(() => document.fonts.ready)
            assert.equal(await status.evaluate((cell) => {
              const bounds = cell.getBoundingClientRect()
              const label = cell.querySelector('[data-column-label]').getBoundingClientRect()
              const rank = cell.querySelector('[data-sort-priority]').getBoundingClientRect()
              const arrow = cell.querySelector('[data-sort-indicator]').getBoundingClientRect()
              return Math.abs(label.left + label.width / 2 - bounds.left - bounds.width / 2) <= 1
                && bounds.left <= rank.left && rank.right < label.left && label.right < arrow.left && arrow.right <= bounds.right
            }), true)
          }
          else {
            await page.getByRole('button', { name: '添加排序条件' }).click()
            await page.getByRole('combobox', { name: '第 2 排序条件' }).click()
            await page.getByRole('option', { name: '状态', exact: true }).click()
          }
          await add
          await Promise.all([waitForSort('name,status', 'asc,asc'), page.reload()])
          const reverse = waitForSort('name,status', 'asc,desc')
          if (width === 1440)
            await status.locator('[data-sort-button]').click()
          else await page.getByRole('button', { name: '切换为降序' }).nth(1).click()
          await reverse
          const remove = waitForSort('name', 'asc')
          if (width === 1440)
            await status.locator('[data-sort-button]').click()
          else await page.getByRole('button', { name: '移除第 2 排序条件' }).click()
          await remove
          if (width === 390) {
            const extra = waitForSort('name,status', 'asc,asc')
            await page.getByRole('button', { name: '添加排序条件' }).click()
            await page.getByRole('combobox', { name: '第 2 排序条件' }).click()
            await page.getByRole('option', { name: '状态', exact: true }).click()
            await extra
            const promote = waitForSort('status', 'asc')
            await page.getByRole('button', { name: '移除第 1 排序条件' }).click()
            await promote
            assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true)
          }
        }
        await page.screenshot({ path: `${output}/${path}-sort-${width}.png`, fullPage: true })
      }
      await page.evaluate(() => localStorage.setItem('codex-proxy:table-sort:accounts', '{broken'))
      const [fallback] = await Promise.all([
        page.waitForRequest(request => new URL(request.url()).pathname === '/dev/api/admin/accounts'),
        page.goto(`${base}/accounts`),
      ])
      const params = new URL(fallback.url()).searchParams
      assert.equal(params.get('sortBy'), 'addedAt')
      assert.equal(params.get('sortDirection'), 'desc')
      assert.deepEqual(errors, [])
      await page.close()
      process.stdout.write(`PASS ${width}px: account and key sort persist; corrupt preference uses defaults\n`)
    }
  }
  finally {
    await browser?.close()
    server.kill('SIGTERM')
    await new Promise(resolve => server.exitCode !== null ? resolve() : server.once('exit', resolve))
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
