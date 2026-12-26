import assert from 'node:assert/strict'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createServer } from 'vite'

const entry = `
import { createApp, h, ref, nextTick } from 'vue'
import { createPinia } from 'pinia'
import { i18n, setLocale } from '/src/i18n'
import { usePagedQuery } from '/src/composables/usePagedQuery'
import { useAccountsTable } from '/src/views/accounts/composables/useAccountsTable'
import { prepareThemeSnapshot } from '/src/utils/themeSnapshot'
import Table from '/src/components/base/BaseTable/index.vue'
import Scrollbar from '/src/components/base/BaseScrollbar.vue'
import Expand from '/src/views/accounts/components/AccountExpandButton.vue'
import Time from '/src/components/LastUsedAtCell.vue'
import Devices from '/src/views/accounts/components/AccountDevicesModal/index.vue'
import Usage from '/src/views/usage/components/UsageRecordsTable.vue'
import '/src/styles/index.css'
await setLocale('zh-Hans')
const rows = ref(Array.from({length:40}, (_,i)=>({id:String(i),name:'Row '+i})))
const columns = [{key:'expand',label:'Expand',width:90},{key:'name',label:'Name',width:800}]
const open = ref(false)
const time = ref(null)
const avatar = ref(false)
const account = { id:'example', email:'qa@example.invalid', name:'Test', customName:'Alpha', planType:'plus', planTypeDisplay:'Plus', authenticationKind:'oauth' }
const accountId = ref(account.id)
const usage = ref([{id:'entry',accountId:'example',accountName:'Test',accountCustomName:'Alpha',accountEmail:account.email,accountPlanType:'plus',accountPlanTypeDisplay:'Plus'}])
const app = createApp({
  setup(){
    const {expandedRowKeys, toggleExpanded} = useAccountsTable(rows)
    const query = usePagedQuery({tableId:'accounts',initialPageSize:100,load:async({page,pageSize})=>{
      if(pageSize===50) throw new Error('fixture')
      return {items:[{}],page:{page,pageSize,total:200,totalPages:10}}
    }})
    const other = usePagedQuery({tableId:'keys',initialPageSize:10,load:async()=>{throw new Error('unexpected')}})
    window.qa = {query,other,time,avatar,open,usage,accountId,nextTick,prepareThemeSnapshot}
    return ()=>h('main', {style:'max-width:640px'}, [
      h(Time,{value:time.value}),
      h('div',{style:'height:225px',id:'table'},[h(Table,{rows:rows.value,columns,expandedRowKeys,rowKey:'id'},{
        expand:({row})=>h(Expand,{accountId:row.id,expandedIds:expandedRowKeys,onToggle:toggleExpanded}),
        expanded:({row})=>h('div',{style:'height:60px'},'Detail '+row.id)
      })]),
      h('div',{style:'height:140px',id:'usage'},[h(Usage,{columns:[{key:'accountEmail',label:'Account',width:270}],rows:usage.value,showAccountAvatar:avatar.value,onFilter:v=>window.qa.filter=v})]),
      h('button',{id:'devices',onClick:()=>open.value=true},'Open'),
      h('div',{id:'scaled',style:'width:250px;height:135px;transform:scale(0.8);transform-origin:top left'},[
        h(Scrollbar,{horizontal:true,alwaysVisible:true},()=>h('div',{style:'height:800px;width:900px'}))
      ]),
      h(Devices,{modelValue:open.value,'onUpdate:modelValue':v=>open.value=v,account:{...account,id:accountId.value}}),
    ])
  }
})
app.use(createPinia()).use(i18n).directive('loading',{}).mount('#app')
`

