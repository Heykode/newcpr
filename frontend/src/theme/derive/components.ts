import type {
  FunctionalColorMap,
  ResolvedThemeSeedTokens,
  ThemeComponentMap,
  ThemeComponentOverrides,
  ThemeControlFills,
  ThemeCustomization,
  ThemeDimensionMap,
  ThemeFillMap,
  ThemeName,
  ThemePresetId,
  ThemePrimaryMap,
  ThemeShadowMap,
  ThemeSurfaceMap,
} from '../types'
import {
  compositeOnBackground,
  ensureContrast,
  mix,
  mixColorTone,
  relativeColorDistance,
  scaleShadowAlpha,
  withAlpha,
} from '../core/color'
import {
  BLACK,
  DARK_CONTAINER_BASE,
  DEFAULT_COMPONENT_DIMENSIONS,
  LIGHT_CONTAINER_BASE,
  LIGHT_SHADOW_BASE,
  WHITE,
} from '../core/constants'

const SHADOW_MAP_DERIVERS = {
  light: deriveLightShadowMap,
  dark: deriveDarkShadowMap,
} satisfies Record<ThemeName, (shadowStrength: number) => ThemeShadowMap>

export function deriveThemeDimensionMap(
  seedTokens: ResolvedThemeSeedTokens,
  componentOverrides: ThemeComponentOverrides | undefined,
  preset: ThemePresetId,
): ThemeDimensionMap {
  const fontSize = seedTokens.fontSize
  const fontSizeXs = Math.max(9, fontSize - 2)
  const fontSizeSm = Math.max(10, fontSize - 1)
  const fontSizeLg = fontSize + 1
  const fontSizeXl = fontSize + 2
  const controlHeight = seedTokens.controlHeight
  const controlHeightStep = Math.max(2, Math.round(seedTokens.sizeStep * 1.5))
  const dimensions = {
    ...DEFAULT_COMPONENT_DIMENSIONS,
    layoutSiderBorderRadius: preset === 'soft' ? DEFAULT_COMPONENT_DIMENSIONS.layoutSiderBorderRadius : 0,
    ...componentOverrides,
  }
  const { tableRowHeight } = dimensions
  const borderRadius = seedTokens.borderRadius
  const radiusStep = Math.max(1, Math.round(seedTokens.sizeStep / 2))

  return {
    fontSizeXs: `${fontSizeXs}px`,
    fontSizeSm: `${fontSizeSm}px`,
    fontSize: `${fontSize}px`,
    fontSizeLg: `${fontSizeLg}px`,
    fontSizeXl: `${fontSizeXl}px`,
    lineHeightXs: `${fontSizeXs + 5}px`,
    lineHeightSm: `${fontSizeSm + 6}px`,
    lineHeight: `${fontSize + 7}px`,
    lineHeightLg: `${fontSizeLg + 8}px`,
    lineHeightXl: `${fontSizeXl + 9}px`,
    sizeUnit: `${seedTokens.sizeUnit}px`,
    sizeStep: `${seedTokens.sizeStep}px`,
    controlHeightSm: `${Math.max(24, controlHeight - controlHeightStep)}px`,
    controlHeight: `${controlHeight}px`,
    controlHeightLg: `${controlHeight + controlHeightStep}px`,
    tableRowHeight: `${tableRowHeight}px`,
    tableRowHeightLg: `${tableRowHeight + seedTokens.sizeStep * 2}px`,
    tableRowHeightSm: `${Math.max(40, tableRowHeight - 20)}px`,
    borderRadiusSm: `${Math.max(0, borderRadius - radiusStep)}px`,
    borderRadius: `${borderRadius}px`,
    borderRadiusLg: `${borderRadius + seedTokens.sizeStep}px`,
    cardBorderRadius: `${dimensions.cardBorderRadius}px`,
    modalBorderRadius: `${dimensions.modalBorderRadius}px`,
    notificationBorderRadius: `${dimensions.notificationBorderRadius}px`,
    layoutSiderBorderRadius: `${dimensions.layoutSiderBorderRadius}px`,
  }
}

