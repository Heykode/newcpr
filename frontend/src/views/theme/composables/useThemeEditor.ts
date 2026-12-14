import type {
  ThemeColorId,
  ThemeColorPresetId,
  ThemeComponentOverrides,
  ThemeCustomization,
  ThemeMode,
  ThemePresetId,
  ThemeSeedColors,
  ThemeSeedDimensions,
  ThemeSeedOverrides,
  ThemeTokenName,
} from '@/theme'

import { omitBy } from 'es-toolkit'
import { storeToRefs } from 'pinia'
import { computed, ref, shallowRef, watch } from 'vue'

import { useThemeStore } from '@/stores/modules/theme'
import {
  createTheme,
  createThemeSeedTokens,
  createThemeVars,
  DEFAULT_CUSTOM_THEME_COLOR,
  DEFAULT_THEME_COLOR,
  DEFAULT_THEME_MODE,
  defaultThemePresetId,
  isThemeColorId,
  isThemeMode,
  isThemePresetId,
  normalizeThemeCustomization,
  resolveThemeName,
  themeProfiles,
} from '@/theme'
import { normalizeHexColor } from '@/utils/color'

type ThemeEditorScope = 'global' | 'component'
export type ThemeEditorGlobalCategory = 'color' | 'size' | 'style'
export type ThemeEditorPreview = 'page' | 'components'
export type ThemeEditorComponent
  = 'action'
    | 'form'
    | 'surface'
    | 'data'
    | 'navigation'
    | 'layout'

export interface ThemeEditorDraft {
  preset: ThemePresetId
  mode: ThemeMode
  color: ThemeColorId
  customColor: string
  customization: ThemeCustomization
}

type ComponentNumberKey = keyof ThemeComponentOverrides

