export type ThemeMode = 'system' | 'light' | 'dark'
export type ThemeName = 'light' | 'dark'
export type ThemeColorPresetId = 'qianxing' | 'relay-blue' | 'deep-teal' | 'signal-violet' | 'graphite'
export type ThemeColorId = ThemeColorPresetId | 'custom'
export type ThemePresetId = 'default' | 'soft'

export interface ThemePreset {
  id: ThemePresetId
  colorId: ThemeColorId
  primaryColor: string
}

export interface ThemeColorPreset {
  id: ThemeColorPresetId
  label: string
  description: string
  seed: string
}

export interface ThemeSeedColors {
  colorSuccess: string
  colorWarning: string
  colorError: string
  colorInfo: string
  colorLink: string
  colorTextBase: string
  colorBgBase: string
}

export interface ThemeSeedDimensions {
  fontSize: number
  sizeUnit: number
  sizeStep: number
  controlHeight: number
  borderRadius: number
  shadowStrength: number
}

export type ThemeSeedOverrides = Partial<ThemeSeedColors & ThemeSeedDimensions>

export interface ThemeComponentOverrides {
  tableRowHeight?: number
  cardBorderRadius?: number
  modalBorderRadius?: number
  notificationBorderRadius?: number
  layoutSiderBorderRadius?: number
}

export interface ThemeCustomization {
  seed?: ThemeSeedOverrides
  component?: ThemeComponentOverrides
  tokenOverrides?: Partial<ThemeTokens>
  /** Only dimensions filled by the editor, never manual values matching a preset. */
  profile?: { id: ThemeColorPresetId, inherited: string[] }
}

export interface ThemeOptions {
  name?: ThemeName
  preset?: ThemePresetId
  colorId?: ThemeColorId
  /** 自定义配色的主色，仅在 colorId 为 custom 时使用 */
  primaryColor?: string
  customization?: ThemeCustomization
}

export interface ResolvedThemeSeedTokens extends ThemeSeedColors, ThemeSeedDimensions {
  colorPrimary: string
}

export interface ResolvedTheme {
  name: ThemeName
  preset: ThemePresetId
  colorId: ThemeColorId
  seed: string
  seedTokens: ResolvedThemeSeedTokens
  tokens: ThemeTokens
}

export interface RgbColor {
  red: number
  green: number
  blue: number
}

export interface ColorToneOptions {
  hueWeight?: number
  saturationScale?: number
  saturationLimit?: number
}

export type ThemePaletteStep = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10
export type ThemePaletteSource = ThemePaletteStep | 'seed'

export interface ThemeColorRoleRecipe {
  color: ThemePaletteSource
  hover: ThemePaletteSource
  active: ThemePaletteSource
  textHover: ThemePaletteSource
  text: ThemePaletteSource
  onContainer?: ThemePaletteSource
  textActive: ThemePaletteSource
  containerMix: number
  containerHoverMix: number
  containerActiveMix: number
  borderMix: number
  borderHoverMix: number
  hoverContrast?: number
  activeContrast?: number
  minimumTextLightness?: number
}

export interface ThemeColorRoleRecipes {
  primary: ThemeColorRoleRecipe
  semantic: ThemeColorRoleRecipe
  preset: ThemePresetColorRoleRecipe
}

export interface ThemePresetColorRoleRecipe {
  solid: ThemePaletteStep
  text: ThemePaletteStep
  onContainer: ThemePaletteStep
  containerMix: number
  containerStrongMix: number
  borderMix: number
  minimumTextLightness?: number
}

export interface ThemePrimaryMap {
  colorPrimaryContainer: string
  colorPrimaryContainerHover: string
  colorPrimaryBorder: string
  colorPrimaryBorderHover: string
  colorPrimaryHover: string
  colorPrimary: string
  colorPrimaryActive: string
  colorPrimaryTextHover: string
  colorPrimaryText: string
  colorPrimaryOnContainer: string
  colorPrimaryTextActive: string
  colorTextLightSolid: string
}