function softShadowInk(background: string, dark: boolean) {
  // 阴影从环境底色取少量色温，组件单独改色时不改变周围光照。
  const distance = relativeColorDistance(background, dark ? DARK_CONTAINER_BASE : LIGHT_CONTAINER_BASE)
  const tint = mixColorTone(BLACK, background, dark ? 0.16 : 0.11, { saturationLimit: 0.42 })
  return mix(dark ? BLACK : LIGHT_SHADOW_BASE, tint, Math.min(0.65, distance * 40))
}

export function deriveThemeShadowMap(
  theme: ThemeName,
  shadowStrength: number,
  preset: ThemePresetId,
  background: string,
): ThemeShadowMap {
  if (preset !== 'soft')
    return SHADOW_MAP_DERIVERS[theme](shadowStrength)

  // 控件沿用卡片的下沿和接触影，缩小扩散范围，避免相邻控件的投影连成一片。
  const dark = theme === 'dark'
  const ink = softShadowInk(background, dark)
  const edge = withAlpha(ink, dark ? 0.15 : 0.06)
  const contact = withAlpha(ink, dark ? 0.38 : 0.18)
  const diffuse = withAlpha(ink, dark ? 0.44 : 0.22)
  return {
    boxShadow: scaleShadowAlpha(`inset 0 -2px 4px ${edge}, 0 4px 8px -5px ${contact}, 0 20px 40px -16px ${diffuse}`, shadowStrength),
    boxShadowSecondary: scaleShadowAlpha(`inset 0 -1px 3px ${edge}, 0 3px 6px -4px ${contact}, 0 12px 24px -12px ${diffuse}`, shadowStrength),
    boxShadowTertiary: scaleShadowAlpha(`inset 0 -1px 2px ${edge}, 0 2px 4px -2px ${contact}, 0 6px 10px -7px ${diffuse}`, shadowStrength),
  }
}

function deriveDarkShadowMap(shadowStrength: number): ThemeShadowMap {
  return {
    boxShadow: scaleShadowAlpha(`0 24px 52px -26px ${withAlpha(BLACK, 0.82)}`, shadowStrength),
    boxShadowSecondary: scaleShadowAlpha(`0 18px 34px -26px ${withAlpha(BLACK, 0.64)}`, shadowStrength),
    boxShadowTertiary: scaleShadowAlpha(`0 12px 24px -20px ${withAlpha(BLACK, 0.66)}`, shadowStrength),
  }
}

function deriveLightShadowMap(shadowStrength: number): ThemeShadowMap {
  return {
    boxShadow: scaleShadowAlpha(`0 18px 38px -18px ${withAlpha(LIGHT_SHADOW_BASE, 0.17)}`, shadowStrength),
    boxShadowSecondary: scaleShadowAlpha(`0 10px 22px -18px ${withAlpha(LIGHT_SHADOW_BASE, 0.08)}`, shadowStrength),
    boxShadowTertiary: scaleShadowAlpha(`0 9px 18px -14px ${withAlpha(LIGHT_SHADOW_BASE, 0.086)}`, shadowStrength),
  }
}

