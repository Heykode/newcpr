<script setup lang="ts">
import { Menu } from '@lucide/vue'
import { storeToRefs } from 'pinia'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { RouterView, useRoute } from 'vue-router'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import FestivalScene from '@/components/festival/index.vue'

import { t } from '@/i18n'
import { useSystemUpdateStore } from '@/stores/modules/system-update'
import { useThemeStore } from '@/stores/modules/theme'
import { useUiStore } from '@/stores/modules/ui'

import AppAboutModal from './components/AppAboutModal.vue'
import AppSidebar from './components/AppSidebar.vue'
import SystemUpdateModal from './components/SystemUpdateModal/index.vue'
import { useSidebarFocus } from './useSidebarFocus'

const uiStore = useUiStore()
const themeStore = useThemeStore()
const systemUpdateStore = useSystemUpdateStore()
const { sidebarCollapsed } = storeToRefs(uiStore)
const { toggleSidebar } = uiStore
const route = useRoute()
const pageLabel = computed(() => {
  const keys: Record<string, string> = {
    'dashboard': 'overview',
    'accounts': 'accounts',
    'team-maintenance': 'teamMaintenance',
    'relogin': 'relogin',
    'proxies': 'proxies',
    'ipv6-egress': 'ipv6',
    'account-groups': 'groups',
    'api-keys': 'apiKeys',
    'usage': 'usage',
    'quality-ops': 'quality',
    'theme': 'appearance',
    'settings': 'settings',
    'settings-backup': 'settings',
    'settings-cleanup': 'settings',
  }
  const key = keys[String(route.name)]
  return key ? t(`navigation.${key}`) : '请求采集'
})
const pageScrollbarRef = ref<InstanceType<typeof BaseScrollbar> | null>(null)
const mobileSidebarOpen = shallowRef(false)
const mobileSidebarPanel = ref<HTMLElement | null>(null)
const { restoreFocus } = useSidebarFocus(mobileSidebarPanel, mobileSidebarOpen)
const aboutOpen = shallowRef(false)
const systemUpdateOpen = shallowRef(false)
const systemUpdateOpening = shallowRef(false)

function openMobileSidebar() {
  mobileSidebarOpen.value = true
}

function closeMobileSidebar() {
  mobileSidebarOpen.value = false
}

async function openSystemUpdate() {
  if (systemUpdateOpen.value || systemUpdateOpening.value)
    return

  systemUpdateOpening.value = true
  try {
    await systemUpdateStore.loadSystem(false)
  }
  catch {
    // 弹窗打开后由弹窗内的加载逻辑提示失败原因。
  }
  finally {
    systemUpdateOpening.value = false
    systemUpdateOpen.value = true
  }
}

onMounted(() => {
  void systemUpdateStore.loadSidebarVersion().catch(() => undefined)
})

onBeforeUnmount(() => {
  systemUpdateStore.disconnectUpdateEvents()
})

watch(
  () => route.fullPath,
  async () => {
    closeMobileSidebar()
    await nextTick()
    await pageScrollbarRef.value?.scrollToTop()
  },
  { flush: 'post' },
)
</script>