export interface ThemeLinkMap {
  colorLink: string
  colorLinkHover: string
  colorLinkActive: string
}

export interface ThemeSurfaceMap {
  colorBgLayout: string
  colorBgContainer: string
  colorBgElevated: string
  colorBgSpotlight: string
  colorBgMask: string
  colorBgTextHover: string
  colorBgTextActive: string
  colorBgContainerDisabled: string
  colorFillSecondary: string
  colorFillTertiary: string
  colorFillQuaternary: string
  colorBorder: string
  colorBorderSecondary: string
  colorSplit: string
  colorText: string
  colorTextHeading: string
  colorTextSecondary: string
  colorTextTertiary: string
  colorTextQuaternary: string
  colorTextDisabled: string
  colorShadow: string
}

export interface ThemeAliasMap {
  colorFillAlter: string
}

export interface ThemeShadowMap {
  boxShadow: string
  boxShadowSecondary: string
  boxShadowTertiary: string
}

/** 中性填充的派生中间值，不直接暴露为全局 CSS Token。 */
export interface ThemeFillMap {
  controlBg: string
  controlHoverBg: string
  controlActiveBg: string
  contentBg: string
  contentStripeBg: string
  contentHoverBg: string
}

/** 控件及其内部条目的透明填充，在实际宿主上合成后校验文字。 */
export interface ThemeControlFills extends Pick<ThemeFillMap, 'controlBg' | 'controlHoverBg' | 'controlActiveBg'> {
  controlItemBg: string
}

export interface ThemeComponentMap {
  menuItemHoverBg: string
  menuItemSelectedBg: string
  menuItemSelectedBgImage: string
  menuItemSelectedShadow: string
  inputBg: string
  inputEdgeColor: string
  inputTagBg: string
  inputHoverBg: string
  inputActiveBg: string
  inputErrorActiveBg: string
  segmentedTrackBg: string
  segmentedSelectedBg: string
  segmentedSelectedShadow: string
  optionCardBg: string
  optionCardHoverBg: string
  optionCardSelectedBg: string
  buttonShadow: string
  buttonActiveShadow: string
  buttonPrimaryColor: string
  buttonPrimaryBg: string
  buttonPrimaryHoverBg: string
  buttonPrimaryActiveBg: string
  buttonSecondaryBg: string
  buttonSecondaryHoverBg: string
  buttonSecondaryActiveBg: string
  iconButtonSecondaryBg: string
  iconButtonSecondaryHoverBg: string
  iconButtonSecondaryActiveBg: string
  brandMarkBg: string
  brandMarkColor: string
  cardBg: string
  cardBgImage: string
  modalBg: string
  modalMaskFilter: string
  modalShadow: string
  popoverHeaderBg: string
  tableHeaderBg: string
  tableRowBg: string
  tableRowStripeBg: string
  tableRowHoverBg: string
  tableRowSelectedBg: string
  tableRowSelectedHoverBg: string
  progressRemainingColor: string
  paginationActiveBg: string
  paginationActiveColor: string
  layoutSiderBg: string
  layoutSiderMaskBg: string
  layoutSiderMaskFilter: string
  layoutSiderBgImage: string
  cardShadow: string
  popoverShadow: string
  inputShadow: string
  inputHoverShadow: string
  inputActiveShadow: string
  inputErrorActiveShadow: string
  layoutSiderShadow: string
  scrollbarThumbBg: string
  scrollbarThumbHoverBg: string
  switchUncheckedBg: string
  switchUncheckedColor: string
}

export interface FunctionalColorMap {
  color: string
  hover: string
  active: string
  container: string
  containerHover: string
  containerActive: string
  border: string
  borderHover: string
  textHover: string
  /** 语义色在中性表面上的强调文字。 */
  text: string
  /** 语义色容器内文字与图标使用的高对比前景色。 */
  onContainer: string
  textActive: string
}

