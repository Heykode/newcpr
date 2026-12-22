/* eslint-disable test/no-import-node-test -- Node's built-in runner matches existing tests. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'

const { outputText } = ts.transpileModule(readFileSync(new URL('../src/views/usage/utils/records.ts', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
})
const module = { exports: {} }
runInNewContext(outputText, {
  exports: module.exports,
  require: name => ({
    '@/utils/object': { isRecord: value => value !== null && typeof value === 'object' && !Array.isArray(value) },
    './format': { formatPercent: value => value == null ? '—' : new Intl.NumberFormat('zh-CN', { style: 'percent', maximumFractionDigits: 1 }).format(value), formatDuration: value => value === null ? 'missing' : `${value}ms` },
  })[name],
})
const { usagePerformanceDetails, usageLatencyDetails, usageTokenDetails } = module.exports
function record(overrides = {}) {
  return {
    latencyMs: 3500,
    firstTokenLatencyMs: 1000,
    latencyDetails: { firstTokenMs: 500, firstEventMs: 100, upstreamResponseMs: 2500 },
    tokenDetails: { outputTokens: 125 },
    ...overrides,
  }
}

test('throughput uses the completed upstream response duration without subtracting reasoning', () => {
  const result = usagePerformanceDetails(record())
  assert.equal(result.throughputDisplay, '50 tok/s')
  assert.equal(result.firstTokenDisplay, '1000ms')
  assert.equal(usageLatencyDetails(record()).firstOutputDisplay, '1000ms')
  for (const firstTokenLatencyMs of [null, 0, 1000]) {
    for (const latencyMs of [null, 0, 3500, 60000]) {
      assert.equal(usagePerformanceDetails(record({ firstTokenLatencyMs, latencyMs })).throughputDisplay, '50 tok/s')
    }
  }
  assert.equal(usageLatencyDetails(record()).totalDisplay, '3500ms')
})

test('model durations keep zero and fractional milliseconds and ignore malformed values', () => {
  const value = record({ latencyDetails: {
    upstreamApiOverheadMs: 0,
    upstreamEngineMs: 50,
    upstreamModelTtftMs: 11.5,
    upstreamModelGenerationMs: 23,
    upstreamPreVisibleInferenceMs: 4,
  } })
  const items = usageLatencyDetails(value).transportItems
  assert.deepEqual(Array.from(items, item => item.value), ['0ms', '50ms', '11.5 ms', '23ms', '4ms'])
  value.latencyDetails = { upstreamModelTtftMs: -1, upstreamEngineMs: Number.NaN }
  assert.equal(usageLatencyDetails(value).transportItems.length, 0)
})

test('fresh input display subtracts both caches without changing raw usage, totals or billing', () => {
  const tokenDetails = Object.freeze({
    inputTokens: 10000,
    cachedTokens: 7000,
    cacheWriteTokens: 1000,
    outputTokens: 500,
    totalTokens: 10500,
    inputTokensDisplay: '10,000',
    cachedTokensDisplay: '7,000',
    cacheWriteTokensDisplay: '1,000',
  })
  const value = record({ tokenDetails, billing: { totalAmount: '1.25' } })
  const projected = usageTokenDetails(value)
  assert.equal(projected.inputTokens, 2000)
  assert.equal(projected.totalInputTokensDisplay, '10,000')
  assert.equal(projected.cacheHitRate, 0.7)
  assert.equal(projected.cacheHitRateDisplay, '70%')
  assert.equal(projected.inputTokensDisplay, '2,000')
  assert.equal(projected.totalTokens, 10500)
  assert.equal(projected.cachedTokensDisplay, '7,000')
  assert.equal(projected.cacheWriteTokensDisplay, '1,000')
  assert.equal(value.tokenDetails.inputTokens, 10000)
  assert.equal(value.billing.totalAmount, '1.25')
  assert.equal(usageTokenDetails(value).inputTokens, 2000)
})

test('fresh input display preserves unknown input and clamps cache underflow to zero', () => {
  for (const [inputTokens, cachedTokens, cacheWriteTokens, expected] of [
    [null, 5, 2, null],
    [10, null, null, 10],
    [10, 8, 5, 0],
    [0, 0, 0, 0],
  ]) {
    const projected = usageTokenDetails(record({ tokenDetails: {
      inputTokens,
      cachedTokens,
      cacheWriteTokens,
      inputTokensDisplay: 'missing',
    } }))
    assert.equal(projected.inputTokens, expected)
    assert.equal(projected.inputTokensDisplay, expected === null ? 'missing' : String(expected))
  }
})

test('missing upstream duration uses an explicitly approximate total duration without mutating measurements', () => {
  for (const upstreamResponseMs of [undefined, null, 0, -1, '2500', Number.NaN, Number.POSITIVE_INFINITY]) {
    const latencyDetails = Object.freeze({ upstreamResponseMs, firstEventMs: 100, firstTokenMs: 500 })
    const value = Object.freeze(record({ latencyDetails }))
    const performance = usagePerformanceDetails(value)
    assert.equal(performance.throughputDisplay, '≈ 35.7 tok/s')
    assert.match(performance.throughputDescription, /等待、重试和网络时间/)
    assert.equal(value.latencyDetails, latencyDetails)
    assert.equal(value.latencyDetails.upstreamResponseMs, upstreamResponseMs)
  }
  assert.equal(usagePerformanceDetails(record({ latencyDetails: null })).throughputDisplay, '≈ 35.7 tok/s')
  assert.equal(usagePerformanceDetails(record({ latencyDetails: {} })).throughputDisplay, '≈ 35.7 tok/s')
})

test('missing or invalid measurements never invent throughput or substitute the first lifecycle event', () => {
  for (const overrides of [
    { tokenDetails: null },
    { tokenDetails: { outputTokens: 0 } },
    { tokenDetails: { outputTokens: -1 } },
    { tokenDetails: { outputTokens: Number.NaN } },
    { tokenDetails: { outputTokens: Number.POSITIVE_INFINITY } },
    ...[undefined, null, 0, -1, '2500', Number.NaN, Number.POSITIVE_INFINITY]
      .map(latencyMs => ({ latencyMs, latencyDetails: { firstEventMs: 100, firstTokenMs: 500 } })),
  ]) {
    const value = usagePerformanceDetails(record(overrides)).throughputDisplay
    assert.equal(value, '\u2014')
    assert.doesNotMatch(value, /NaN|Infinity/)
  }
})

test('cache read fraction keeps unknown and extreme values distinct', () => {
  for (const [inputTokens, cachedTokens, expected] of [
    [0, 0, '—'],
    [null, 1, '—'],
    [1, null, '—'],
    [10, -1, '—'],
    [10, 11, '—'],
    [10000, 0, '0%'],
    [10000, 1, '<0.1%'],
    [10000, 10, '0.1%'],
    [10000, 9990, '99.9%'],
    [10000, 9999, '>99.9%'],
    [10000, 10000, '100%'],
  ]) {
    assert.equal(usageTokenDetails(record({ tokenDetails: { inputTokens, cachedTokens } })).cacheHitRateDisplay, expected)
  }
})