<template>
  <div class="relative flex h-dvh overflow-hidden bg-cp-bg-layout">
    <AppSidebar
      :collapsed="sidebarCollapsed"
      :inert="mobileSidebarOpen"
      @toggle="toggleSidebar"
      @open-about="aboutOpen = true"
      @open-system-update="openSystemUpdate"
    />
    <main :inert="mobileSidebarOpen" class="relative isolate flex h-dvh min-w-0 flex-1 flex-col overflow-hidden">
      <header class="app-topbar flex h-13 shrink-0 items-center justify-between gap-3 border-b border-cp-border-secondary bg-cp-bg-container px-4 min-[961px]:px-7">
        <div class="flex min-w-0 items-center gap-3 text-cp-sm">
          <BaseIconButton class="min-[961px]:hidden" :label="t('navigation.sidebar.open')" :aria-expanded="mobileSidebarOpen" aria-haspopup="dialog" @click="openMobileSidebar">
            <Menu :size="18" />
          </BaseIconButton>
          <span class="hidden text-cp-text-secondary sm:inline">New CPR</span>
          <span class="hidden text-cp-text-tertiary sm:inline" aria-hidden="true">/</span>
          <span class="truncate text-cp-text">{{ pageLabel }}</span>
        </div>
        <span class="inline-flex shrink-0 items-center gap-2 text-cp-xs text-cp-text-secondary"><i class="size-1.5 rounded-full bg-cp-success" />{{ t('navigation.online') }}</span>
      </header>
      <!-- The opaque background belongs to the actual scrolling layer. -->
      <BaseScrollbar ref="pageScrollbarRef" class="min-h-0 flex-1 [&>div:first-child]:bg-cp-bg-layout">
        <div class="page-content flex min-h-full min-w-0 flex-col p-(--page-padding)" :class="{ 'relative isolate': themeStore.activeFestival }">
          <FestivalScene v-if="themeStore.activeFestival" :festival="themeStore.activeFestival" />
          <RouterView v-slot="{ Component }">
            <component :is="Component" class="min-h-0 flex-1" />
          </RouterView>
        </div>
      </BaseScrollbar>
    </main>

    <Teleport to="body">
      <Transition name="mobile-sidebar" @after-leave="restoreFocus">
        <div v-if="mobileSidebarOpen" class="fixed inset-x-0 top-(--app-titlebar-inset,0px) bottom-0 z-50 min-[961px]:hidden">
          <button
            type="button"
            class="absolute inset-0 cursor-default border-0 bg-(--cp-layout-sider-mask-bg) backdrop-filter-(--cp-layout-sider-mask-filter) [@media(prefers-reduced-transparency:reduce)]:backdrop-filter-none"
            tabindex="-1"
            :aria-label="t('navigation.sidebar.close')"
            @click="closeMobileSidebar"
          />
          <div ref="mobileSidebarPanel" role="dialog" aria-modal="true" :aria-label="t('navigation.mainLabel')" tabindex="-1" class="mobile-sidebar-panel absolute inset-y-0 left-0 flex">
            <AppSidebar
              mobile
              @close="closeMobileSidebar"
              @navigate="closeMobileSidebar"
              @open-about="closeMobileSidebar(); aboutOpen = true"
              @open-system-update="closeMobileSidebar(); openSystemUpdate()"
            />
          </div>
        </div>
      </Transition>
    </Teleport>

    <AppAboutModal v-model="aboutOpen" />
    <SystemUpdateModal v-model="systemUpdateOpen" />
  </div>
</template>

<style scoped>
.page-content {
  --page-padding: calc(var(--spacing) * 4);
  /* NewCPR 保留 h-13 导航栏；应用标题栏、导航栏和正文留白分别扣除 */
  --page-height: calc(var(--app-height, 100dvh) - var(--spacing) * 13 - var(--page-padding) * 2);
}

@media (width >= 961px) {
  .page-content {
    --page-padding: calc(var(--spacing) * 6);
  }
}

.mobile-sidebar-enter-active,
.mobile-sidebar-leave-active {
  transition: opacity 180ms ease;
}

.mobile-sidebar-enter-active .mobile-sidebar-panel,
.mobile-sidebar-leave-active .mobile-sidebar-panel {
  transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1);
}

.mobile-sidebar-enter-from,
.mobile-sidebar-leave-to {
  opacity: 0;
}

.mobile-sidebar-enter-from .mobile-sidebar-panel,
.mobile-sidebar-leave-to .mobile-sidebar-panel {
  transform: translate3d(-100%, 0, 0);
}

@media (prefers-reduced-motion: reduce) {
  .mobile-sidebar-enter-active,
  .mobile-sidebar-leave-active,
  .mobile-sidebar-enter-active .mobile-sidebar-panel,
  .mobile-sidebar-leave-active .mobile-sidebar-panel {
    transition-duration: 1ms;
  }
}
</style>
