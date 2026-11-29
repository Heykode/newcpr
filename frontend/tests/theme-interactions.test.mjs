/* eslint-disable test/no-import-node-test -- local theme regression runner. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'

const require = createRequire(import.meta.url)
const cache = new Map()
function load(filename) {
  if (cache.has(filename))
    return cache.get(filename)
  const exports = {}
  cache.set(filename, exports)
  const { outputText } = ts.transpileModule(readFileSync(filename, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, {
    exports,
    require: name => name.startsWith('.') ? load(resolve(dirname(filename), `${name}.ts`)) : require(name),
  })
  return exports
}
const root = fileURLToPath(new URL('../src/theme/', import.meta.url))
const { resolveTheme } = load(resolve(root, 'core/resolve.ts'))
const { THEME_COLOR_PRESETS } = load(resolve(root, 'core/constants.ts'))

test('preset surface colors do not rewrite seeds and explicit background still wins', () => {
  const { createTheme } = load(resolve(root, 'core/resolve.ts'))
  const { PRESET_SURFACE_BACKGROUNDS } = load(resolve(root, 'core/constants.ts'))
  for (const name of ['light', 'dark']) {
    const baseline = createTheme({ name, colorId: 'relay-blue' })
    for (const colorId of Object.keys(PRESET_SURFACE_BACKGROUNDS)) {
      const preset = createTheme({ name, colorId })
      assert.equal(preset.seedTokens.colorBgBase, baseline.seedTokens.colorBgBase)
      assert.notEqual(preset.tokens['--cp-color-bg-container'], baseline.tokens['--cp-color-bg-container'])
      const customization = { seed: { colorBgBase: '#234567' } }
      const custom = createTheme({ name, colorId, customization })
      assert.equal(custom.seedTokens.colorBgBase, '#234567')
      assert.equal(custom.tokens['--cp-color-bg-container'], createTheme({ name, colorId: 'relay-blue', customization }).tokens['--cp-color-bg-container'])
    }
    const ordinary = createTheme({ name })
    const custom = createTheme({ name, customization: { tokenOverrides: { '--cp-input-bg': '#BADA5580' } } })
    assert.equal(custom.tokens['--cp-input-bg'], '#BADA5580')
    assert.match(custom.tokens['--cp-input-tag-bg'], /^#[\dA-F]{8}$/u)
    assert.equal(custom.tokens['--cp-input-tag-bg'], ordinary.tokens['--cp-input-tag-bg'])
    assert.equal(custom.tokens['--cp-segmented-track-bg'], '#BADA5580')
  }
})

test('theme overrides allow alpha only for supported controls and retain native namespaces', () => {
  const { normalizeThemeCustomization, supportsThemeTokenAlpha } = load(resolve(root, 'core/normalize.ts'))
  const { createThemeVars } = load(resolve(root, 'namespace.ts'))
  const overrides = normalizeThemeCustomization({ tokenOverrides: {
    '--cp-input-bg': '#11223344',
    '--cp-button-secondary-bg': '#22334455',
    '--cp-card-bg': '#11223344',
    '--cp-color-text': '#112233',
  } }).tokenOverrides
  assert.equal(overrides['--cp-input-bg'], '#11223344')
  assert.equal(overrides['--cp-button-secondary-bg'], '#22334455')
  assert.equal(overrides['--cp-card-bg'], undefined)
  assert.equal(supportsThemeTokenAlpha('--cp-input-bg'), true)
  assert.equal(createThemeVars({ 'input-bg': '#11223344' })['--cp-input-bg'], '#11223344')
})

test('theme presets retain focus feedback even without decorative shadows', () => {
  for (const theme of ['light', 'dark']) {
    for (const preset of THEME_COLOR_PRESETS) {
      const { tokens } = resolveTheme(theme, preset.id, '#1677ff', { seed: { shadowStrength: 0 } })
      assert.equal(tokens['--cp-input-hover-bg'], tokens['--cp-input-active-bg'])
      if (preset.id === 'qianxing') {
        assert.match(tokens['--cp-input-shadow'], /inset 0 0 0 1px/)
        assert.match(tokens['--cp-input-active-shadow'], /0 0 0 2px/)
        assert.notEqual(tokens['--cp-input-active-shadow'], tokens['--cp-input-hover-shadow'])
      }
      else {
        assert.equal(tokens['--cp-input-hover-shadow'], tokens['--cp-input-active-shadow'])
        assert.match(tokens['--cp-input-active-shadow'], /0 0 0 3px/)
      }
      assert.notEqual(tokens['--cp-input-error-active-bg'], tokens['--cp-input-active-bg'])
    }
  }
})

test('upstream material and complete profiles keep explicit customization last', () => {
  const { createTheme } = load(resolve(root, 'core/resolve.ts'))
  const { themeProfiles } = load(resolve(root, 'core/constants.ts'))
  for (const name of ['light', 'dark']) {
    for (const colorId of Object.keys(themeProfiles)) {
      const profile = themeProfiles[colorId]
      const full = createTheme({ name, colorId, ...profile })
      assert.equal(full.preset, profile.preset)
      assert.ok(full.tokens['--cp-card-bg-image'])
      assert.ok(full.tokens['--cp-layout-sider-bg-image'])
    }
    const soft = createTheme({ name, preset: 'soft', customization: { seed: { borderRadius: 7 }, component: { cardBorderRadius: 11 } } })
    assert.equal(soft.seedTokens.borderRadius, 7)
    assert.equal(soft.tokens['--cp-card-border-radius'], '11px')
    assert.equal(createTheme({ name }).preset, 'default')
    assert.notEqual(createTheme({ name, preset: 'soft' }).tokens['--cp-card-bg-image'], createTheme({ name }).tokens['--cp-card-bg-image'])
  }
})

test('switching material preserves default and customized component dimensions', () => {
  const { createTheme } = load(resolve(root, 'core/resolve.ts'))
  for (const name of ['light', 'dark']) {
    for (const customization of [{}, { seed: { borderRadius: 7, fontSize: 15 }, component: { cardBorderRadius: 11 } }]) {
      const plain = createTheme({ name, preset: 'default', customization })
      const soft = createTheme({ name, preset: 'soft', customization })
      for (const key of Object.keys(plain.tokens).filter(key => /radius|height|width|padding|gap|font-size/.test(key)))
        assert.equal(soft.tokens[key], plain.tokens[key], `${name}: ${key}`)
      assert.notEqual(soft.tokens['--cp-card-bg-image'], plain.tokens['--cp-card-bg-image'])
    }
    const soft = createTheme({ name, preset: 'soft' })
    assert.equal(soft.seedTokens.borderRadius, 6)
    assert.equal(soft.tokens['--cp-card-border-radius'], '10px')
    assert.equal(soft.tokens['--cp-layout-sider-border-radius'], '0px')
  }
})

test('changing profiles retains functional colors and follows scheme defaults only when unedited', () => {
  const { createTheme, resolveThemeProfile } = load(resolve(root, 'core/resolve.ts'))
  const { SEED_COLORS_BY_SCHEME } = load(resolve(root, 'core/constants.ts'))
  for (const preset of THEME_COLOR_PRESETS) {
    for (const name of ['light', 'dark']) {
      const defaults = createTheme({ name, colorId: preset.id, ...resolveThemeProfile(preset.id) })
      for (const [key, value] of Object.entries(SEED_COLORS_BY_SCHEME[name])) {
        const expected = preset.id === 'qianxing' && key === 'colorLink'
          ? preset.seed
          : preset.id === 'qianxing' && key === 'colorTextBase' ? (name === 'light' ? '#302E29' : '#EEECE5') : value
        assert.equal(defaults.seedTokens[key], expected)
      }
      const seed = { colorSuccess: '#225577', colorBgBase: '#334455', colorLink: '#556677', borderRadius: 99 }
      const profile = resolveThemeProfile(preset.id, seed)
      const custom = createTheme({ name, colorId: preset.id, ...profile })
      for (const key of ['colorSuccess', 'colorBgBase', 'colorLink'])
        assert.equal(custom.seedTokens[key], seed[key])
      assert.notEqual(custom.seedTokens.borderRadius, 99)
      assert.equal(seed.borderRadius, 99)
    }
  }
})
