<script setup lang="ts">
import type { SidebarItem } from '@/components/base/BaseSidebar/types'
import {
  ArrowUpCircle,
  ChartNoAxesColumn,
  ClipboardCheck,
  FolderTree,
  Info,
  KeyRound,
  LayoutDashboard,
  LogOut,
  Moon,
  Network,
  Palette,
  PanelLeftClose,
  PanelLeftOpen,
  RefreshCw,
  Settings,
  Sun,
  Users,
} from '@lucide/vue'
import { storeToRefs } from 'pinia'
import { computed, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { isNavigationFailure, NavigationFailureType, useRoute, useRouter } from 'vue-router'
import AppLanguageMenu from '@/components/AppLanguageMenu.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseMotionIcon from '@/components/base/BaseMotionIcon.vue'
import BaseSidebar from '@/components/base/BaseSidebar/Sidebar.vue'
import FestivalBrand from '@/components/festival/FestivalBrand.vue'
import { systemUpdateChannelLabels } from '@/layout/constants/system-update-channels'
import { useAuthStore } from '@/stores/modules/auth'
import { normalizeSystemVersion, useSystemUpdateStore } from '@/stores/modules/system-update'
import { useThemeStore } from '@/stores/modules/theme'

const props = withDefaults(defineProps<{
  collapsed?: boolean
  mobile?: boolean
}>(), {
  collapsed: false,
  mobile: false,
})
const emit = defineEmits<{
  close: []
  navigate: []
  openSystemUpdate: []
  openAbout: []
  toggle: []
}>()

const { t } = useI18n({ useScope: 'global' })
const sidebar = useTemplateRef<InstanceType<typeof BaseSidebar>>('sidebar')
const route = useRoute()
const router = useRouter()
const authStore = useAuthStore()
const systemUpdateStore = useSystemUpdateStore()
const themeStore = useThemeStore()
const { version, hasUpdate } = storeToRefs(systemUpdateStore)
const { effectiveTheme } = storeToRefs(themeStore)
const { toggleTheme } = themeStore
const isCollapsed = computed(() => !props.mobile && props.collapsed)

const navItems = computed<SidebarItem[]>(() => [
  { label: t('navigation.overview'), icon: LayoutDashboard, index: '/' },
  { label: t('navigation.accounts'), icon: Users, index: '/accounts' },
  { label: t('navigation.teamMaintenance'), icon: RefreshCw, index: '/team-maintenance' },
  { label: t('navigation.proxies'), icon: Network, index: '/proxies' },
  { label: t('navigation.ipv6'), icon: Network, index: '/ipv6-egress' },
  { label: t('navigation.groups'), icon: FolderTree, index: '/account-groups' },
  { label: t('navigation.apiKeys'), icon: KeyRound, index: '/api-keys' },
  { label: t('navigation.usage'), icon: ChartNoAxesColumn, index: '/usage' },
  { label: t('navigation.quality'), icon: ClipboardCheck, index: '/quality-ops' },
  { label: t('navigation.appearance'), icon: Palette, index: '/theme' },
  { label: t('navigation.settings'), icon: Settings, index: '/settings' },
])

const activeIndex = computed(() => navItems.value.find(item => item.index !== '/' && route.path.startsWith(item.index))?.index ?? '/')

async function handleSelect(index: string) {
  // 路由守卫可能取消跳转，菜单保持当前页，直到实际路由改变
  sidebar.value?.updateActiveIndex(activeIndex.value)
  // 先移除手机侧栏的遮罩和焦点锁，让离页确认框可操作。
  if (props.mobile)
    emit('close')
  const failure = await router.push(index)
  if (!failure || isNavigationFailure(failure, NavigationFailureType.duplicated))
    emit('navigate')
}

function openSystemUpdate() {
  emit('openSystemUpdate')
}

async function handleLogout() {
  await authStore.logout()
  await router.push('/login')
  emit('navigate')
}

const themeToggleLabel = computed(() => effectiveTheme.value === 'dark'
  ? t('appearance.switchToLight')
  : t('appearance.switchToDark'))
const runningVersion = computed(() => {
  const current = version.value
  const number = normalizeSystemVersion(current?.version)
  if (!current || !number)
    return null

  const channel = current.updateChannel
  const full = `v${number}`
  return {
    full,
    short: channel === 'unknown'
      ? full
      : full.split(/[-+]/, 1)[0],
    channelLabel: channel === 'stable' || channel === 'unknown'
      ? ''
      : systemUpdateChannelLabels[channel],
  }
})
const updateButtonLabel = computed(() => hasUpdate.value
  ? t('navigation.update.available')
  : t('navigation.update.open'))
</script>

<template>
  <BaseSidebar
    ref="sidebar"
    width="251px"
    collapse-width="88px"
    class="z-20"
    :class="mobile ? 'flex' : 'hidden min-[961px]:flex'"
    :items="navItems"
    :default-active="activeIndex"
    :collapse="isCollapsed"
    :navigation-label="t('navigation.mainLabel')"
    @select="handleSelect"
  >
    <template #brand-icon>
      <BaseMotionIcon
        variant="brand"
        class="inline-flex size-8 items-center justify-center rounded-cp"
      >
        <FestivalBrand :festival="themeStore.activeFestival" class="size-8" />
      </BaseMotionIcon>
    </template>
    <template #brand>
      <div class="flex items-center gap-1.5">
        <strong class="font-display text-lg leading-[1.1] text-cp-text"> New CPR </strong><span v-if="runningVersion?.channelLabel" class="shrink-0 rounded bg-cp-warning-container-active px-1.25 text-[10px] leading-[15px] font-semibold text-cp-warning-on-container">{{ runningVersion.channelLabel }}</span>
      </div>
      <span class="mt-1.5 flex h-4.5 min-w-0 items-center gap-2">
        <button
          v-if="runningVersion"
          type="button"
          class="inline-flex h-4.5 min-w-0 cursor-pointer items-center gap-1 rounded-cp-sm border-0 px-1.5 font-mono text-[10px] leading-none font-bold transition-colors outline-none focus-visible:ring-2 focus-visible:ring-cp-control-outline focus-visible:ring-offset-2 focus-visible:ring-offset-cp-bg-container"
          :class="[
            hasUpdate
              ? 'bg-cp-success-container text-cp-success-on-container hover:bg-cp-success-container-hover'
              : 'bg-cp-fill-quaternary text-cp-text-quaternary hover:bg-cp-fill-tertiary hover:text-cp-text-secondary',
          ]"
          :aria-label="updateButtonLabel"
          :aria-description="runningVersion.full"
          @click="openSystemUpdate"
        >
          <span class="truncate">{{ runningVersion.short }}</span>
          <ArrowUpCircle v-if="hasUpdate" class="size-3 shrink-0 text-cp-success" />
        </button>
      </span>
    </template>
    <template #footer>
      <div class="sidebar-actions relative rounded-cp-lg bg-cp-fill-quaternary" :class="{ 'is-collapsed': isCollapsed, 'has-update': hasUpdate }">
        <span
          :aria-hidden="isCollapsed || undefined"
          class="sidebar-status absolute inset-s-2 top-1/2 inline-flex h-6 -translate-y-1/2 items-center gap-1.5 text-cp-xs text-cp-text-secondary motion-safe:transition-opacity"
          :class="{ 'opacity-0': isCollapsed }"
        >
          <i class="size-1.5 rounded-full bg-cp-success" />
          <span class="truncate">{{ t('navigation.online') }}</span>
        </span>

        <div class="sidebar-buttons">
          <BaseIconButton
            v-if="hasUpdate"
            style="--step: 5"
            :inert="!isCollapsed"
            :class="{ invisible: !isCollapsed }"
            variant="success"
            size="md"
            :label="updateButtonLabel"
            :title="updateButtonLabel"
            @click="openSystemUpdate"
          >
            <ArrowUpCircle :size="19" />
          </BaseIconButton>

          <BaseIconButton
            style="--step: 4"
            :size="isCollapsed ? 'md' : 'sm'"
            :label="t('auth.signOut')"
            :title="t('auth.signOut')"
            variant="destructive"
            :disabled="authStore.loading || !authStore.isAuthenticated"
            @click="handleLogout"
          >
            <LogOut :size="isCollapsed ? 19 : 18" />
          </BaseIconButton>

          <BaseIconButton
            style="--step: 3"
            :size="isCollapsed ? 'md' : 'sm'"
            :label="themeToggleLabel"
            :title="themeToggleLabel"
            @click="toggleTheme($event)"
          >
            <Sun v-if="effectiveTheme === 'dark'" :size="isCollapsed ? 19 : 18" />
            <Moon v-else :size="isCollapsed ? 19 : 18" />
          </BaseIconButton>

          <AppLanguageMenu style="--step: 2" />
          <BaseIconButton style="--step: 1" :size="isCollapsed ? 'md' : 'sm'" label="关于" title="关于" @click="emit('openAbout')">
            <Info :size="18" />
          </BaseIconButton>

          <BaseIconButton v-if="mobile" size="sm" :label="t('navigation.sidebar.close')" :title="t('navigation.sidebar.close')" @click="emit('close')">
            <PanelLeftClose :size="18" />
          </BaseIconButton>

          <BaseIconButton
            v-else
            :size="isCollapsed ? 'md' : 'sm'"
            data-sidebar-toggle
            :label="isCollapsed ? t('navigation.sidebar.expand') : t('navigation.sidebar.collapse')"
            :title="isCollapsed ? t('navigation.sidebar.expand') : t('navigation.sidebar.collapse')"
            @click="emit('toggle')"
          >
            <PanelLeftOpen v-if="isCollapsed" :size="19" />
            <PanelLeftClose v-else :size="18" />
          </BaseIconButton>
        </div>
      </div>
    </template>
  </BaseSidebar>
