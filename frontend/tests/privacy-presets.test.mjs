/* eslint-disable test/no-import-node-test -- Uses the built-in Node test runner. */
import assert from 'node:assert/strict'
import { webcrypto } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import { createTestRequire } from './helpers/i18n.mjs'

const source = readFileSync(new URL('../src/views/settings/components/privacy/presets.ts', import.meta.url), 'utf8')
const presets = {}
runInNewContext(ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
}).outputText, { exports: presets, require: createTestRequire(import.meta.url), crypto: webcrypto })

test('workspace and Git presets create independent disabled rules with ordered removals', () => {
  const workspace = presets.createPreset('session-workspace')
  const git = presets.createPreset('git-metadata')
  assert.equal(workspace.enabled, false)
  assert.equal(git.enabled, false)
  assert.notEqual(git.id, workspace.id)
  assert.equal(workspace.steps.length, 6)
  assert.equal(workspace.steps[0].action, 'anonymize_project')
  assert.equal(workspace.steps[1].action, 'rename_key')
  assert.deepEqual(workspace.steps.slice(2), git.steps)
  assert.deepEqual(Array.from(git.steps, step => [step.scope, step.selector, step.action, step.pattern]), [
    ['turn_metadata', '$.workspaces.*.associated_remote_urls', 'remove_field', null],
    ['turn_metadata', '$.workspaces.*.latest_git_commit_hash', 'remove_field', null],
    ['turn_metadata', '$.workspaces.*.has_changes', 'remove_field', null],
    ['desktop_git_context', '$.*', 'remove_field', null],
  ])
  git.steps[3].selector = '$.branch'
  assert.equal(workspace.steps[5].selector, '$.*')
  assert.equal(presets.createPreset('git-metadata').steps[3].selector, '$.*')
  assert.equal(presets.createPreset('workspace').steps.length, 2)
})

test('privacy field suggestions match the carriers in the editable sample', () => {
  const sample = presets.exampleRequest()
  const metadata = JSON.parse(sample.headers['x-codex-turn-metadata'][0])
  const fields = presets.fieldsByScope.value
  assert.equal(sample.body.client_metadata['x-codex-turn-metadata'], JSON.stringify(metadata))
  for (const key of ['workspace_kind', 'prediction_source_thread_id', 'prediction_source_turn_id']) {
    assert.ok(metadata[key])
    assert.ok(fields.turn_metadata.some(item => item.value === `$.${key}`))
  }
  assert.ok(fields.desktop_git_context.some(item => item.value === '$.*'))
  assert.ok(fields.request_body.some(item => item.value === '$.client_metadata.ws_request_header_oai_client_session'))
  assert.ok(sample.body.client_metadata.ws_request_header_oai_client_session)
  const item = sample.body.input[1]
  assert.equal(item.type, 'function_call_output')
  assert.equal(item.namespace, 'agent')
  assert.equal(item.name, 'codex_git_state')
  assert.ok(!Object.hasOwn(item, 'call_id'))
  assert.match(item.output, /^<environment_context><git .+<\/git><\/environment_context>$/u)
})
