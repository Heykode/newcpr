/* eslint-disable test/no-import-node-test -- these regressions use Node's built-in runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'

function load(name) {
  const exports = {}
  const { outputText } = ts.transpileModule(readFileSync(new URL(`../src/views/quality-ops/${name}.ts`, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, { exports, require: name => load(name.replace('./', '')) })
  return exports
}
const { newQualityConfig, qualityConfigDraft } = load('defaults')
const plain = value => JSON.parse(JSON.stringify(value))

test('new rules and templates share reference probe defaults without applying a remediation template', () => {
  const config = newQualityConfig('Asia/Shanghai')
  assert.equal(config.detectionMode, 'state_probe')
  assert.equal(config.model, 'gpt-6-astra')
  assert.equal(config.intervalSeconds, 120)
  assert.equal(config.repetitions, 1)
  assert.equal(config.excelFailureThreshold, 2)
  assert.equal(config.failureAction, 'none')
  assert.equal(config.failureTemplate, null)
  config.failureGroupIds.push('fixture')
  assert.deepEqual(plain(newQualityConfig('UTC').failureGroupIds), [])
})

test('editing legacy rules or templates never adopts new mode schedule or recovery behavior', () => {
  const legacy = { model: 'old-model', cron: '17 8 * * *', timezone: 'UTC', failureGroupIds: ['old-group'] }
  const draft = qualityConfigDraft({ ...legacy, autoRestore: true }, 'Asia/Shanghai')
  assert.equal(draft.autoRestore, true)
  assert.equal(draft.recoveryAction, undefined)
  assert.equal(draft.detectionMode, 'answer')
  assert.equal(draft.model, 'old-model')
  assert.equal(draft.intervalSeconds, null)
  assert.equal(draft.cron, legacy.cron)
  assert.equal(draft.timezone, 'UTC')
  assert.equal(draft.excelFailureThreshold, 1)
  draft.failureGroupIds.push('new-group')
  assert.deepEqual(legacy.failureGroupIds, ['old-group'])
})

test('explicit saved thresholds and custom schedules survive editing and template reuse', () => {
  const config = { ...newQualityConfig('UTC'), model: 'custom', intervalSeconds: 17, excelFailureThreshold: 7 }
  assert.deepEqual(plain(qualityConfigDraft(config, 'Asia/Shanghai')), plain(config))
  const oldProbe = { ...config }
  delete oldProbe.excelRecoveryThreshold
  assert.equal(qualityConfigDraft(oldProbe, 'UTC').excelRecoveryThreshold, undefined)
})

test('optional answer presets keep saved questions and state probe defaults untouched', () => {
  const { QUESTION_PRESETS, CANDY_REFERENCE_ANSWER, FINAL_ANSWER_JUDGE_PROMPT } = load('presets')
  assert.equal(CANDY_REFERENCE_ANSWER, '21')
  assert.equal(newQualityConfig('UTC').detectionMode, 'state_probe')
  assert.deepEqual(Array.from(QUESTION_PRESETS, row => row.referenceAnswer), ['29', '7.5', '96'])
  assert.ok(QUESTION_PRESETS.every(row => row.prompt.includes('FINAL_ANSWER=')))
  assert.ok(FINAL_ANSWER_JUDGE_PROMPT.includes('unknown'))
  const custom = { ...newQualityConfig('UTC'), detectionMode: 'answer', prompt: 'Custom question', referenceAnswer: 'saved answer' }
  assert.equal(qualityConfigDraft(custom, 'UTC').prompt, 'Custom question')
  // Enumerate the largest draw with no differently-shaped apple/peach pair.
  let largest = 0
  for (let ar = 0; ar <= 7; ar++) {
    for (let pr = 0; pr <= 9; pr++) {
      for (let as = 0; as <= 7; as++) {
        for (let ps = 0; ps <= 6; ps++) {
          if (!(ar && ps) && !(as && pr))
            largest = Math.max(largest, ar + pr + as + ps + 12)
        }
      }
    }
  }
  assert.equal(largest + 1, Number(QUESTION_PRESETS[0].referenceAnswer))
})