export function deriveThemeComponentMap(
  surfaces: ThemeSurfaceMap,
  fills: ThemeFillMap | null,
  primary: ThemePrimaryMap,
  error: FunctionalColorMap,
  shadowStrength: number,
  preset: ThemePresetId,
  controlFills: ThemeControlFills,
  shadows: ThemeShadowMap,
  overrides: ThemeCustomization['tokenOverrides'],
): ThemeComponentMap {
  // 明暗模式共用组件合同，各自保留适合宿主表面的填充配方。
  const components = fills
    ? deriveLightComponentMap(surfaces, fills, primary, error, shadowStrength)
    : deriveDarkComponentMap(surfaces, primary, error, shadowStrength)
  // 覆盖值只参与本组件的二次派生，避免一个组件的修改沿共用填充扩散。
  const inputBg = overrides?.['--cp-input-bg'] ?? controlFills.controlBg
  const cardBg = overrides?.['--cp-card-bg'] ?? surfaces.colorBgContainer
  const solidPrimary = ensureContrast(primary.colorPrimary, primary.colorTextLightSolid, 4.5)
  const inputInteractionBg = fills ? surfaces.colorBgContainer : controlFills.controlHoverBg
  // 关闭态复用主题的中性轮廓色，与卡片区分但不额外加深。
  const switchUncheckedBg = overrides?.['--cp-switch-unchecked-bg'] ?? surfaces.colorBorder
  return {
    ...components,
    brandMarkColor: ensureContrast(primary.colorTextLightSolid, overrides?.['--cp-brand-mark-bg'] ?? components.brandMarkBg, 4.5),
    cardBg,
    modalShadow: shadows.boxShadow,
    modalMaskFilter: 'none',
    layoutSiderMaskBg: withAlpha(BLACK, 0.32),
    layoutSiderMaskFilter: 'blur(1px)',
    menuItemHoverBg: fills && preset === 'default'
      ? surfaces.colorFillQuaternary
      : withAlpha(surfaces.colorFillQuaternary, 0.3),
    optionCardBg: surfaces.colorFillQuaternary,
    optionCardHoverBg: mix(surfaces.colorBgContainer, primary.colorPrimaryContainer, 0.8),
    optionCardSelectedBg: primary.colorPrimaryContainer,
    buttonSecondaryBg: controlFills.controlBg,
    buttonSecondaryHoverBg: controlFills.controlHoverBg,
    buttonSecondaryActiveBg: controlFills.controlActiveBg,
    iconButtonSecondaryBg: controlFills.controlBg,
    iconButtonSecondaryHoverBg: controlFills.controlHoverBg,
    iconButtonSecondaryActiveBg: controlFills.controlActiveBg,
    inputBg,
    // 暗色控件在卡片上边缘与填充同色，放在相同色阶的嵌套面板上仍有轮廓。
    inputEdgeColor: fills ? 'transparent' : compositeOnBackground(inputBg, surfaces.colorBgContainer),
    inputHoverBg: inputInteractionBg,
    inputActiveBg: inputInteractionBg,
    inputTagBg: controlFills.controlItemBg,
    // 深色轨道与选中块以同一容器色为基底，放在页面上也能区分
    segmentedTrackBg: fills?.controlBg ?? compositeOnBackground(controlFills.controlBg, surfaces.colorBgContainer),
    segmentedSelectedBg: surfaces.colorBgContainer,
    segmentedSelectedShadow: shadows.boxShadowTertiary,
    switchUncheckedBg,
    switchUncheckedColor: ensureContrast(surfaces.colorTextSecondary, switchUncheckedBg, 4.5),
    // 暗色选中行只轻微提亮，保留原有蓝灰色温和选中语义。
    tableRowSelectedHoverBg: fills
      ? primary.colorPrimaryContainerHover
      : mix(primary.colorPrimaryContainer, surfaces.colorText, 0.04),
    paginationActiveBg: solidPrimary,
    paginationActiveColor: primary.colorTextLightSolid,
    buttonPrimaryColor: primary.colorTextLightSolid,
    buttonPrimaryBg: solidPrimary,
    buttonPrimaryHoverBg: mix(solidPrimary, BLACK, 0.08),
    buttonPrimaryActiveBg: mix(solidPrimary, BLACK, 0.16),
    buttonShadow: shadows.boxShadowTertiary,
    buttonActiveShadow: shadows.boxShadowTertiary,
    ...(preset === 'soft' ? deriveSoftSurfaceMap(surfaces, primary, shadows, shadowStrength, fills === null, cardBg) : {}),
  }
}

