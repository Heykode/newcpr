import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { pathToFileURL } from 'node:url'

const cases = [
  ['zh-Hans', 1440, '按当天消耗的周额度提前下班'],
  ['zh-Hant', 390, '依當天消耗的週額度提前下班'],
  ['en', 320, 'Daily share of weekly quota'],
]

async function checkPolicy(browser, base, locale, width, heading) {
  const messages = name => JSON.parse(readFileSync(new URL(`../../src/i18n/locales/${locale}/${name}.json`, import.meta.url), 'utf8'))[name]
  const schedule = messages('accounts').schedule
  const actions = messages('common').actions
  const page = await browser.newPage({ viewport: { width, height: 930 }, reducedMotion: 'reduce' })
  const errors = []
  const updates = []
  let revision = 17
  let policy = { enabled: true, offShiftSession: 'rebind', earlyFinish: false, limitPercent: 73 }
  page.on('pageerror', error => errors.push(error.message))
  await page.addInitScript(value => localStorage.setItem('codex-proxy-rs-locale', value), locale)
  await page.route('**/dev/api/**', (route) => {
    const request = route.request()
    const path = new URL(request.url()).pathname
    const respond = data => route.fulfill({ json: { code: 200, message: 'ok', data } })
    if (path.endsWith('/schedules/query')) {
      return respond({
        revision,
        policy,
        groups: [],
        items: [],
        total: 0,
        clock: { unixMillis: Date.now(), minute: 490, validForMillis: 120000 },
        summary: {
          targetCount: 0,
          poolCount: 0,
          available: 0,
          offDuty: null,
          visible: 0,
          current: 0,
          bands: [],
          editing: { bands: [], available: 0, offDuty: null, cohorts: [] },
        },
      })
    }
    if (path.endsWith('/schedules/update')) {
      updates.push(request.postDataJSON())
      policy = updates.at(-1).policy
      return respond(++revision)
    }
    if (path.endsWith('/templates'))
      return respond([])
    if (path.endsWith('/account-groups/monitor'))
      return respond({ items: [], generatedAt: new Date().toISOString(), refreshing: false, pendingGroupIds: [] })
    return route.continue()
  })

  const button = name => page.getByRole('button', { name, exact: true })
  const dialog = page.getByRole('dialog', { name: schedule.policy, exact: true })
  const radio = name => dialog.getByRole('radio', { name, exact: true })
  const percent = dialog.getByRole('spinbutton', { name: schedule.threshold, exact: true })
  async function open() {
    await page.goto(`${base}/accounts`)
    await button(schedule.entry).click()
    await button(schedule.policy).click()
    await dialog.getByText(heading, { exact: true }).waitFor()
    assert.ok(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth + 1))
    assert.equal(await radio(schedule.rebind).getAttribute('aria-checked'), 'true')
  }

  await open()
  assert.equal(await percent.inputValue(), '73')
  assert.ok(await percent.isDisabled())
  await radio(schedule.cutoffOn).click()
  for (const [input, expected] of [['0', '1'], ['101', '100'], ['86.5', '87']]) {
    await percent.fill(input)
    await percent.blur()
    assert.equal(await percent.inputValue(), expected)
  }
  await dialog.getByRole('button', { name: actions.confirm, exact: true }).click()
  assert.equal(updates.length, 0)
  await Promise.all([
    page.waitForResponse(response => response.url().endsWith('/schedules/update')),
    button(actions.save).click(),
  ])
  assert.deepEqual(updates, [{
    revision: 17,
    clear: false,
    targets: [],
    policy: { enabled: true, offShiftSession: 'rebind', earlyFinish: true, limitPercent: 87 },
  }])

  await open()
  assert.equal(await percent.inputValue(), '87')
  assert.ok(await percent.isEnabled())
  await radio(schedule.cutoffOff).click()
  assert.ok(await percent.isDisabled())
  assert.equal(await percent.inputValue(), '87')
  await dialog.getByRole('button', { name: schedule.cancel, exact: true }).click()
  await button(schedule.policy).click()
  assert.ok(await percent.isEnabled())
  assert.equal(updates.length, 1)
  assert.deepEqual(errors, [])
  await page.close()
  process.stdout.write(`Passed weekly cutoff: ${browser.browserType().name()} ${locale} ${width}\n`)
}

async function main() {
  const { chromium, webkit } = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
  const port = process.env.QA_PORT || '5338'
  const base = `http://127.0.0.1:${port}`
  const server = spawn(process.execPath, ['tests/relogin-count-preview.mjs'], {
    env: { ...process.env, QA_HOST: '127.0.0.1', QA_PORT: port },
    stdio: ['ignore', 'pipe', 'inherit'],
  })
  const lines = createInterface({ input: server.stdout })
  const timeout = setTimeout(() => server.kill('SIGTERM'), 30000)
  try {
    let ready = false
    for await (const line of lines) {
      if (line === `Local sample only: ${base}/accounts`) {
        ready = true
        break
      }
    }
    assert.ok(ready, 'The isolated fixture did not start')
    clearTimeout(timeout)
    for (const engine of [chromium, webkit]) {
      const browser = await engine.launch({ headless: true, executablePath: engine === chromium ? process.env.CHROME_PATH || undefined : undefined })
      try {
        for (const args of cases)
          await checkPolicy(browser, base, ...args)
      }
      finally {
        await browser.close()
      }
    }
  }
  finally {
    clearTimeout(timeout)
    lines.close()
    server.kill('SIGTERM')
    if (server.exitCode === null && server.signalCode === null)
      await new Promise(resolve => server.once('exit', resolve))
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
