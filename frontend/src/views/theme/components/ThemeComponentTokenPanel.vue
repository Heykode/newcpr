<script setup lang="ts">
import type { Component } from 'vue'
import type { ThemeEditorComponent } from '../composables/useThemeEditor'
import type { ResolvedTheme, ThemeComponentOverrides, ThemeCustomization, ThemeTokenName } from '@/theme'
import {
  AppWindow,
  Compass,
  CreditCard,
  FormInput,
  LayoutPanelLeft,
  MousePointerClick,
  TableProperties,
} from '@lucide/vue'

import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { supportsThemeTokenAlpha } from '@/theme'

import ThemeColorTokenField from './ThemeColorTokenField.vue'
import ThemeNumberTokenField from './ThemeNumberTokenField.vue'
import ThemeTextTokenField from './ThemeTextTokenField.vue'

const props = defineProps<{
  manual: ThemeCustomization
  defaults: ResolvedTheme['tokens']
  resolved: ResolvedTheme
  query: string
}>()

const emit = defineEmits<{
  change: [name: ThemeTokenName, value: string]
  reset: [name: ThemeTokenName]
  componentNumber: [key: keyof ThemeComponentOverrides, value: number, name: ThemeTokenName]
  resetComponentNumber: [key: keyof ThemeComponentOverrides]
}>()

const { t } = useI18n({ useScope: 'global' })

interface ComponentOption {
  id: ThemeEditorComponent
  label: string
  description: string
  icon: Component
}

interface TokenField {
  name: ThemeTokenName
  label: string
  description: string
}

type EditableToken = TokenField & (
  | { kind: 'color' }
  | { kind: 'shadow' }
  | { kind: 'number', componentKey: keyof ThemeComponentOverrides, min: number, max: number }
)

const component = defineModel<ThemeEditorComponent>({ required: true })

const components = computed<readonly ComponentOption[]>(() => ([
  {
    id: 'action',
    label: 'Action',
    description: t('appearance.preview.components.buttonsAndActions'),
    icon: MousePointerClick,
  },
  {
    id: 'form',
    label: 'Form',
    description: t('appearance.preview.components.formsAndInput'),
    icon: FormInput,
  },
  {
    id: 'surface',
    label: 'Surface',
    description: t('appearance.componentTokens.cardsAndContainers'),
    icon: CreditCard,
  },
  {
    id: 'data',
    label: 'Data Display',
    description: t('appearance.componentTokens.dataDisplay'),
    icon: TableProperties,
  },
  {
    id: 'navigation',
    label: 'Navigation',
    description: t('appearance.componentTokens.navigation'),
    icon: Compass,
  },
  {
    id: 'layout',
    label: 'Layout',
    description: t('appearance.componentTokens.layoutAndScrolling'),
    icon: LayoutPanelLeft,
  },
]))

function color(name: ThemeTokenName, label: string, description: string): EditableToken {
  return {
    name,
    label,
    description,
    kind: 'color',
  }
}

function shadow(name: ThemeTokenName, label: string, description: string): EditableToken {
  return {
    name,
    label,
    description,
    kind: 'shadow',
  }
}

function radius(name: ThemeTokenName, label: string, componentKey: keyof ThemeComponentOverrides, description: string = componentKey): EditableToken {
  return {
    name,
    label,
    description,
    kind: 'number',
    componentKey,
    min: 0,
    max: 32,
  }
}

