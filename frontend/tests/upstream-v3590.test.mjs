/* eslint-disable test/no-import-node-test -- Node regression runner. */
import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { createI18n } from 'vue-i18n'

for (const locale of ['zh-Hans', 'zh-Hant', 'en']) {
  test(`usage errors retain localized reasons and native diagnostics in ${locale}`, () => {
    const directory = new URL(`../src/i18n/locales/${locale}/`, import.meta.url)
    const messages = Object.assign({}, ...readdirSync(directory).filter(name => name.endsWith('.json')).map(name => JSON.parse(readFileSync(new URL(name, directory), 'utf8'))))
    const i18n = createI18n({ legacy: false, locale, fallbackLocale: false, messages: { [locale]: messages } })
    const exports = {}
    const { outputText } = ts.transpileModule(readFileSync(new URL('../src/views/usage/utils/errors.ts', import.meta.url), 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS } })
    runInNewContext(outputText, { exports, require: (name) => {
      assert.equal(name, '@/i18n')
      return i18n.global
    } })
    const { usageErrorSummary } = exports
    const { t } = i18n.global
    for (const [record, key] of [
      [{ provider: 'openai', errorKind: 'invalid_request', errorCode: 'context_length_exceeded' }, 'usage.error.contextTooLong'],
      [{ provider: 'openai', errorKind: 'rate_limited', errorCode: 'websocket_connection_limit_reached' }, 'usage.error.connectionLimit'],
      [{ provider: 'xai', errorKind: 'invalid_request', errorCode: 'context_length_exceeded' }, 'common.errors.invalidParameters'],
      [{ provider: 'openai', errorCode: 'previous_response_not_found', errorKind: 'continuation_recovery_required', continuationUnavailableReason: 'reused_connection_lost', upstreamConnectionExitReason: 'max_age_expired' }, 'usage.error.continuationExpired'],
      [{ errorKind: 'rate_limited', errorCode: 'upstream_capacity_unavailable' }, 'usage.error.upstreamCapacityUnavailable'],
      [{ errorKind: 'rate_limited' }, 'usage.error.requestLimited'],
      [{ errorKind: 'continuation_recovery_required', continuationUnavailableReason: 'reused_connection_lost', upstreamConnectionExitReason: 'max_age_expired' }, 'usage.error.continuationExpired'],
      [{ websocketCloseCode: 1012 }, 'usage.error.upstreamRestarted'],
      [{ errorCode: 'concurrency_queue_full' }, 'usage.error.queueFull'],
    ]) {
      assert.notEqual(t(key), key)
      assert.equal(usageErrorSummary({ ...record, errorMessage: 'Raw upstream fixture' }), t(key))
    }
    assert.equal(usageErrorSummary({ errorCode: 'future_code', errorMessage: 'Raw upstream fixture' }), 'Raw upstream fixture')
  })
}