export interface ThemeSemanticMap {
  info: FunctionalColorMap
  success: FunctionalColorMap
  warning: FunctionalColorMap
  error: FunctionalColorMap
}

export interface PresetColorRoleMap {
  container: string
  containerStrong: string
  border: string
  solid: string
  text: string
  onContainer: string
}

export type ThemePresetColorName
  = 'blue'
    | 'cyan'
    | 'green'
    | 'orange'
    | 'purple'
    | 'red'

export type ThemePresetColorMap = Record<ThemePresetColorName, PresetColorRoleMap>

export interface ThemeDataMap {
  activityLevels: readonly [string, string, string, string, string]
}

export interface ThemeDimensionMap {
  fontSizeXs: string
  fontSizeSm: string
  fontSize: string
  fontSizeLg: string
  fontSizeXl: string
  lineHeightXs: string
  lineHeightSm: string
  lineHeight: string
  lineHeightLg: string
  lineHeightXl: string
  sizeUnit: string
  sizeStep: string
  controlHeightSm: string
  controlHeight: string
  controlHeightLg: string
  tableRowHeightLg: string
  tableRowHeight: string
  tableRowHeightSm: string
  borderRadiusSm: string
  borderRadius: string
  borderRadiusLg: string
  cardBorderRadius: string
  modalBorderRadius: string
  notificationBorderRadius: string
  layoutSiderBorderRadius: string
}

export interface ThemeMap {
  surfaces: ThemeSurfaceMap
  aliases: ThemeAliasMap
  primary: ThemePrimaryMap
  link: ThemeLinkMap
  semantics: ThemeSemanticMap
  presetColors: ThemePresetColorMap
  data: ThemeDataMap
  shadows: ThemeShadowMap
  components: ThemeComponentMap
  dimensions: ThemeDimensionMap
}

export type DirectThemeMapKey = Exclude<
  keyof ThemeMap,
  'semantics' | 'presetColors' | 'data'
>

type CamelToKebab<Value extends string> = Value extends `${infer Head}${infer Tail}`
  ? Tail extends Uncapitalize<Tail>
    ? `${Lowercase<Head>}${CamelToKebab<Tail>}`
    : `${Lowercase<Head>}-${CamelToKebab<Tail>}`
  : Value

export type DirectTokenName = {
  [Group in DirectThemeMapKey]: `--cp-${CamelToKebab<Extract<keyof ThemeMap[Group], string>>}`
}[DirectThemeMapKey]

export type FunctionalTokenSuffix
  = ''
    | '-hover'
    | '-active'
    | '-container'
    | '-container-hover'
    | '-container-active'
    | '-border'
    | '-border-hover'
    | '-text-hover'
    | '-text'
    | '-on-container'
    | '-text-active'

type SemanticColorName = Extract<keyof ThemeSemanticMap, string>
export type SemanticTokenName = `--cp-color-${SemanticColorName}${FunctionalTokenSuffix}`

export type PresetTokenSuffix
  = 'container'
    | 'container-strong'
    | 'border'
    | 'solid'
    | 'text'
    | 'on-container'

type PresetColorName = Extract<keyof ThemePresetColorMap, string>
export type PresetTokenName = `--cp-color-${PresetColorName}-${PresetTokenSuffix}`

export type ActivityLevel = 0 | 1 | 2 | 3 | 4
type ActivityTokenName = `--cp-activity-level-${ActivityLevel}`

export type ControlTokenName
  = '--cp-control-item-bg-active'
    | '--cp-control-item-bg-active-hover'
    | '--cp-control-outline'

export type ThemeTokenName
  = DirectTokenName
    | SemanticTokenName
    | PresetTokenName
    | ActivityTokenName
    | ControlTokenName

export type ThemeTokens = Record<ThemeTokenName, string>