</template>

<style scoped>
.sidebar-actions {
  --action-size: clamp(32px, var(--cp-control-height), 48px);
  --stride: calc(var(--action-size) + 4px);
  height: 44px;
  padding: 6px 4px;
}

.sidebar-status {
  max-width: calc(100% - 176px);
}

.sidebar-buttons {
  display: grid;
  place-items: end;
  grid-template: minmax(0, 1fr) / minmax(0, 1fr);
  height: 100%;
}

.sidebar-buttons > * {
  grid-area: 1 / 1;
  position: relative;
  inset-inline-end: calc(33px * var(--step, 0));
  bottom: 0;
  width: 32px;
  height: 32px;
}

.is-collapsed {
  height: calc(5 * var(--stride) + 4px);
  padding: 4px;
}

.is-collapsed.has-update {
  height: calc(6 * var(--stride) + 4px);
}

.is-collapsed .sidebar-buttons > * {
  inset-inline-end: 0;
  bottom: calc(var(--stride) * var(--step, 0));
  width: var(--action-size);
  height: var(--action-size);
}

@media (prefers-reduced-motion: no-preference) {
  .sidebar-actions {
    transition:
      height 340ms var(--cp-ease-enter),
      padding 340ms var(--cp-ease-enter);
  }

  .sidebar-buttons > * {
    transition-property: inset-inline-end, bottom, width, height, color, background-color;
    transition-duration: 340ms, 340ms, 340ms, 340ms, 150ms, 150ms;
    transition-timing-function: var(--cp-ease-enter);
  }
}
</style>