function deriveDarkComponentMap(
  surfaces: ThemeSurfaceMap,
  primary: ThemePrimaryMap,
  error: FunctionalColorMap,
  shadowStrength: number,
) {
  // 悬停与聚焦共用反馈；装饰阴影关闭时仍保留可见外圈。
  const inputInteractionShadow = [
    `0 0 0 3px ${primary.colorPrimaryContainerHover}`,
    shadowStrength > 0
      ? scaleShadowAlpha(`0 14px 28px -22px ${withAlpha(BLACK, 0.72)}`, shadowStrength)
      : null,
  ].filter(Boolean).join(', ')

  return {
    menuItemSelectedBg: surfaces.colorBgTextHover,
    menuItemSelectedBgImage: 'none',
    menuItemSelectedShadow: 'none',
    inputErrorActiveBg: error.container,
    brandMarkBg: surfaces.colorBgElevated,
    cardBgImage: 'none',
    modalBg: surfaces.colorBgContainer,
    popoverHeaderBg: surfaces.colorFillTertiary,
    tableHeaderBg: surfaces.colorFillTertiary,
    tableRowBg: surfaces.colorBgContainer,
    tableRowStripeBg: surfaces.colorFillQuaternary,
    tableRowHoverBg: surfaces.colorBgTextHover,
    tableRowSelectedBg: primary.colorPrimaryContainer,
    progressRemainingColor: mix(surfaces.colorBgContainer, surfaces.colorBorderSecondary, 0.92),
    layoutSiderBg: surfaces.colorBgContainer,
    layoutSiderBgImage: 'none',
    cardShadow: scaleShadowAlpha(`0 18px 34px -26px ${withAlpha(BLACK, 0.64)}`, shadowStrength),
    popoverShadow: scaleShadowAlpha(`0 1px 6px -1px ${withAlpha(BLACK, 0.30)}, 0 10px 22px -11px ${withAlpha(BLACK, 0.52)}`, shadowStrength),
    inputShadow: scaleShadowAlpha(`0 12px 24px -20px ${withAlpha(BLACK, 0.66)}`, shadowStrength),
    inputHoverShadow: inputInteractionShadow,
    inputActiveShadow: inputInteractionShadow,
    inputErrorActiveShadow: `0 0 0 3px ${withAlpha(error.color, 0.28)}`,
    layoutSiderShadow: scaleShadowAlpha(`2px 0 18px -14px ${withAlpha(BLACK, 0.72)}`, shadowStrength),
    scrollbarThumbBg: mix(surfaces.colorBorderSecondary, surfaces.colorTextSecondary, 0.16),
    scrollbarThumbHoverBg: mix(surfaces.colorBorderSecondary, surfaces.colorTextSecondary, 0.3),
  } satisfies Partial<ThemeComponentMap>
}

function deriveLightComponentMap(
  surfaces: ThemeSurfaceMap,
  fills: ThemeFillMap,
  primary: ThemePrimaryMap,
  error: FunctionalColorMap,
  shadowStrength: number,
) {
  const inputInteractionShadow = `0 0 0 3px ${withAlpha(primary.colorPrimary, 0.16)}`
  return {
    inputErrorActiveBg: error.container,
    inputShadow: 'none',
    inputHoverShadow: inputInteractionShadow,
    inputActiveShadow: inputInteractionShadow,
    inputErrorActiveShadow: `0 0 0 3px ${withAlpha(error.color, 0.18)}`,
    // 先合成实色，固定列滚动时不会透出下层内容。
    tableHeaderBg: compositeOnBackground(fills.contentBg, surfaces.colorBgContainer),
    tableRowBg: surfaces.colorBgContainer,
    tableRowStripeBg: compositeOnBackground(fills.contentStripeBg, surfaces.colorBgContainer),
    tableRowHoverBg: compositeOnBackground(fills.contentHoverBg, surfaces.colorBgContainer),
    tableRowSelectedBg: primary.colorPrimaryContainer,
    menuItemSelectedBg: surfaces.colorBgTextHover,
    menuItemSelectedBgImage: 'none',
    menuItemSelectedShadow: 'none',
    brandMarkBg: surfaces.colorBgSpotlight,
    cardBgImage: 'none',
    modalBg: surfaces.colorBgContainer,
    popoverHeaderBg: surfaces.colorFillSecondary,
    progressRemainingColor: surfaces.colorBorderSecondary,
    layoutSiderBg: surfaces.colorBgContainer,
    layoutSiderBgImage: 'none',
    cardShadow: scaleShadowAlpha(`0 10px 22px -18px ${withAlpha(LIGHT_SHADOW_BASE, 0.08)}`, shadowStrength),
    // 面板与容器同色时，短阴影也能分开上沿和两侧。
    popoverShadow: scaleShadowAlpha(`0 1px 6px -1px ${withAlpha(LIGHT_SHADOW_BASE, 0.07)}, 0 6px 16px -9px ${withAlpha(LIGHT_SHADOW_BASE, 0.05)}`, shadowStrength),
    layoutSiderShadow: scaleShadowAlpha(`2px 0 12px -12px ${withAlpha(LIGHT_SHADOW_BASE, 0.027)}`, shadowStrength),
    scrollbarThumbBg: mix(surfaces.colorBgLayout, surfaces.colorTextSecondary, 0.2),
    scrollbarThumbHoverBg: mix(surfaces.colorBgLayout, surfaces.colorTextSecondary, 0.34),
  } satisfies Partial<ThemeComponentMap>
}

