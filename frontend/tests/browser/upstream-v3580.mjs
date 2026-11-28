import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

async function main() {
  const { chromium } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const output = process.env.QA_OUTPUT_DIR || '/tmp/newcpr-v3580-browser'
  await mkdir(output, { recursive: true })
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{ name: 'isolated-v3580', configResolved(config) { config.server.proxy = {} } }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  const browser = await chromium.launch({ headless: true })
  try {
    for (const width of [1440, 390]) {
      const page = await browser.newPage({ locale: 'zh-CN', timezoneId: 'America/Los_Angeles', viewport: { width, height: 1000 } })
      const errors = []
      const writes = []
      const configuration = { client: 'cli', platform: 'linux', versionMode: 'latest', originator: 'fixture', osType: 'Linux', osVersion: 'fixture', arch: 'x64', terminal: 'fixture', codexVersion: null, desktopVersion: null, desktopBuild: null }
      const key = {
        id: 'key_fixture',
        name: '验收密钥',
        label: null,
        prefix: 'fixture',
        enabled: true,
        maxConcurrency: 7,
        requestsPerMinute: 11,
        dailyLimitUsd: '10',
        weeklyLimitUsd: '50',
        dailyUsedUsd: '2',
        weeklyUsedUsd: '7',
        dailyResetsAt: null,
        weeklyResetsAt: null,
        createdAt: '2026-11-01',
        updatedAt: '2026-11-01',
        lastUsedAt: null,
        routingScope: 'all',
        groups: [],
        providerKinds: ['openai'],
        providerRequestProfileOverrides: {},
        validity: { startsAt: null, expiresAt: null },
        validityStatus: 'active',
      }
      const proxy = { id: 'proxy_fixture', name: '验证代理', endpoint: 'http://127.0.0.1:8080', enabled: true, revision: 1, maxWebsocketConnections: 0, accountCount: 0, hasAuthentication: false, lastTestAt: null, lastTest: null, createdAt: '2026-11-01', updatedAt: '2026-11-01' }
      let targets = { revision: 1, targets: [] }
      page.on('pageerror', error => errors.push(error.message))
      await page.route('**/*', async (route) => {
        const req = route.request()
        const url = new URL(req.url())
        assert.equal(url.origin, base, 'only synthetic local HTTP traffic is allowed')
        const path = url.pathname.replace(/^\/dev/, '')
        if (!path.startsWith('/api/'))
          return route.continue()
        const body = req.method() === 'GET' ? null : req.postDataJSON()
        if (body && !path.endsWith('/preview'))
          writes.push({ path, body })
        let data = null
        if (path.endsWith('/auth/status')) {
          data = { authenticated: true }
        }
        else if (path.endsWith('/system/version')) {
          data = { version: 'synthetic', buildType: 'test' }
        }
        else if (path.endsWith('/system/update/detail')) {
          data = { policy: { channel: 'stable', availableChannels: ['stable'] }, hasUpdate: false, currentVersion: 'synthetic', latestVersion: 'synthetic', cached: true, updateSupported: false }
        }
        else if (path.endsWith('/settings/client-profiles')) {
          data = { defaults: configuration, globalConfiguration: configuration, maxVersionLag: 5, recognizedUserAgentPrefixes: ['codex_cli_rs/'], presets: [{ configuration, defaults: configuration, automaticAvailable: true, reason: null }] }
        }
        else if (path.endsWith('/settings/client-profiles/preview')) {
          data = { source: 'global', configuration, userAgent: 'fixture/0.0.0', versionSource: 'official', checkedAt: null, verifiedAt: null, error: null }
        }
        else if (path.endsWith('/client-keys')) {
          data = { items: [key], total: 1, nextCursor: null }
        }
        else if (path.endsWith('/client-keys/reveal')) {
          data = { id: key.id, plaintextKey: 'synthetic-plaintext' }
        }
        else if (path.endsWith('/client-keys/update')) {
          Object.assign(key, { validity: body.validity })
          data = { record: key, configRevision: 2 }
        }
        else if (path.endsWith('/account-groups')) {
          data = { items: [], page: { page: 1, pageSize: 20, total: 0, totalPages: 0 }, configRevision: 1 }
        }
        else if (path.endsWith('/proxies/targets/test')) {
          data = { proxyName: proxy.name, result: { kind: 'http', status: 403, latencyMs: 17, exitIp: null } }
        }
        else if (path.endsWith('/proxies/targets')) {
          if (body) {
            assert.equal(body.revision, targets.revision)
            targets = { revision: targets.revision + 1, targets: body.targets }
          }
          data = targets
        }
        else if (path.endsWith('/proxies')) {
          data = { items: [proxy], page: { page: 1, pageSize: 20, total: 1, totalPages: 1 } }
        }
        else {
          throw new Error(`Unexpected API request: ${path}`)
        }
        return route.fulfill({ json: { code: 200, message: 'ok', data } })
      })
      await page.goto(`${base}/api-keys`)
      await page.getByRole('button', { name: '编辑密钥', exact: true }).click()
      let dialog = page.getByRole('dialog')
      await dialog.getByLabel('生效时间', { exact: true }).fill('2026-11-28T12:34:56')
      await dialog.getByLabel('到期时间', { exact: true }).fill('2026-11-27T12:34:56')
      await dialog.getByRole('button', { name: '保存更改', exact: true }).click()
      assert.equal(writes.length, 0, 'invalid date order must not send a mutation')
      await dialog.getByLabel('到期时间', { exact: true }).fill('2026-12-05T12:34:56')
      await dialog.getByRole('button', { name: '保存更改', exact: true }).click()
      await page.getByRole('button', { name: '允许访问', exact: true }).click()
      await dialog.waitFor({ state: 'detached' })
      assert.deepEqual(writes[0].body.validity, { startsAt: '2026-11-28T20:34:56.000Z', expiresAt: '2026-12-05T20:34:56.000Z' })
      await page.getByRole('button', { name: '编辑密钥', exact: true }).click()
      assert.equal(await dialog.getByLabel('生效时间', { exact: true }).inputValue(), '2026-11-28T12:34:56')
      await dialog.getByRole('button', { name: '长期有效', exact: true }).click()
      await dialog.getByRole('button', { name: '保存更改', exact: true }).click()
      await page.getByRole('button', { name: '允许访问', exact: true }).click()
      await dialog.waitFor({ state: 'detached' })
      assert.deepEqual(writes[1].body.validity, { startsAt: null, expiresAt: null })
      await page.getByRole('button', { name: '使用密钥', exact: true }).click()
      await dialog.getByText('~/.codex/config.toml', { exact: true }).waitFor()
      assert.match(await dialog.textContent(), /gpt-6-luna/)
      await dialog.getByRole('radio', { name: 'Grok Build', exact: true }).click()
      assert.match(await dialog.textContent(), /\.grok\/config.toml/)
      assert.match(await dialog.textContent(), /grok-4\.7/)
      assert.equal(await dialog.getByRole('switch').count(), 0)
      await dialog.getByRole('radio', { name: 'Antigravity', exact: true }).click()
      assert.match(await dialog.textContent(), /wireProtocol.*genai/s)
      await page.waitForTimeout(250)
      const aligned = await dialog.getByRole('radio', { name: 'Antigravity', exact: true }).evaluate((button) => {
        const indicator = button.parentElement.querySelector('span.pointer-events-none')
        const selected = button.getBoundingClientRect()
        const highlight = indicator.getBoundingClientRect()
        return Math.abs(selected.left - highlight.left) < 2 && Math.abs(selected.width - highlight.width) < 2
      })
      assert.ok(aligned, 'selected client and its highlight must align after the transition')
      await page.screenshot({ path: `${output}/clients-${width}.png` })
      const bounds = await dialog.boundingBox()
      assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= width + 1)
      await dialog.getByRole('button', { name: '关闭', exact: true }).first().click()
      await dialog.waitFor({ state: 'detached' })
      await page.goto(`${base}/proxies`)
      await page.getByRole('button', { name: '更多代理操作', exact: true }).click()
      await page.getByRole('menuitem', { name: '自定义目标测试', exact: true }).click()
      dialog = page.getByRole('dialog')
      await dialog.getByRole('button', { name: '添加站点', exact: true }).click()
      await dialog.getByLabel('站点名称', { exact: true }).fill('Example')
      await dialog.getByLabel('HTTPS 地址', { exact: true }).fill('https://example.com/health')
      await dialog.getByRole('button', { name: '保存', exact: true }).click()
      await dialog.getByRole('button', { name: '开始测试', exact: true }).click()
      await dialog.getByText(/HTTP 403/).waitFor()
      assert.deepEqual(targets, { revision: 2, targets: [{ name: 'Example', url: 'https://example.com/health' }] })
      assert.equal(writes.filter(write => write.path.endsWith('/proxies/targets/test')).length, 1)
      await page.screenshot({ path: `${output}/proxy-target-${width}.png` })
      await dialog.getByRole('button', { name: '关闭', exact: true }).click()
      await dialog.waitFor({ state: 'detached' })
      assert.equal(await page.evaluate(() => document.body.style.overflow), '')
      assert.deepEqual(errors, [])
      await page.close()
    }
    console.warn('PASS: v3580 key validity CRUD, three clients, proxy target persistence/probe and mobile layout')
  }
  catch (error) {
    for (const context of browser.contexts()) {
      for (const page of context.pages()) {
        console.error('Synthetic browser failure:', (await page.locator('body').textContent()).slice(0, 6500))
        await page.screenshot({ path: `${output}/failure-upstream-v3580.png` })
      }
    }
    throw error
  }
  finally {
    await browser.close()
    await server.close()
  }
}
main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
