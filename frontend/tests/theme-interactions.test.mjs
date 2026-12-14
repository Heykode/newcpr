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
function load(filename, dependencies = {}) {
  if (cache.has(filename))
    return cache.get(filename)
  const exports = {}
  cache.set(filename, exports)
  const { outputText } = ts.transpileModule(readFileSync(filename, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2024 },
  })
  runInNewContext(outputText, {
    exports,
    require: name => dependencies[name] ?? (name.startsWith('.') ? load(resolve(dirname(filename), `${name}.ts`)) : require(name)),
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
    assert.equal(custom.tokens['--cp-segmented-track-bg'], ordinary.tokens['--cp-segmented-track-bg'])
    const segmented = createTheme({ name, customization: { tokenOverrides: { '--cp-segmented-track-bg': '#BADA5580' } } })
    assert.equal(segmented.tokens['--cp-segmented-track-bg'], '#BADA5580')
    assert.equal(segmented.tokens['--cp-input-bg'], ordinary.tokens['--cp-input-bg'])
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

test('only light soft cards use the shorter outer shadow and respect shadow strength', () => {
  const { createTheme } = load(resolve(root, 'core/resolve.ts'))
  const shadow = (name, preset, shadowStrength, colorId = 'relay-blue') =>
    createTheme({ name, colorId, preset, customization: { seed: { shadowStrength } } }).tokens['--cp-card-shadow']
  assert.match(shadow('light', 'soft', 100), /0 10px 20px -14px #[\dA-F]{8}$/u)
  assert.match(shadow('dark', 'soft', 100), /0 8px 18px -12px #[\dA-F]{8}$/u)
  assert.match(shadow('light', 'default', 100), /0 10px 22px -18px/u)
  assert.notEqual(shadow('light', 'soft', 60), shadow('light', 'soft', 100))
  assert.equal(shadow('light', 'soft', 0), 'none')
  assert.equal(shadow('light', 'soft', 100, 'qianxing'), 'none')
})

test('soft material changes only the default sidebar radius and keeps explicit component dimensions', () => {
  const { createTheme } = load(resolve(root, 'core/resolve.ts'))
  for (const name of ['light', 'dark']) {
    for (const customization of [{}, { seed: { borderRadius: 7, fontSize: 15 }, component: { cardBorderRadius: 11, layoutSiderBorderRadius: 9, modalBorderRadius: 4, notificationBorderRadius: 3 } }]) {
      const plain = createTheme({ name, preset: 'default', customization })
      const soft = createTheme({ name, preset: 'soft', customization })
      for (const key of Object.keys(plain.tokens).filter(key => /radius|height|width|padding|gap|font-size/.test(key)))
        assert.equal(soft.tokens[key], key === '--cp-layout-sider-border-radius' && !customization.component ? '18px' : plain.tokens[key], `${name}: ${key}`)
      assert.equal(plain.tokens['--cp-layout-sider-border-radius'], customization.component ? '9px' : '0px')
      assert.equal(soft.tokens['--cp-modal-border-radius'], customization.component ? '4px' : '10px')
      assert.equal(soft.tokens['--cp-notification-border-radius'], customization.component ? '3px' : '10px')
      assert.notEqual(soft.tokens['--cp-card-bg-image'], plain.tokens['--cp-card-bg-image'])
    }
    const soft = createTheme({ name, preset: 'soft' })
    assert.equal(soft.seedTokens.borderRadius, 6)
    assert.equal(soft.tokens['--cp-card-border-radius'], '10px')
    assert.equal(soft.tokens['--cp-layout-sider-border-radius'], '18px')
    assert.equal(soft.tokens['--cp-modal-mask-filter'], 'blur(1.5px)')
  }
})

function withThemeEditor(run) {
  const { ref, effectScope } = require('vue')
  const theme = Object.assign({}, ...['core/resolve', 'core/constants', 'core/normalize', 'namespace'].map(name => load(resolve(root, `${name}.ts`))))
  const store = {
    themeMode: ref('light'),
    themePreset: ref('soft'),
    themeColor: ref('relay-blue'),
    customThemeColor: ref(theme.DEFAULT_CUSTOM_THEME_COLOR),
    themeCustomization: ref({}),
    preferredDark: ref(true),
    setThemeConfiguration({ mode, preset, color, customColor, customization }) {
      store.themeMode.value = mode
      store.themePreset.value = preset
      store.themeColor.value = color
      store.customThemeColor.value = customColor
      store.themeCustomization.value = JSON.parse(JSON.stringify(customization))
      return true
    },
  }
  const file = resolve(root, '../views/theme/composables/useThemeEditor.ts')
  cache.delete(file)
  const { useThemeEditor } = load(file, {
    '@/theme': theme,
    '@/utils/color': load(resolve(root, '../utils/color.ts')),
    '@/stores/modules/theme': { useThemeStore: () => store },
    'pinia': { storeToRefs: value => value },
  })
  const scope = effectScope()
  const open = () => scope.run(useThemeEditor)
  try {
    run(open(), store, open)
  }
  finally {
    scope.stop()
  }
}

test('preset changes preserve only manual edits and restoring derived values removes overrides', () => {
  withThemeEditor((editor, store) => {
    editor.applyProfile('deep-teal')
    editor.setMode('system')
    assert.equal(editor.previewTheme.value, 'dark')
    editor.setSeedNumber('fontSize', 16)
    editor.setComponentNumber('cardBorderRadius', 14, '--cp-card-border-radius')
    editor.setTokenOverride('--cp-input-bg', '#AACCEE88')
    editor.applyProfile('signal-violet')
    assert.equal(editor.draft.value.preset, 'soft')
    assert.equal(editor.resolvedPreview.value.seedTokens.controlHeight, 42)
    assert.equal(editor.resolvedPreview.value.seedTokens.fontSize, 16)
    assert.equal(editor.resolvedPreview.value.tokens['--cp-card-border-radius'], '14px')
    assert.equal(editor.resolvedPreview.value.tokens['--cp-input-bg'], '#AACCEE88')
    assert.equal(store.themeColor.value, 'relay-blue')
    editor.setSeedNumber('fontSize', 14)
    editor.setComponentNumber('cardBorderRadius', 8, '--cp-card-border-radius')
    editor.setTokenOverride('--cp-input-bg', editor.defaultTokens.value['--cp-input-bg'])
    assert.equal(editor.draft.value.customization.tokenOverrides, undefined)
    editor.applyProfile('relay-blue')
    assert.deepEqual(Object.keys(editor.draft.value.customization), [])
    editor.resetDraft()
    assert.equal(editor.dirty.value, false)
    assert.equal(editor.previewTheme.value, 'light')
  })
})

test('manual dimensions survive matching presets, save and reload until explicitly reset', () => {
  withThemeEditor((editor, store, open) => {
    editor.setComponentNumber('cardBorderRadius', 8, '--cp-card-border-radius')
    editor.setSeedNumber('controlHeight', 42)
    editor.applyProfile('signal-violet')
    assert.equal(editor.save(), true)
    const loaded = open()
    loaded.applyProfile('deep-teal')
    assert.equal(loaded.resolvedPreview.value.tokens['--cp-card-border-radius'], '8px')
    assert.equal(loaded.resolvedPreview.value.seedTokens.controlHeight, 42)
    assert.equal(loaded.resolvedPreview.value.tokens['--cp-modal-border-radius'], '6px')
    loaded.resetDraft()
    loaded.resetComponentNumber('cardBorderRadius')
    loaded.resetSeed('controlHeight')
    assert.equal(loaded.modificationCount.value, 2)
    assert.equal(loaded.save(), true)
    const reset = open()
    reset.applyProfile('deep-teal')
    assert.equal(reset.resolvedPreview.value.tokens['--cp-card-border-radius'], '6px')
    assert.equal(reset.resolvedPreview.value.seedTokens.controlHeight, 36)
    store.themeCustomization.value = { seed: { controlHeight: 42 }, component: { cardBorderRadius: 8 } }
    const legacy = open()
    legacy.applyProfile('deep-teal')
    assert.equal(legacy.resolvedPreview.value.tokens['--cp-card-border-radius'], '8px')
    assert.equal(legacy.resolvedPreview.value.seedTokens.controlHeight, 42)
  })
})

test('partial legacy themes and stale inheritance markers cannot discard manual values', () => {
  withThemeEditor((_editor, store, open) => {
    store.themeColor.value = 'signal-violet'
    store.themeCustomization.value = { seed: { fontSize: 16 } }
    const legacy = open()
    legacy.setPrimaryColor('#FF5511')
    legacy.resetPrimaryColor()
    assert.equal(legacy.draft.value.color, 'signal-violet')
    assert.equal(legacy.dirty.value, false)
    store.themeCustomization.value = {
      profile: { id: 'signal-violet', inherited: ['fontSize', 'colorBgBase', 'controlHeight'] },
      seed: { fontSize: 16, colorBgBase: '#FFFFFF', controlHeight: 42 },
    }
    const stale = open()
    stale.applyProfile('deep-teal')
    assert.equal(stale.resolvedPreview.value.seedTokens.fontSize, 16)
    assert.equal(stale.resolvedPreview.value.tokens['--cp-color-bg-container'], '#FFFFFF')
    assert.equal(stale.resolvedPreview.value.seedTokens.controlHeight, 36)
  })
})

test('a custom primary color retains the dimension source across reload and reset', () => {
  withThemeEditor((editor, _store, open) => {
    editor.applyProfile('deep-teal')
    editor.setPrimaryColor('#FF5511')
    editor.setSeedNumber('fontSize', 16)
    assert.equal(editor.save(), true)
    const loaded = open()
    loaded.setSeedNumber('controlHeight', 48)
    loaded.resetSeed('controlHeight')
    assert.equal(loaded.resolvedPreview.value.seedTokens.controlHeight, 36)
    loaded.resetDraft()
    loaded.applyProfile('signal-violet')
    assert.equal(loaded.resolvedPreview.value.seedTokens.controlHeight, 42)
    assert.equal(loaded.resolvedPreview.value.seedTokens.fontSize, 16)
    assert.equal(loaded.resolvedPreview.value.tokens['--cp-card-border-radius'], '8px')
    loaded.restoreDefaults()
    loaded.setPrimaryColor('#FF5511')
    assert.equal(loaded.resolvedPreview.value.tokens['--cp-card-border-radius'], '10px')
    loaded.resetPrimaryColor()
    assert.equal(loaded.draft.value.color, 'qianxing')
    loaded.applyProfile('relay-blue')
    assert.deepEqual(Object.keys(loaded.draft.value.customization), [])
  })
})

test('explicit scheme background colors survive save until reset to the preset or soft surface', () => {
  withThemeEditor((editor, _store, open) => {
    for (const [mode, color] of [['light', '#FFFFFF'], ['dark', '#111A29']]) {
      for (const [profile, material] of [['qianxing', 'default'], ['relay-blue', 'soft']]) {
        editor.restoreDefaults()
        editor.setMode(mode)
        editor.applyProfile(profile)
        editor.selectMaterial(material)
        if (material === 'soft')
          editor.setPrimaryColor('#FF5511')
        const original = editor.resolvedPreview.value.tokens['--cp-color-bg-container']
        assert.notEqual(original, color)
        editor.setSeedColor('colorBgBase', '#DDEEFF')
        editor.setSeedColor('colorBgBase', color)
        assert.equal(editor.resolvedPreview.value.tokens['--cp-color-bg-container'], color)
        assert.equal(editor.save(), true)
        const loaded = open()
        assert.equal(loaded.draft.value.customization.seed.colorBgBase, color)
        loaded.resetSeed('colorBgBase')
        assert.equal(loaded.resolvedPreview.value.tokens['--cp-color-bg-container'], original)
        loaded.resetDraft()
        assert.equal(loaded.resolvedPreview.value.tokens['--cp-color-bg-container'], color)
      }
    }
  })
})

test('festival dates use local Christmas boundaries and Beijing lunar new year boundaries', () => {
  const { festivalOn } = load(resolve(root, '../composables/useFestival.ts'))
  assert.equal(festivalOn(new Date(2026, 11, 19, 23, 59, 59)), undefined)
  assert.equal(festivalOn(new Date(2026, 11, 20)), 'christmas')
  assert.equal(festivalOn(new Date(2026, 11, 26, 23, 59, 59)), 'christmas')
  assert.equal(festivalOn(new Date(2026, 11, 27)), undefined)
  assert.equal(festivalOn(new Date('2027-02-04T15:59:59.999Z')), undefined)
  assert.equal(festivalOn(new Date('2027-02-04T16:00:00Z')), 'spring')
  assert.equal(festivalOn(new Date('2027-02-12T15:59:59.999Z')), 'spring')
  assert.equal(festivalOn(new Date('2027-02-12T16:00:00Z')), undefined)
  assert.equal(festivalOn(new Date('2101-02-01T00:00:00Z')), undefined)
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
