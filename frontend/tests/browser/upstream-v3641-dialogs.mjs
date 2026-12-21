import assert from 'node:assert/strict'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const record = {
  id: 'one',
  name: 'Sample',
  endpoint: 'https://proxy.example.org',
  revision: 1,
  enabled: true,
  accountCount: 0,
  maxWebsocketConnections: 0,
}
const draft = 'https://draft.example.org'

async function dialogs(browser, width, base) {
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width, height: 930 }, reducedMotion: 'reduce' })
  page.setDefaultTimeout(15000)
  const batch = Promise.withResolvers()
  const finishSearch = Promise.withResolvers()
  const errors = []
  const system = []
  const probes = []
  const deletions = []
  const first = { ...record, businessAccountCount: 1, maintenanceAccountCount: 2, pendingProfileCount: 1 }
  const second = { ...record, id: 'two', name: 'Second', revision: 7, accountCount: 3, pendingProfileCount: 4 }
  const button = name => page.getByRole('button', { name, exact: true })
  page.on('pageerror', error => errors.push(error.message))
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url())
    if (url.origin !== base)
      return route.abort()
    const path = url.pathname.replace(/^\/dev\//, '/')
    if (!path.startsWith('/api/'))
      return route.continue()
    const send = data => route.fulfill({ json: { code: 200, message: 'ok', data } })
    if (path.includes('/auth/'))
      return send({ authenticated: true })
    if (path.includes('/system/')) {
      system.push(path.split('/').at(-1))
      if (path.endsWith('/version'))
        return send({ version: '3.1.0', updateChannel: 'stable', updateCached: true })
      if (path.endsWith('/status'))
        return send({ operation: { status: 'idle' }, needRestart: false })
      if (path.endsWith('/detail'))
        return send({ policy: { channel: 'stable', availableChannels: ['stable'] }, hasUpdate: false, cached: true })
    }
    if (path.endsWith('/proxies') && route.request().method() === 'GET') {
      if (url.searchParams.get('search') === 'Second')
        await finishSearch.promise
      const current = Number(url.searchParams.get('page') || 1)
      const items = (deletions.length ? [second] : [first, second]).filter(item => item.name.includes(url.searchParams.get('search') || ''))
      const pageSize = Number(url.searchParams.get('pageSize')) === 200 ? 200 : 1
      const start = (current - 1) * pageSize
      return send({ items: items.slice(start, start + pageSize), page: { page: current, pageSize, total: items.length, totalPages: Math.ceil(items.length / pageSize) } })
    }
    if (path.endsWith('/proxies/delete-preview')) {
      const ids = route.request().postDataJSON()
      return send({ business: 4, maintenance: 2, pending: 4, snapshots: Object.fromEntries(ids.map(id => [id, (id === 'one' ? 'a' : 'b').repeat(64)])) })
    }
    if (path.endsWith('/proxies/delete')) {
      deletions.push(route.request().postDataJSON())
      return send([{ status: 'succeeded', data: { configRevision: 2 } }, { status: 'failed', httpStatus: 409, code: 40901, message: '版本冲突' }])
    }
    if (path.endsWith('/test-batch')) {
      await batch.promise
      return send([{ status: 'succeeded', data: { ...record, lastTest: { success: true, latencyMs: 10 } } }])
    }
    if (path.endsWith('/probe')) {
      probes.push(route.request().postDataJSON())
      return send({ success: true, message: 'ok', latencyMs: 17 })
    }
    errors.push(path)
    return route.abort()
  })
  try {
    await page.goto(`${base}/proxies`)
    if (width < 961)
      await button('打开侧边栏').click()
    await button('打开系统更新').waitFor()
    assert.deepEqual(system.splice(0), ['version'])
    const loads = []
    for (let i = 0; i < 2; i++) {
      if (width < 961 && i)
        await button('打开侧边栏').click()
      await button('打开系统更新').click()
      const update = page.getByRole('dialog', { name: '系统更新', exact: true })
      await update.waitFor()
      await page.waitForLoadState('networkidle')
      loads.push(system.splice(0).sort())
      await page.keyboard.press('Escape')
      await update.waitFor({ state: 'hidden' })
    }
    const search = page.getByLabel('搜索代理', { exact: true })
    const sample = page.getByRole('checkbox', { name: '选择代理 Sample', exact: true })
    const other = page.getByRole('checkbox', { name: '选择代理 Second', exact: true })
    await sample.press('Space')
    const searchStarted = page.waitForRequest(request => new URL(request.url()).searchParams.get('search') === 'Second')
    await search.fill('Second')
    assert.equal(await button('清除选择').count(), 0)
    await searchStarted
    assert.equal(await button('批量新增').isEnabled(), true)
    await button('批量新增').click()
    const create = page.getByRole('dialog', { name: '批量新增代理' })
    await create.waitFor()
    finishSearch.resolve()
    await page.getByText('Second', { exact: true }).first().waitFor()
    await page.keyboard.press('Escape')
    await create.waitFor({ state: 'hidden' })
    await other.press('Space')
    await button('批量操作').click()
    await page.getByRole('menuitem', { name: '批量测试 (1)' }).waitFor()
    await page.keyboard.press('Escape')
    await search.fill('')
    await sample.waitFor()
    assert.equal(await button('清除选择').count(), 0)
    await page.getByRole('checkbox', { name: '选择当前页代理' }).press('Space')
    const pending = page.waitForRequest(request => request.url().endsWith('/proxies/test-batch'))
    await button('批量操作').click()
    await page.getByRole('menuitem', { name: '批量测试 (1)' }).click()
    await pending
    assert.equal(await button('批量新增').isDisabled(), true)
    await button('新增代理').click()
    await page.getByLabel('代理 URL', { exact: true }).fill(draft)
    const notice = page.getByText('批量测试进行中，结束后可测试连接和解析出口地区。')
    await notice.waitFor()
    const disabled = await Promise.all(['测试连接', '解析出口地区', '保存代理', '取消'].map(name => button(name).isDisabled()))
    batch.resolve()
    await button('停止后续测试').waitFor({ state: 'hidden' })
    await notice.waitFor({ state: 'hidden' })
    await button('测试连接').click()
    await button('解析出口地区').click()
    await button('取消').click()
    assert.deepEqual(probes, [false, true].map(detectLocation => ({ proxyUrl: draft, detectLocation })))
    await button('下一页').click()
    await other.press('Space')
    const openDeletion = async () => {
      await button('批量操作').click()
      await page.getByRole('menuitem', { name: '删除选中', exact: true }).click()
    }
    await openDeletion()
    const confirm = page.getByRole('alertdialog', { name: '删除代理' })
    await confirm.waitFor()
    assert.match(await confirm.textContent(), /2 个代理.*4 个业务绑定.*2 个独立维护绑定.*4 份未入池资料/s)
    await confirm.getByRole('button', { name: '取消', exact: true }).click()
    await confirm.waitFor({ state: 'hidden' })
    assert.equal(deletions.length, 0)
    await openDeletion()
    await confirm.getByRole('button', { name: '确认', exact: true }).click()
    await confirm.waitFor({ state: 'hidden' })
    await page.getByText(/已删除 1\/2 个代理.*版本冲突/).first().waitFor()
    assert.deepEqual(deletions, [[{ id: 'one', revision: 1, bindingSnapshot: 'a'.repeat(64) }, { id: 'two', revision: 7, bindingSnapshot: 'b'.repeat(64) }]])
    assert.equal(await other.isChecked(), true)
    assert.equal(await button('下一页').isDisabled(), true)
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1))
    assert.deepEqual(errors, [])
    console.warn(browser.browserType().name(), width, { loads, disabled })
    assert.deepEqual(disabled, [true, true, false, false])
    assert.deepEqual(loads, Array.from({ length: 2 }, () => ['detail', 'status', 'version']))
  }
  finally {
    finishSearch.resolve()
    batch.resolve()
    await page.close()
  }
}

async function main() {
  const { chromium, webkit } = await import(pathToFileURL(process.env.PLAYWRIGHT_MODULE).href)
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{ name: 'isolated-dialogs', configResolved(config) { config.server.proxy = {} } }],
  })
  await server.listen()
  const base = `http://127.0.0.1:${server.httpServer.address().port}`
  try {
    for (const engine of [chromium, webkit]) {
      const browser = await engine.launch({ headless: true })
      try {
        for (const width of [1440, 390, 320])
          await dialogs(browser, width, base)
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