export function useThemeEditor() {
  const themeStore = useThemeStore()
  const {
    activeFestival,
    themeMode,
    themePreset,
    themeColor,
    customThemeColor,
    themeCustomization,
    preferredDark,
  } = storeToRefs(themeStore)

  const saved = ref(createStoreDraft())
  const draft = ref(cloneDraft(saved.value))
  const scope = shallowRef<ThemeEditorScope>('global')
  const globalCategory = shallowRef<ThemeEditorGlobalCategory>('color')
  const preview = shallowRef<ThemeEditorPreview>('page')
  const previewTheme = computed(() => resolveThemeName(draft.value.mode, preferredDark.value))
  const component = shallowRef<ThemeEditorComponent>('action')
  const query = shallowRef('')

  const themeOptions = computed(() => ({
    name: previewTheme.value,
    preset: draft.value.preset,
    colorId: draft.value.color,
    primaryColor: draft.value.customColor,
  }))
  const resolvedPreview = computed(() => createTheme({
    ...themeOptions.value,
    customization: draft.value.customization,
  }))

  // 单项恢复保留当前预设的尺寸，组件样式继续跟随用户设置的全局颜色和阴影强度。
  const profileId = computed(() => draft.value.color === 'custom'
    ? draft.value.customization.profile?.id
    : draft.value.color)
  const profile = computed<ThemeCustomization>(() => profileId.value ? themeProfiles[profileId.value].customization : {})
  const manual = computed(() => manualOverrides(draft.value.customization))
  const defaultSeed = computed(() => createThemeSeedTokens({
    ...themeOptions.value,
    customization: profile.value,
  }))
  const defaultTokens = computed(() => createTheme({
    ...themeOptions.value,
    customization: { seed: draft.value.customization.seed, component: profile.value.component },
  }).tokens)
  const previewStyle = computed<Record<string, string>>(() => ({
    ...createThemeVars(Object.fromEntries(Object.entries(resolvedPreview.value.tokens).map(([name, value]) => [name.slice('--cp-'.length), value]))),
    colorScheme: previewTheme.value,
  }))
  const modificationCount = computed(() => countDraftChanges(saved.value, draft.value))
  const dirty = computed(() => modificationCount.value > 0)

  watch(
    [
      themeMode,
      themePreset,
      themeColor,
      customThemeColor,
      themeCustomization,
    ],
    () => {
      const hadUnsavedChanges = dirty.value
      saved.value = createStoreDraft()
      if (!hadUnsavedChanges)
        draft.value = cloneDraft(saved.value)
    },
    { deep: true },
  )

  function createStoreDraft(): ThemeEditorDraft {
    return {
      preset: themePreset.value,
      mode: themeMode.value,
      color: themeColor.value,
      customColor: customThemeColor.value,
      customization: normalizeThemeCustomization(themeCustomization.value),
    }
  }

  function selectMaterial(preset: ThemePresetId) {
    draft.value = { ...draft.value, preset }
  }

  function applyProfile(color: ThemeColorPresetId) {
    if (color === draft.value.color)
      return

    draft.value = {
      ...draft.value,
      color,
      customColor: DEFAULT_CUSTOM_THEME_COLOR,
      // 千行的默认尺寸已由主题编译器提供，不把它们存为用户覆盖。
      customization: color === 'qianxing' ? manual.value : withProfile(color, manual.value),
    }
  }

  function resetPrimaryColor() {
    const color = profileId.value ?? DEFAULT_THEME_COLOR
    const { customization } = draft.value
    // Do not populate missing dimensions in a legacy theme when resetting just the color.
    draft.value = {
      ...draft.value,
      color,
      customColor: DEFAULT_CUSTOM_THEME_COLOR,
      customization: color === 'qianxing' || !customization.profile?.inherited.length ? manual.value : customization,
    }
  }

  function setPrimaryColor(color: string) {
    const normalized = normalizeHexColor(color)
    if (!normalized)
      return
    const { color: current, customization } = draft.value
    // 自定义主色不应改变原有尺寸，尤其是千行隐式提供的尺寸。
    const next = current === 'qianxing'
      ? withProfile(current, manual.value)
      : current !== 'custom' && !customization.profile
        ? { ...customization, profile: { id: current, inherited: [] } }
        : customization
    draft.value = {
      ...draft.value,
      color: 'custom',
      customColor: normalized,
      customization: next,
    }
  }

  function setMode(mode: ThemeMode) {
    draft.value = { ...draft.value, mode }
  }

  function setSeedColor(key: keyof ThemeSeedColors, color: string) {
    const normalized = normalizeHexColor(color)
    if (!normalized)
      return
    if (key !== 'colorBgBase' && normalized === defaultSeed.value[key])
      return resetSeed(key)
    updateSeed({ [key]: normalized })
  }

  function setSeedNumber(key: keyof ThemeSeedDimensions, value: number) {
    if (!Number.isFinite(value))
      return
    if (value === defaultSeed.value[key])
      return resetSeed(key)
    updateSeed({ [key]: value })
  }

  function resetSeed(key: keyof ThemeSeedOverrides) {
    restoreField('seed', key)
  }

  function setComponentNumber(key: ComponentNumberKey, value: number, name: ThemeTokenName) {
    if (!Number.isFinite(value))
      return
    if (value === Number.parseFloat(defaultTokens.value[name]))
      return resetComponentNumber(key)
    updateComponentNumber(key, value)
  }

  function resetComponentNumber(key: ComponentNumberKey) {
    restoreField('component', key)
  }

  function restoreField(group: 'seed' | 'component', key: keyof ThemeSeedOverrides | ComponentNumberKey) {
    const { customization, color } = draft.value
    const defaults = { ...profile.value.seed, ...profile.value.component }
    const value = color === 'qianxing' ? undefined : defaults[key]
    const id = profileId.value
    setCustomization({
      ...customization,
      [group]: { ...customization[group], [key]: value },
      profile: id && value !== undefined
        ? { id, inherited: [...(customization.profile?.inherited ?? []), key] }
        : customization.profile,
    })
  }

  function updateComponentNumber(key: ComponentNumberKey, value: number) {
    setCustomization({
      ...draft.value.customization,
      component: {
        ...(draft.value.customization.component ?? {}),
        [key]: value,
      },
    })
  }

  function setTokenOverride(name: ThemeTokenName, value: string) {
    if (value.trim() === defaultTokens.value[name])
      return resetTokenOverride(name)
    setCustomization({
      ...draft.value.customization,
      tokenOverrides: {
        ...(draft.value.customization.tokenOverrides ?? {}),
        [name]: value,
      },
    })
  }

  function resetTokenOverride(name: ThemeTokenName) {
    const tokenOverrides = {
      ...(draft.value.customization.tokenOverrides ?? {}),
    }
    delete tokenOverrides[name]
    setCustomization({
      ...draft.value.customization,
      tokenOverrides: Object.keys(tokenOverrides).length > 0
        ? tokenOverrides
        : undefined,
    })
  }

  function resetDraft() {
    draft.value = cloneDraft(saved.value)
  }

  function restoreDefaults() {
    draft.value = {
      preset: defaultThemePresetId,
      mode: DEFAULT_THEME_MODE,
      color: DEFAULT_THEME_COLOR,
      customColor: DEFAULT_CUSTOM_THEME_COLOR,
      customization: {},
    }
  }

  function save(event?: MouseEvent) {
    const normalizedDraft = normalizeDraft(draft.value)
    if (!normalizedDraft)
      return false
    const savedSuccessfully = themeStore.setThemeConfiguration(normalizedDraft, event)
    if (!savedSuccessfully)
      return false
    saved.value = cloneDraft(normalizedDraft)
    draft.value = cloneDraft(normalizedDraft)
    return true
  }

  function updateSeed(patch: Partial<ThemeSeedOverrides>) {
    setCustomization({
      ...draft.value.customization,
      seed: {
        ...(draft.value.customization.seed ?? {}),
        ...patch,
      },
    })
  }

  function setCustomization(customization: ThemeCustomization) {
    draft.value = {
      ...draft.value,
      customization: normalizeThemeCustomization(customization),
    }
  }

  return {
    draft,
    scope,
    globalCategory,
    preview,
    previewTheme,
    activeFestival,
    component,
    query,
    resolvedPreview,
    manual,
    defaultSeed,
    defaultTokens,
    previewStyle,
    modificationCount,
    dirty,
    selectMaterial,
    applyProfile,
    resetPrimaryColor,
    setPrimaryColor,
    setMode,
    setSeedColor,
    setSeedNumber,
    resetSeed,
    setComponentNumber,
    resetComponentNumber,
    setTokenOverride,
    resetTokenOverride,
    resetDraft,
    restoreDefaults,
    save,
  }
}

