import type {
  ThemeColorId,
  ThemeComponentOverrides,
  ThemeCustomization,
  ThemeMode,
  ThemePresetId,
  ThemeSeedOverrides,
  ThemeTokenName,
  ThemeTokens,
} from '../types'
import { normalizeHexColor, normalizeRgbaHexColor } from '../../utils/color'
import {
  ALPHA_COLOR_TOKEN_NAMES,
  EDITABLE_COLOR_TOKEN_NAMES,
  EDITABLE_SHADOW_TOKEN_NAMES,
  THEME_COLOR_PRESETS,
  THEME_SEED_COLOR_KEYS,
  themePresets,
  themeProfiles,
} from './constants'

export function supportsThemeTokenAlpha(name: string): boolean {
  return ALPHA_COLOR_TOKEN_NAMES.has(name)
}

export function normalizeThemeCustomization(value: unknown): ThemeCustomization {
  if (!value || typeof value !== 'object')
    return {}

  const source = value as Record<string, unknown>
  const seed = normalizeThemeSeedOverrides(source.seed)
  const component = normalizeThemeComponentOverrides(source.component)
  const tokenOverrides = normalizeThemeTokenOverrides(source.tokenOverrides)
  const profile = normalizeProfile(source.profile, { ...seed, ...component })
  return {
    ...(profile ? { profile } : {}),
    ...(Object.keys(seed).length > 0 ? { seed } : {}),
    ...(Object.keys(component).length > 0 ? { component } : {}),
    ...(Object.keys(tokenOverrides).length > 0 ? { tokenOverrides } : {}),
  }
}

function normalizeProfile(profile: unknown, values: Record<string, unknown>): ThemeCustomization['profile'] {
  if (!profile || typeof profile !== 'object')
    return
  const { id, inherited } = profile as Record<string, unknown>
  if (!isThemeColorId(id) || id === 'custom' || !Array.isArray(inherited))
    return

  // Missing provenance (legacy storage) or a changed value must never erase an edit.
  const { seed, component } = themeProfiles[id].customization
  const keys = Object.entries({ ...seed, ...component })
    .filter(([key, value]) => typeof value === 'number' && values[key] === value && inherited.includes(key))
    .map(([key]) => key)
  return { id, inherited: keys }
}

export function isThemeMode(value: unknown): value is ThemeMode {
  return value === 'system' || value === 'light' || value === 'dark'
}

export function isThemeColorId(value: unknown): value is ThemeColorId {
  return value === 'custom' || THEME_COLOR_PRESETS.some(preset => preset.id === value)
}

export function isThemePresetId(value: unknown): value is ThemePresetId {
  return themePresets.some(preset => preset.id === value)
}

function normalizeThemeSeedOverrides(value: unknown): ThemeSeedOverrides {
  if (!value || typeof value !== 'object')
    return {}

  const source = value as Record<string, unknown>
  const result: ThemeSeedOverrides = {}

  for (const key of THEME_SEED_COLOR_KEYS) {
    const normalized = normalizeHexColor(source[key])
    if (normalized)
      result[key] = normalized
  }

  assignBoundedNumber(result, source, 'fontSize', 11, 17)
  assignBoundedNumber(result, source, 'sizeUnit', 3, 6)
  assignBoundedNumber(result, source, 'sizeStep', 2, 8)
  assignBoundedNumber(result, source, 'controlHeight', 28, 52)
  assignBoundedNumber(result, source, 'borderRadius', 0, 20)
  assignBoundedNumber(result, source, 'shadowStrength', 0, 140)
  return result
}

function normalizeThemeComponentOverrides(value: unknown): ThemeComponentOverrides {
  if (!value || typeof value !== 'object')
    return {}

  const source = value as Record<string, unknown>
  const result: ThemeComponentOverrides = {}
  assignBoundedNumber(result, source, 'tableRowHeight', 44, 84)
  assignBoundedNumber(result, source, 'cardBorderRadius', 0, 32)
  assignBoundedNumber(result, source, 'modalBorderRadius', 0, 32)
  assignBoundedNumber(result, source, 'notificationBorderRadius', 0, 32)
  assignBoundedNumber(result, source, 'layoutSiderBorderRadius', 0, 32)
  return result
}

function assignBoundedNumber<Target extends object, Key extends keyof Target>(
  target: Target,
  source: Record<string, unknown>,
  key: Key,
  min: number,
  max: number,
): void {
  const value = source[key as string]
  if (typeof value === 'number' && Number.isFinite(value))
    target[key] = Math.round(Math.min(max, Math.max(min, value))) as Target[Key]
}

function normalizeThemeTokenOverrides(value: unknown): Partial<ThemeTokens> {
  if (!value || typeof value !== 'object')
    return {}

  const result: Partial<ThemeTokens> = {}
  for (const [rawName, rawValue] of Object.entries(value)) {
    const name = rawName as ThemeTokenName
    if (typeof rawValue !== 'string')
      continue

    if (EDITABLE_COLOR_TOKEN_NAMES.has(name)) {
      const normalized = normalizeHexColor(rawValue)
        ?? (supportsThemeTokenAlpha(name) ? normalizeRgbaHexColor(rawValue) : null)
      if (normalized)
        result[name] = normalized
      continue
    }

    if (EDITABLE_SHADOW_TOKEN_NAMES.has(name) && isSafeShadowValue(rawValue))
      result[name] = rawValue.trim()
  }
  return result
}

function isSafeShadowValue(value: string): boolean {
  const normalized = value.trim()
  return normalized.length > 0
    && normalized.length <= 240
    && !/[;{}]/.test(normalized)
    && !/url\s*\(/i.test(normalized)
}
