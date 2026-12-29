import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import { createApp, h, ref } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import { useThemeStore } from '/src/stores/modules/theme'
import Panel from '/src/views/accounts/components/AccountQuotaPanel/index.vue'
import { mobileAccounts } from '/tests/fixtures/mobile-account-data.mjs'
import '@fontsource-variable/jetbrains-mono'
import '/src/styles/index.css'
const pinia = createPinia()
useThemeStore(pinia).initializeTheme()
await setLocale('zh-Hans')
const row = ref({
  ...mobileAccounts[0], id: 'acct_first', outboundProxyId: 'proxy_bound',
  planType: 'self_serve_business_usage_based', planTypeDisplay: 'Business', quotaSettingsSupported: false,
  capabilities: { profile: true, subscription: true },
})
window.switchAccount = () => { row.value = {...row.value, id: 'acct_second', outboundProxyId: null} }
createApp({ render: () => h(Panel, { account: row.value, refreshing: false }) })
  .use(pinia).use(i18n).mount('#app')
`

const overdue = {
  planType: 'self_serve_business_usage_based',
  planTypeDisplay: 'Business',
  isActive: true,
  isDelinquent: true,
  willRenew: true,
  billingPeriod: 'monthly',
  billingCurrency: 'USD',
  startsAt: '2026-09-01T00:00:00Z',
  startsAtDisplay: '2026-09-01 08:00:00',
  expiresAt: '2026-10-01T00:00:00Z',
  expiresAtDisplay: '2026-10-01 08:00:00',
  delinquentSince: '2026-09-12T00:00:00Z',
  delinquentSinceDisplay: '2026-09-12 08:00:00',
  graceEndsAt: '2026-09-19T00:00:00Z',
  graceEndsAtDisplay: '2026-09-19 08:00:00',
}

async function check(page, base, width) {
  const errors = []
  const requests = []
  const queries = []
  let result = { ...overdue, planType: 'business', planTypeDisplay: 'Enterprise', isDelinquent: false }
  let pending
  page.on('pageerror', e => errors.push(e.message))
  page.setDefaultTimeout(10000)
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url())
    assert.equal(url.origin, base)
    if (url.pathname === '/qa')
      return route.fulfill({ contentType: 'text/html', body: '<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/fixture.js"></script>' })
    if (!url.pathname.startsWith('/dev/api/'))
      return route.continue()
    assert.equal(route.request().method(), 'GET')
    const account = url.searchParams.get('accountId')
    const respond = data => route.fulfill({ json: { code: 200, message: 'ok', data } })
    if (url.pathname === '/dev/api/admin/accounts/personal-info') {
      requests.push(account)
      return respond({
        profile: {
          displayName: account === 'acct_first' ? 'First' : 'Second',
          summary: {},
          dailyUsage: [],
          activityInsights: { fastModePercent: null, skillsExplored: null, totalSkillsUsed: null, totalThreads: null },
        },
        profileError: null,
        subscription: account === 'acct_first' ? overdue : null,
      })
    }
    assert.equal(url.pathname, '/dev/api/admin/accounts/subscription')
    queries.push(Object.fromEntries(url.searchParams))
    if (pending)
      await pending.promise
    if (result === 'conflict')
      return route.fulfill({ status: 409, json: { code: 40901, message: '账号代理绑定已变化或不可用', data: null } })
    return respond(result)
  })
  await page.goto(`${base}/qa`, { timeout: 60000 })
  const open = page.getByRole('button', { name: '查看个人信息' })
  await open.click()
  const dialog = page.getByRole('dialog')
  const section = dialog.locator('section[aria-labelledby="profile-subscription-title"]')
  const query = section.getByRole('button', { name: '仅查订阅' })
  const refresh = dialog.getByRole('button', { name: '刷新信息' })
  await section.getByText('已逾期', { exact: true }).waitFor()
  assert.deepEqual(requests, ['acct_first'])
  assert.equal(queries.length, 0)
  const text = await section.textContent()
  assert.ok(!text.includes(overdue.planType))
  for (const label of ['Business', '生效中', '逾期开始', '宽限截止', '2026-09-19', '08:00:00', '自动续费', '按月', 'USD'])
    assert.ok(text.includes(label), label)
  const fits = () => section.evaluate(el => [el, ...el.querySelectorAll('dd,dt,button')].every(node => node.scrollWidth <= node.clientWidth + 1))
  assert.ok(await fits(), `${width}: subscription overflow`)
  if (process.env.QA_OUTPUT_DIR) {
    await mkdir(process.env.QA_OUTPUT_DIR, { recursive: true })
    await section.screenshot({ path: `${process.env.QA_OUTPUT_DIR}/subscription-${width}.png` })
  }
  await query.click()
  await section.getByText('未逾期').waitFor()
  await section.getByText('Enterprise', { exact: true }).waitFor()
  assert.doesNotMatch(await section.textContent(), /宽限截止|逾期开始/)
  assert.deepEqual(queries, [{ accountId: 'acct_first', expectedProxyId: 'proxy_bound' }])
  result = 'conflict'
  await query.click()
  await section.getByRole('alert').waitFor()
  assert.match(await section.textContent(), /代理绑定/)
  assert.ok(await dialog.getByText('First', { exact: true }).isVisible())
  assert.deepEqual(requests, ['acct_first'])
  await refresh.click()
  await section.getByText('已逾期', { exact: true }).waitFor()
  assert.equal(queries.length, 2)
  result = overdue
  pending = Promise.withResolvers()
  const sent = page.waitForRequest('**/accounts/subscription?*')
  await query.click()
  await sent
  assert.ok(await query.isDisabled() && await refresh.isDisabled())
  await page.evaluate(() => window.switchAccount())
  await dialog.getByText('Second', { exact: true }).waitFor()
  pending.resolve()
  pending = undefined
  await section.getByText('暂无订阅信息').waitFor()
  result = { planType: 'x'.repeat(64), isActive: null, isDelinquent: null, expiresAt: null, willRenew: null }
  await query.click()
  await section.getByText(result.planType).waitFor()
  assert.doesNotMatch(await section.textContent(), /已逾期|未逾期|生效中|未生效|自动续费/)
  assert.ok(await fits(), `${width}: long plan overflow`)
  assert.deepEqual(queries.at(-1), { accountId: 'acct_second' })
  result = null
  await query.click()
  await section.getByText('暂无订阅信息').waitFor()
  assert.deepEqual(requests, ['acct_first', 'acct_first', 'acct_second'])
  pending = Promise.withResolvers()
  result = overdue
  const sentBeforeClose = page.waitForRequest('**/accounts/subscription?*')
  await query.click()
  await sentBeforeClose
  await dialog.locator('button[data-variant="secondary"]').getByText('关闭', { exact: true }).click()
  await dialog.waitFor({ state: 'hidden' })
  pending.resolve()
  await open.click()
  await section.getByText('暂无订阅信息').waitFor()
  assert.deepEqual(errors, [])
  process.stdout.write(`Subscription ${width}px: profile, billing, conflict, cancellation and layout passed\n`)
}

async function main() {
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'isolated-subscription',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/fixture.js' ? '\0fixture' : undefined },
      load(id) { return id === '\0fixture' ? entry : undefined },
    }],
  })
  let browser
  try {
    const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
    await server.listen()
    browser = await chromium.launch()
    for (const width of [1280, 390, 320]) {
      const page = await browser.newPage({ viewport: { width, height: 850 }, reducedMotion: 'reduce' })
      await check(page, `http://127.0.0.1:${server.httpServer.address().port}`, width)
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