function deriveSoftSurfaceMap(
  surfaces: ThemeSurfaceMap,
  primary: ThemePrimaryMap,
  shadows: ThemeShadowMap,
  shadowStrength: number,
  dark: boolean,
  cardBg: string,
): Partial<ThemeComponentMap> {
  const highlight = dark
    ? mix(cardBg, surfaces.colorBgElevated, 0.4)
    : mix(cardBg, WHITE, 0.12)
  const surfaceBgImage = dark
    ? `linear-gradient(145deg, ${highlight}, transparent 75%)`
    : `linear-gradient(145deg, ${highlight}, transparent)`
  const ink = softShadowInk(surfaces.colorBgContainer, dark)
  const shortShadow = scaleShadowAlpha(`0 2px 4px -3px ${withAlpha(ink, dark ? 0.32 : 0.18)}`, shadowStrength)
  const maskFilter = 'blur(1.5px)'
  return {
    cardBgImage: surfaceBgImage,
    // 暗色通过大范围低对比的明暗过渡表现体积，避免亮边形成金属倒角
    cardShadow: scaleShadowAlpha(dark
      ? `inset 0 3px 10px ${withAlpha(WHITE, 0.035)}, inset 0 -2px 8px ${withAlpha(ink, 0.14)}, 0 -3px 12px -4px ${withAlpha(WHITE, 0.018)}, 0 8px 18px -12px ${withAlpha(ink, 0.42)}`
      : `inset 0 2px 1px ${withAlpha(highlight, 0.92)}, inset 0 -2px 3px ${withAlpha(ink, 0.055)}, 0 3px 5px -3px ${withAlpha(ink, 0.16)}, 0 10px 20px -14px ${withAlpha(ink, 0.28)}`, shadowStrength),
    // 侧栏沿用容器底色，宽投影过渡到页面，避免贴边的深色竖线。
    layoutSiderShadow: scaleShadowAlpha(`0 4px 20px -8px ${withAlpha(ink, dark ? 0.42 : 0.135)}`, shadowStrength),
    layoutSiderMaskBg: surfaces.colorBgMask,
    layoutSiderMaskFilter: maskFilter,
    modalMaskFilter: maskFilter,
    // 深色的浮层底色可能与分组填充同色，弹窗只向它提亮一小步。
    modalBg: mix(surfaces.colorBgContainer, surfaces.colorBgElevated, 0.3),
    menuItemSelectedBg: dark
      ? primary.colorPrimaryContainer
      : mix(surfaces.colorBgContainer, surfaces.colorFillQuaternary, 0.7),
    menuItemSelectedShadow: shadows.boxShadowTertiary,
    popoverShadow: shadows.boxShadowSecondary,
    inputEdgeColor: 'transparent',
    inputShadow: shortShadow,
    buttonActiveShadow: shortShadow,
  }
}