const tokenCatalog = computed<Record<ThemeEditorComponent, readonly EditableToken[]>>(() => ({
  action: [
    color('--cp-button-primary-color', t('appearance.componentTokens.mainButtonText'), 'primaryColor'),
    color('--cp-button-primary-bg', t('appearance.componentTokens.mainButtonBackground'), 'primaryBg'),
    color('--cp-button-primary-hover-bg', t('appearance.componentTokens.mainButtonHover'), 'primaryHoverBg'),
    color('--cp-button-primary-active-bg', t('appearance.componentTokens.mainButtonActive'), 'primaryActiveBg'),
    color('--cp-button-secondary-bg', t('appearance.componentTokens.secondaryButtonBackground'), 'secondaryBg'),
    color('--cp-button-secondary-hover-bg', t('appearance.componentTokens.secondaryButtonHover'), 'secondaryHoverBg'),
    color('--cp-button-secondary-active-bg', t('appearance.componentTokens.secondaryButtonActive'), 'secondaryActiveBg'),
    color('--cp-icon-button-secondary-bg', t('appearance.componentTokens.secondaryIconButtonBackground'), 'secondaryBg'),
    color('--cp-icon-button-secondary-hover-bg', t('appearance.componentTokens.secondaryIconButtonHover'), 'secondaryHoverBg'),
    color('--cp-icon-button-secondary-active-bg', t('appearance.componentTokens.secondaryIconButtonActive'), 'secondaryActiveBg'),
    shadow('--cp-button-shadow', t('appearance.componentTokens.solidButtonShadow'), 'solidButtonShadow'),
    shadow('--cp-button-active-shadow', t('appearance.componentTokens.solidButtonActiveShadow'), 'solidButtonActiveShadow'),
  ],
  form: [
    color('--cp-switch-unchecked-bg', t('appearance.componentTokens.switchUncheckedBg'), 'switchUncheckedBg'),
    color('--cp-input-tag-bg', t('appearance.componentTokens.inputTagBg'), 'inputTagBg'),
    color('--cp-input-bg', t('appearance.componentTokens.inputBoxBackground'), 'controlBg'),
    color('--cp-input-hover-bg', t('appearance.componentTokens.inputBoxHover'), 'hoverBg'),
    color('--cp-input-active-bg', t('appearance.componentTokens.inputBoxActive'), 'activeBg'),
    shadow('--cp-input-shadow', t('appearance.componentTokens.inputBoxShadow'), 'shadow'),
    shadow('--cp-input-hover-shadow', t('appearance.componentTokens.inputBoxHoverShadow'), 'hoverShadow'),
    shadow('--cp-input-active-shadow', t('appearance.componentTokens.inputBoxFocusOuterCircle'), 'activeShadow'),
    color('--cp-input-error-active-bg', t('appearance.componentTokens.inputErrorActiveBg'), 'inputErrorActiveBg'),
    shadow('--cp-input-error-active-shadow', t('appearance.componentTokens.inputErrorActiveShadow'), 'inputErrorActiveShadow'),
    color('--cp-segmented-track-bg', t('appearance.componentTokens.segmentedTrackBg'), 'segmentedTrackBg'),
    color('--cp-segmented-selected-bg', t('appearance.componentTokens.segmentedSelectedBg'), 'segmentedSelectedBg'),
    shadow('--cp-segmented-selected-shadow', t('appearance.componentTokens.segmentedSelectedShadow'), 'segmentedSelectedShadow'),
    color('--cp-option-card-bg', t('appearance.componentTokens.optionCardBg'), 'optionCardBg'),
    color('--cp-option-card-hover-bg', t('appearance.componentTokens.optionCardHoverBg'), 'optionCardHoverBg'),
    color('--cp-option-card-selected-bg', t('appearance.componentTokens.optionCardSelectedBg'), 'optionCardSelectedBg'),
  ],
  surface: [
    color('--cp-card-bg', t('appearance.componentTokens.cardBackground'), 'colorBgContainer'),
    radius('--cp-card-border-radius', t('appearance.componentTokens.cardRoundedCorners'), 'cardBorderRadius', 'borderRadius'),
    shadow('--cp-card-shadow', t('appearance.componentTokens.cardShadow'), 'cardShadow'),
    color('--cp-modal-bg', t('appearance.componentTokens.popUpBackground'), 'contentBg'),
    radius('--cp-modal-border-radius', t('appearance.componentTokens.modalBorderRadius'), 'modalBorderRadius'),
    shadow('--cp-modal-shadow', t('appearance.componentTokens.modalShadow'), 'modalShadow'),
    color('--cp-popover-header-bg', t('appearance.componentTokens.floatingTitleBackground'), 'headerBg'),
    shadow('--cp-popover-shadow', t('appearance.componentTokens.popoverShadow'), 'popoverShadow'),
    radius('--cp-notification-border-radius', t('appearance.componentTokens.notificationBorderRadius'), 'notificationBorderRadius'),
  ],
  data: [
    {
      name: '--cp-table-row-height',
      label: t('appearance.componentTokens.tableRowHeight'),
      kind: 'number',
      description: 'rowHeight',
      componentKey: 'tableRowHeight',
      min: 44,
      max: 84,
    },
    color('--cp-table-header-bg', t('appearance.componentTokens.headerBackground'), 'headerBg'),
    color('--cp-table-row-bg', t('appearance.componentTokens.lineBackground'), 'rowBg'),
    color('--cp-table-row-stripe-bg', t('appearance.componentTokens.zebraPatternBackground'), 'rowStripeBg'),
    color('--cp-table-row-hover-bg', t('appearance.componentTokens.rowHover'), 'rowHoverBg'),
    color('--cp-table-row-selected-bg', t('appearance.componentTokens.selectedRowBackground'), 'rowSelectedBg'),
    color('--cp-table-row-selected-hover-bg', t('appearance.componentTokens.selectRowHover'), 'rowSelectedHoverBg'),
    color('--cp-progress-remaining-color', t('appearance.componentTokens.progressTrack'), 'progressRemainingColor'),
    color('--cp-pagination-active-bg', t('appearance.componentTokens.paginationActiveBg'), 'paginationActiveBg'),
    color('--cp-pagination-active-color', t('appearance.componentTokens.paginationActiveColor'), 'paginationActiveColor'),
  ],
  navigation: [
    color('--cp-menu-item-hover-bg', t('appearance.componentTokens.menuItemHoverBg'), 'menuItemHoverBg'),
    color('--cp-menu-item-selected-bg', t('appearance.componentTokens.menuSelectionBackground'), 'itemSelectedBg'),
    shadow('--cp-menu-item-selected-shadow', t('appearance.componentTokens.menuItemSelectedShadow'), 'menuItemSelectedShadow'),
  ],
  layout: [
    color('--cp-brand-mark-bg', t('appearance.componentTokens.brandMarkBg'), 'brandMarkBg'),
    color('--cp-layout-sider-bg', t('appearance.componentTokens.sidebarBackground'), 'siderBg'),
    radius('--cp-layout-sider-border-radius', t('appearance.componentTokens.layoutSiderBorderRadius'), 'layoutSiderBorderRadius'),
    shadow('--cp-layout-sider-shadow', t('appearance.componentTokens.sidebarShadow'), 'siderShadow'),
    color('--cp-scrollbar-thumb-bg', t('appearance.componentTokens.scrollBarSlider'), 'scrollbarThumbBg'),
    color('--cp-scrollbar-thumb-hover-bg', t('appearance.componentTokens.scrollBarHover'), 'scrollbarThumbHoverBg'),
  ],
}))