async function check(page, base, width) {
  const errors = []
  const operations = []
  let failure = ''
  const delayed = Promise.withResolvers()
  const firstQuery = Promise.withResolvers()
  const version = 'a'.repeat(64)
  const devices = ['Primary', 'Secondary'].map((name, index) => ({
    name,
    id: String(index).repeat(64),
    apps: ['App'],
    current: !index,
    trusted: !index,
    canSignOut: Boolean(index),
  }))
  page.on('pageerror', error => errors.push(error.message))
  page.setDefaultTimeout(12000)
  await page.context().route('**/*', (route) => {
    const request = route.request()
    const url = new URL(request.url())
    assert.equal(url.origin, base)
    if (url.pathname === '/qa')
      return route.fulfill({ contentType: 'text/html', body: '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="app"></div><script type="module" src="/fixture.js"></script></html>' })
    const ok = data => route.fulfill({ json: { code: 200, message: 'ok', data } })
    if (url.pathname.endsWith('/accounts/devices')) {
      if (url.searchParams.get('accountId') === 'other') {
        operations.push('other')
        return ok({ version, devices: [{ ...devices[0], name: 'Other device' }], checkedAtDisplay: '12:01' })
      }
      operations.push('list')
      assert.equal(url.searchParams.get('accountId'), 'example')
      if (failure === 'query') {
        return firstQuery.promise.then(() => route.fulfill({
          status: 400,
          json: { code: 400, message: 'Device query rejected' },
        }))
      }
      return ok({ version, devices, checkedAtDisplay: '12:00' })
    }
    if (url.pathname.endsWith('/accounts/devices/sign-out')) {
      const body = request.postDataJSON()
      assert.equal(body.version, version)
      assert.equal(body.accountId, 'example')
      operations.push(body.scope)
      if (body.scope === 'one') {
        assert.equal(body.deviceId, devices[1].id)
        if (failure === 'unconfirmed')
          return route.fulfill({ status: 503, json: { code: 503, message: 'Unavailable' } })
        if (failure === 'late')
          return delayed.promise.then(() => ok({ completed: 0, problem: { code: 'account_changed', message: 'Stale' } }))
        if (failure)
          return ok({ completed: 0, problem: { code: failure, message: `Refresh: ${failure}` } })
        devices.pop()
        return ok({ completed: 1 })
      }
      assert.equal(body.confirmed, true)
      if (failure === 'request_unconfirmed')
        return ok({ completed: 0, allRequested: false, problem: { code: failure, message: `Refresh: ${failure}` } })
      return ok({ allRequested: true })
    }
    return route.continue()
  })
  await page.goto(`${base}/qa`, { timeout: 60000 })
  await page.locator('#devices').waitFor()
  assert.deepEqual(operations, [])
  const key = 'codex-proxy:table-page-size:accounts'
  await page.evaluate(key => localStorage.setItem(key, '999'), key)
  await page.reload()
  await page.locator('#devices').waitFor()
  assert.deepEqual(await page.evaluate(async (key) => {
    const { query, other, nextTick } = window.qa
    const initial = query.pageSize.value
    await query.execute({ page: 2, pageSize: 20 })
    await nextTick()
    await query.execute({ page: 1, pageSize: 50 })
    return [initial, query.page.value, query.pageSize.value, other.pageSize.value, localStorage.getItem(key)]
  }, key), [100, 2, 20, 10, '20'])
  const tab = await page.context().newPage()
  await tab.goto(`${base}/qa`, { timeout: 60000 })
  await tab.evaluate(key => localStorage.setItem(key, '10'), key)
  await tab.close()
  assert.equal(await page.evaluate(() => window.qa.query.pageSize.value), 20)
  await page.reload()
  await page.locator('#devices').waitFor()
  assert.equal(await page.evaluate(() => window.qa.query.pageSize.value), 10)
  await page.evaluate(() => {
    window.qa.time.value = new Date().toISOString()
  })
  await page.locator('time').waitFor()
  await page.waitForFunction(() => document.querySelector('time').textContent.includes('秒'))
  await page.evaluate(() => {
    window.qa.time.value = null
  })
  await page.locator('time').waitFor({ state: 'detached' })
  const table = page.locator('#table')
  await table.getByRole('button', { name: '展开统计' }).first().click()
  await table.getByText('Detail 0').waitFor()
  await table.getByRole('button', { name: '展开统计' }).first().click()
  await table.getByText('Detail 1').waitFor()
  assert.equal(await table.getByRole('button', { name: '收起统计' }).count(), 2)
  const wrap = table.locator('[data-scrollbar-wrap]').first()
  const position = await wrap.evaluate(async (el) => {
    await Promise.all(el.getAnimations({ subtree: true }).map(a => a.finished.catch(() => null)))
    el.scrollTop = 460
    const before = el.scrollTop
    const snapshot = window.qa.prepareThemeSnapshot()
    const count = el.querySelectorAll('.theme-snapshot-placeholder').length
    const during = el.scrollTop
    snapshot.resume()
    snapshot.finish()
    return [before, during, el.scrollTop, count]
  })
  assert.ok(position[0] > 0 && position[3] > 0)
  assert.equal(position[0], position[1])
  assert.equal(position[0], position[2])
  assert.equal(await page.locator('.theme-snapshot-placeholder,.theme-snapshot').count(), 0)
  const scaled = page.locator('#scaled [data-scrollbar-wrap]')
  for (const axis of ['vertical', 'horizontal']) {
    const vertical = axis === 'vertical'
    const track = scaled.locator('..').locator(vertical ? ':scope > div:nth-child(2)' : ':scope > div:nth-child(3)')
    const box = await track.boundingBox()
    const thumb = await track.locator('div').boundingBox()
    assert.ok(box && thumb)
    const x = thumb.x + thumb.width / 2
    const y = thumb.y + thumb.height / 2
    await page.mouse.move(x, y)
    await page.mouse.down()
    await page.mouse.move(x + (vertical ? 0 : (box.width - thumb.width) / 2), y + (vertical ? (box.height - thumb.height) / 2 : 0), { steps: 5 })
    await page.mouse.up()
    const fraction = await scaled.evaluate((el, vertical) => vertical
      ? el.scrollTop / (el.scrollHeight - el.clientHeight)
      : el.scrollLeft / (el.scrollWidth - el.clientWidth), vertical)
    assert.ok(Math.abs(fraction - 0.5) < 0.035, `${axis} scaled drag: ${fraction}`)
  }
  const usage = page.locator('#usage')
  await usage.getByText('Alpha', { exact: true }).click()
  assert.equal(await page.evaluate(() => window.qa.filter.accountIds), 'example')
  assert.equal(await usage.locator('[data-account-avatar]').count(), 0)
  for (const [custom, name, email] of [
    ['Alpha', 'Test', 'qa@example.invalid'],
    [null, 'Name only', null],
    [' Alias ', 'Alias', '  '],
    ['Team', 'Old name', null],
    ['qa@example.invalid', 'qa@example.invalid ', 'qa@example.invalid'],
    [null, 'qa@example.invalid', 'qa@example.invalid'],
  ]) {
    await page.evaluate(async ([accountCustomName, accountName, accountEmail]) => {
      const { usage, nextTick } = window.qa
      usage.value = [{ ...usage.value[0], accountCustomName, accountName, accountEmail }]
      await nextTick()
    }, [custom, name, email])
    const expected = [...new Set([custom, name, email].map(s => s?.trim()).filter(Boolean))]
    for (const value of expected) {
      const field = usage.getByText(value, { exact: true })
      assert.equal(await field.count(), 1, `missing or duplicated identity: ${value}`)
      assert.ok(await field.isVisible())
    }
    assert.equal(await usage.getByRole('button', { name: expected[0], exact: true }).count(), 1)
    assert.ok(await usage.getByText('Plus', { exact: true }).isVisible())
    if (!email?.trim())
      assert.equal(await usage.getByRole('button', { name: /邮箱/ }).count(), 0)
  }
  await page.evaluate(() => {
    window.qa.avatar.value = true
  })
  await usage.locator('[data-account-avatar]').waitFor()
  failure = 'query'
  await page.locator('#devices').click()
  const dialog = page.getByRole('dialog')
  const refresh = dialog.getByRole('button', { name: '刷新', exact: true })
  const signOutAll = dialog.getByRole('button', { name: '登出全部设备' })
  await dialog.locator('[aria-busy="true"][role="status"]').waitFor()
  assert.ok(await refresh.isDisabled())
  assert.equal(await signOutAll.count(), 0)
  firstQuery.resolve()
  await dialog.getByText('查询失败', { exact: true }).waitFor()
  assert.equal(await page.getByText('Device query rejected', { exact: true }).count(), 0)
  assert.equal(await dialog.getByText('暂无设备').count(), 0)
  assert.equal(await signOutAll.count(), 0)
  assert.ok(await refresh.isEnabled())
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  failure = ''
  await refresh.click()
  await dialog.getByText('Primary').waitFor()
  assert.equal(await dialog.getByRole('button', { name: '登出', exact: true }).first().isDisabled(), true)
  assert.equal(await dialog.getByRole('button', { name: '登出', exact: true }).first().getAttribute('aria-description'), '不可单独登出')
  failure = 'query'
  await refresh.click()
  await dialog.getByText('查询失败', { exact: true }).waitFor()
  assert.equal(await signOutAll.count(), 0)
  assert.equal(await dialog.getByText('Primary').count(), 0)
  failure = ''
  await refresh.click()
  await dialog.getByText('Secondary').waitFor()
  assert.ok(await signOutAll.isEnabled())
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  const expectedOperations = ['list', 'list', 'list', 'list']
  for (failure of ['account_changed', 'cpr_voided_early', 'unconfirmed', 'sign_out_unconfirmed', 'request_unconfirmed']) {
    const all = failure === 'request_unconfirmed'
    if (all) {
      await signOutAll.click()
      await page.getByRole('alertdialog').getByRole('button', { name: '登出全部设备' }).click()
    }
    else {
      await dialog.getByRole('button', { name: '登出', exact: true }).last().click()
    }
    await dialog.getByText('Secondary').waitFor({ state: 'detached' })
    const alert = dialog.getByRole('alert')
    assert.ok(await alert.isVisible())
    assert.ok((await alert.textContent()).includes(failure === 'unconfirmed' ? '无法确认登出结果' : `Refresh: ${failure}`))
    assert.equal(await signOutAll.count(), 0)
    assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
    expectedOperations.push(all ? 'all' : 'one')
    assert.deepEqual(operations, expectedOperations)
    await dialog.getByRole('button', { name: '刷新', exact: true }).click()
    await dialog.getByText('Secondary').waitFor()
    assert.equal(await alert.count(), 0)
    expectedOperations.push('list')
    assert.deepEqual(operations, expectedOperations)
  }
  failure = 'late'
  const pending = page.waitForRequest(request => request.url().endsWith('/accounts/devices/sign-out'))
  await dialog.getByRole('button', { name: '登出', exact: true }).last().click()
  await pending
  await page.evaluate(() => {
    window.qa.accountId.value = 'other'
  })
  await dialog.getByText('Other device').waitFor()
  delayed.resolve()
  assert.ok(await dialog.getByRole('button', { name: '关闭', exact: true }).isEnabled())
  assert.ok(await dialog.evaluate(el => el.contains(document.activeElement)), 'focus must remain in the dialog after the old device list is removed')
  await page.keyboard.press('Escape')
  await dialog.waitFor({ state: 'hidden' })
  await page.evaluate(() => {
    window.qa.accountId.value = 'example'
  })
  await page.locator('#devices').click()
  await dialog.getByText('Secondary').waitFor()
  assert.equal(await dialog.getByRole('alert').count(), 0)
  expectedOperations.push('one', 'other', 'list')
  failure = ''
  await dialog.getByRole('button', { name: '登出', exact: true }).last().click()
  await dialog.getByText('Secondary').waitFor({ state: 'detached' })
  await dialog.getByRole('button', { name: '登出全部设备' }).click()
  const confirm = page.getByRole('alertdialog')
  await confirm.waitFor()
  assert.deepEqual(operations, [...expectedOperations, 'one', 'list'])
  await confirm.getByRole('button', { name: '登出全部设备' }).click()
  await dialog.waitFor({ state: 'hidden' })
  assert.deepEqual(operations, [...expectedOperations, 'one', 'list', 'all'])
  assert.deepEqual(errors, [])
  process.stdout.write(`PASS ${width}px: pagination, clocks, expansion, snapshot, identity and device controls\n`)
}

async function main() {
  const server = await createServer({
    root: fileURLToPath(new URL('../..', import.meta.url)),
    server: { host: '127.0.0.1', port: 0 },
    plugins: [{
      name: 'isolated-v3690',
      configResolved(config) { config.server.proxy = {} },
      resolveId(id) { return id === '/fixture.js' ? '\0fixture' : undefined },
      load(id) { return id === '\0fixture' ? entry : undefined },
    }],
  })
  let browser
  try {
    const playwright = await import(process.env.PLAYWRIGHT_MODULE ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright')
    await server.listen()
    const base = `http://127.0.0.1:${server.httpServer.address().port}`
    browser = await playwright[process.env.QA_BROWSER || 'chromium'].launch()
    for (const width of [1280, 390, 320]) {
      const context = await browser.newContext({ viewport: { width, height: 800 } })
      await check(await context.newPage(), base, width)
      await context.close()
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