function normalizeDraft(value: ThemeEditorDraft): ThemeEditorDraft | null {
  const customColor = normalizeHexColor(value.customColor)
  if (!isThemePresetId(value.preset) || !isThemeMode(value.mode) || !isThemeColorId(value.color) || !customColor)
    return null
  return {
    preset: value.preset,
    mode: value.mode,
    color: value.color,
    customColor,
    customization: normalizeThemeCustomization(value.customization),
  }
}

function cloneDraft(value: ThemeEditorDraft): ThemeEditorDraft {
  return {
    ...value,
    customization: normalizeThemeCustomization(value.customization),
  }
}

function manualOverrides({ seed, component, tokenOverrides, profile }: ThemeCustomization) {
  const inherited = new Set(profile?.inherited)
  return normalizeThemeCustomization({
    seed: omitBy(seed ?? {}, (_, key) => inherited.has(key)),
    component: omitBy(component ?? {}, (_, key) => inherited.has(key)),
    tokenOverrides,
  })
}

function withProfile(id: ThemeColorPresetId, manual: ThemeCustomization) {
  const { seed, component } = themeProfiles[id].customization
  const overrides = { ...manual.seed, ...manual.component }
  const keys = Object.keys({ ...seed, ...component })
  return normalizeThemeCustomization({
    profile: keys.length ? { id, inherited: keys.filter(key => !Object.hasOwn(overrides, key)) } : undefined,
    seed: { ...seed, ...manual.seed },
    component: { ...component, ...manual.component },
    tokenOverrides: manual.tokenOverrides,
  })
}

function countDraftChanges(saved: ThemeEditorDraft, draft: ThemeEditorDraft) {
  let count = 0
  if (saved.preset !== draft.preset)
    count += 1
  if (saved.mode !== draft.mode)
    count += 1
  if (saved.color !== draft.color || saved.customColor !== draft.customColor
    || (draft.color === 'custom' && saved.customization.profile?.id !== draft.customization.profile?.id)) {
    count += 1
  }

  const savedInherited = new Set(saved.customization.profile?.inherited)
  const draftInherited = new Set(draft.customization.profile?.inherited)
  const sourceChanged = (key: string) => savedInherited.has(key) !== draftInherited.has(key)
  const savedSeed = saved.customization.seed ?? {}
  const draftSeed = draft.customization.seed ?? {}
  for (const key of new Set([
    ...Object.keys(savedSeed),
    ...Object.keys(draftSeed),
  ])) {
    if (sourceChanged(key) || savedSeed[key as keyof ThemeSeedOverrides] !== draftSeed[key as keyof ThemeSeedOverrides])
      count += 1
  }

  const savedTokens = saved.customization.tokenOverrides ?? {}
  const draftTokens = draft.customization.tokenOverrides ?? {}
  for (const key of new Set([
    ...Object.keys(savedTokens),
    ...Object.keys(draftTokens),
  ])) {
    if (savedTokens[key as ThemeTokenName] !== draftTokens[key as ThemeTokenName])
      count += 1
  }

  const savedComponent = saved.customization.component ?? {}
  const draftComponent = draft.customization.component ?? {}
  for (const key of new Set([
    ...Object.keys(savedComponent),
    ...Object.keys(draftComponent),
  ])) {
    if (
      sourceChanged(key)
      || savedComponent[key as keyof ThemeComponentOverrides] !== draftComponent[key as keyof ThemeComponentOverrides]
    ) {
      count += 1
    }
  }
  return count
}