const activeComponent = computed(() =>
  components.value.find(option => option.id === component.value) ?? components.value[0]!,
)
const visibleTokens = computed(() => tokenCatalog.value[component.value].filter((token) => {
  const query = props.query.trim().toLocaleLowerCase()
  return !query || `${token.label} ${token.name} ${token.description}`.toLocaleLowerCase().includes(query)
}))

function overridden(name: ThemeTokenName) {
  return props.manual.tokenOverrides?.[name] !== undefined || props.resolved.tokens[name] !== props.defaults[name]
}

function numericTokenValue(name: ThemeTokenName) {
  return Number.parseFloat(props.resolved.tokens[name])
}
</script>

<template>
  <div class="grid gap-4">
    <section aria-labelledby="component-catalog-title">
      <div class="mb-2 flex items-center gap-2 px-1">
        <AppWindow class="size-3.5 text-cp-primary-text" />
        <h3 id="component-catalog-title" class="m-0 text-cp font-heavy text-cp-text">
          {{ t('appearance.componentTokens.kindLabel') }}
        </h3>
      </div>
      <div class="grid grid-cols-2 gap-2" role="listbox" :aria-label="t('appearance.componentTokens.componentTokenComponentFamily')">
        <button
          v-for="option in components"
          :key="option.id"
          type="button"
          role="option"
          class="flex min-h-14 items-center gap-2.5 rounded-cp-lg px-3 text-left outline-none transition-[background-color,box-shadow] duration-150 motion-reduce:transition-none focus-visible:ring-2 focus-visible:ring-cp-control-outline"
          :class="component === option.id ? 'bg-cp-option-card-selected shadow-cp-tertiary' : 'bg-cp-option-card hover:bg-cp-option-card-hover'"
          :aria-selected="component === option.id"
          @click="component = option.id"
        >
          <component :is="option.icon" class="size-4 shrink-0" :class="component === option.id ? 'text-cp-primary-on-container' : 'text-cp-text-tertiary'" />
          <span class="min-w-0">
            <strong class="block truncate text-cp-xs font-bold text-cp-text">{{ option.label }}</strong>
            <span class="mt-0.5 block text-[9px] font-emphasis text-cp-text-quaternary">{{ option.description }}</span>
          </span>
        </button>
      </div>
    </section>

    <section class="grid gap-2" :aria-label="`${activeComponent.label} Component Token`">
      <template v-for="token in visibleTokens" :key="token.name">
        <ThemeColorTokenField
          v-if="token.kind === 'color'"
          :allow-alpha="supportsThemeTokenAlpha(token.name)"
          :label="token.label"
          :token="token.description"
          :value="resolved.tokens[token.name]"
          :overridden="overridden(token.name)"
          @change="emit('change', token.name, $event)"
          @reset="emit('reset', token.name)"
        />
        <ThemeTextTokenField
          v-else-if="token.kind === 'shadow'"
          :label="token.label"
          :token="token.description"
          :value="resolved.tokens[token.name]"
          :overridden="overridden(token.name)"
          @change="emit('change', token.name, $event)"
          @reset="emit('reset', token.name)"
        />
        <ThemeNumberTokenField
          v-else
          :label="token.label"
          :token="token.description"
          :value="numericTokenValue(token.name)"
          :min="token.min"
          :max="token.max"
          :overridden="manual.component?.[token.componentKey] !== undefined || overridden(token.name)"
          @change="emit('componentNumber', token.componentKey, $event, token.name)"
          @reset="emit('resetComponentNumber', token.componentKey)"
        />
      </template>

      <div v-if="visibleTokens.length === 0" class="rounded-cp-lg bg-cp-fill-quaternary px-3 py-6 text-center text-cp-xs font-emphasis text-cp-text-quaternary">
        {{ t('appearance.componentTokens.noMatchingComponentToken') }}
      </div>
    </section>
  </div>
</template>
