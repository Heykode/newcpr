<script setup lang="ts">
import type { SystemUpdateChannel } from '@/api'
import type { NativeRestartPlan } from '@/stores/modules/system-update'
import {
  ArrowUpCircle,
  Circle,
  CircleAlert,
  Download,
  ExternalLink,
  Power,
  RefreshCw,
  Terminal,
} from '@lucide/vue'
import { storeToRefs } from 'pinia'
import { computed, nextTick, shallowRef, useTemplateRef, watch } from 'vue'

import BaseButton from '@/components/base/BaseButton.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseMarkdown from '@/components/base/BaseMarkdown/index.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import { toast } from '@/components/base/BaseToast'
import TextDetail from '@/components/TextDetail.vue'
import { useRequestState } from '@/composables/useRequestState'
import { t } from '@/i18n'
import { systemUpdateChannelLabels } from '@/layout/constants/system-update-channels'
import { normalizeSystemVersion, useSystemUpdateStore } from '@/stores/modules/system-update'
import { errorMessage } from '@/utils/async'
import { formatDateTime, formatTime } from '@/utils/date'
import {
  resolveSystemUpdateLogClasses,
  resolveSystemUpdatePresentation,
} from './presenter'

const open = defineModel<boolean>({ default: false })

const systemUpdateStore = useSystemUpdateStore()
const {
  version,
  updateInfo,
  loading,
  checking,
  updating,
  restarting,
  updateError,
  lastFailedOperation,
  needRestart,
  pendingVersion,
  updateLogs,
  updateStreaming,
  updateStreamError,
  hasCandidateUpdate: hasUpdate,
  canRestart,
  changingChannel,
  selectedChannel,
  availableChannels,
  canChangeChannel,
  canUpdate,
} = storeToRefs(systemUpdateStore)
const { loadSystem, checkUpdates, changeChannel, updateNow, restartNow, prepareRestart } = systemUpdateStore

const updateDialog = useTemplateRef<InstanceType<typeof BaseModal>>('updateDialog')
const updateLogScrollbar = useTemplateRef<InstanceType<typeof BaseScrollbar>>('updateLogScrollbar')
const restartConfirmOpen = shallowRef(false)
const restartPlan = shallowRef<NativeRestartPlan>()
const restartButton = useTemplateRef<InstanceType<typeof BaseButton>>('restartButton')
const restartCheck = useRequestState(error => toast.error(errorMessage(error, t('systemUpdate.errors.preRestartCheck'))))
const { loading: checkingRestart } = restartCheck
const presentation = computed(() => resolveSystemUpdatePresentation({
  version: version.value,
  updateInfo: updateInfo.value,
  loading: loading.value,
  restarting: restarting.value && !restartConfirmOpen.value,
  updating: updating.value,
  updateError: updateError.value,
  updateSuccess: needRestart.value,
  pendingVersion: pendingVersion.value,
  hasUpdate: hasUpdate.value,
  updateStreaming: updateStreaming.value,
  updateStreamError: updateStreamError.value,
}))

const updateLogRows = computed(() =>
  updateLogs.value.map(item => ({
    ...item,
    time: formatTime(item.at, '--:--:--'),
    classes: resolveSystemUpdateLogClasses(item.level),
  })),
)

const hasReleaseNotes = computed(() => Boolean(updateInfo.value?.notes?.trim()))

const showUpdateProgress = computed(
  () => updating.value || updateLogRows.value.length > 0,
)

async function scrollUpdateLogsToBottom() {
  await nextTick()
  await updateLogScrollbar.value?.scrollToBottom()
}

function pinUpdateLogsToBottom() {
  window.requestAnimationFrame(() => {
    void scrollUpdateLogsToBottom()
  })
}

async function handleCheckUpdates(force = true) {
  try {
    const data = await checkUpdates(force)
    if (!data || data.warning)
      return
    toast.success(data.hasUpdate ? '发现可用更新' : '当前已是最新版本')
  }
  catch {}
}

async function handleUpdateRequest() {
  const detail = updateInfo.value
  if (!canUpdate.value || !detail?.latestVersion)
    return
  try {
    const result = await updateNow(detail.latestVersion, detail.policy.channel)
    if (result)
      toast.success('更新已开始')
  }
  catch {}
}

function handleChannelChange(event: Event) {
  const value = (event.target as HTMLSelectElement).value as SystemUpdateChannel
  void changeChannel(value).catch(() => undefined)
}

async function confirmRestart() {
  if (!canRestart.value)
    return
  await restartNow(restartPlan.value).catch(() => undefined)
  restartConfirmOpen.value = false
}

async function handleRestart() {
  if (checkingRestart.value || restartConfirmOpen.value || !canRestart.value)
    return
  const activationVersion = pendingVersion.value
  const requestId = restartCheck.start()
  updateDialog.value?.focus()
  let plan: NativeRestartPlan
  try {
    plan = await prepareRestart(restartCheck.signal)
  }
  catch (error: unknown) {
    restartCheck.fail(requestId, error)
    return
  }
  finally {
    restartCheck.finish(requestId)
  }
  if (!open.value || !restartCheck.isCurrent(requestId) || !canRestart.value)
    return
  if (activationVersion && activationVersion === pendingVersion.value
    && activationVersion === normalizeSystemVersion(plan.targetVersion)) {
    await restartNow(plan).catch(() => undefined)
    return
  }
  restartPlan.value = plan
  await nextTick()
  if (!open.value || !restartCheck.isCurrent(requestId)) {
    return
  }
  const buttonElement = restartButton.value?.$el as HTMLElement | undefined
  buttonElement?.focus()
  restartConfirmOpen.value = true
}

watch(open, (visible) => {
  if (!visible)
    restartConfirmOpen.value = false
  if (visible) {
    void loadSystem(false).catch(() => undefined)
  }
  else {
    restartCheck.invalidate()
    restartConfirmOpen.value = false
  }
})

watch(
  () => updateLogs.value.at(-1)?.id,
  (logId, previousLogId) => {
    if (!logId || logId === previousLogId)
      return

    pinUpdateLogsToBottom()
  },
  { flush: 'post' },
)
</script>

<template>
  <BaseModal
    ref="updateDialog"
    v-model="open"
    :title="t('systemUpdate.title')"
    :description="t('systemUpdate.description')"
    tone="success"
    size="lg"
    :dismissible="!restarting"
  >
    <template #icon>
      <ArrowUpCircle class="size-4.5 text-cp-success" />
    </template>

    <div class="grid gap-3.5">
      <section class="grid gap-4 rounded-cp-card bg-cp-fill-quaternary px-4 py-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="min-w-0">
            <p class="m-0 text-cp-xs leading-none font-heavy text-cp-text-quaternary">
              Codex Proxy RS
            </p>
            <p class="mt-2 mb-0 text-lg leading-none font-heavy text-cp-text">
              {{ t('systemUpdate.application') }}
            </p>
          </div>
          <BasePopover v-if="presentation.status.error" trigger="hover-click" placement="bottom-end" role="tooltip">
            <template #trigger="{ open: expanded, id }">
              <button
                type="button"
                :aria-expanded="expanded"
                :aria-describedby="expanded ? id : undefined"
                class="inline-flex h-7 shrink-0 cursor-pointer items-center gap-1.5 rounded-full border-0 px-2.5 text-cp-sm font-heavy focus-visible:ring-2"
                :class="presentation.status.badge"
              >
                <component :is="presentation.status.icon" class="size-3.5" :class="presentation.status.iconClass" />
                {{ presentation.status.label }}
              </button>
              <span role="alert" class="sr-only">{{ presentation.status.error }}</span>
            </template>
            <div tabindex="0" class="max-h-[min(18rem,60dvh)] w-max max-w-[min(26rem,calc(100vw-2rem))] overflow-y-auto px-3 py-2 text-cp-sm leading-relaxed whitespace-pre-wrap text-cp-text select-text [overflow-wrap:anywhere]">
              {{ presentation.status.error }}
            </div>
          </BasePopover>
          <span v-else class="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-cp-sm font-heavy" :class="presentation.status.badge">
            <component
              :is="presentation.status.icon"
              class="size-3.5"
              :class="presentation.status.iconClass"
            />
            {{ presentation.status.label }}
          </span>
        </div>

        <div class="grid gap-2.5 sm:grid-cols-4">
          <div
            v-for="item in presentation.summaryItems"
            :key="item.key"
            class="min-w-0 rounded-cp bg-cp-bg-container px-3 py-2.5"
          >
            <div class="flex min-w-0 items-center justify-between gap-2">
              <p class="m-0 truncate text-cp-xs leading-none font-heavy text-cp-text-quaternary">
                {{ item.label }}
              </p>
              <a
                v-if="item.releaseUrl"
                :href="item.releaseUrl"
                target="_blank"
                rel="noreferrer"
                class="inline-flex shrink-0 items-center gap-1 text-cp-xs leading-none font-bold text-cp-link transition-colors hover:text-cp-link-hover"
              >
                {{ t('systemUpdate.releasePage') }}
                <ExternalLink class="size-3" />
              </a>
            </div>
            <p
              class="mt-2 mb-0 truncate font-mono text-cp leading-none font-bold text-cp-text"
            >
              {{ item.value }}
            </p>
          </div>
        </div>

        <BasePopover v-if="lastFailedOperation" trigger="hover-click" placement="bottom-start" role="tooltip" class="justify-self-start">
          <template #trigger="{ open: expanded, id }">
            <button
              type="button"
              class="inline-flex cursor-pointer items-center gap-1.5 text-cp-sm font-bold text-cp-error-text focus-visible:ring-2"
              :aria-expanded="expanded"
              :aria-describedby="expanded ? id : undefined"
            >
              <CircleAlert class="size-3.5" aria-hidden="true" />
              {{ t('systemUpdate.status.lastFailed') }}
            </button>
          </template>
          <div tabindex="0" class="grid max-h-[min(18rem,60dvh)] w-max max-w-[min(26rem,calc(100vw-2rem))] gap-1 overflow-y-auto px-3 py-2 text-cp-sm leading-relaxed text-cp-text select-text [overflow-wrap:anywhere]">
            <div v-if="lastFailedOperation.targetVersion || lastFailedOperation.finishedAt" class="flex flex-wrap gap-x-3 text-cp-xs text-cp-text-secondary">
              <span v-if="lastFailedOperation.targetVersion">{{ t('systemUpdate.targetVersion', { version: normalizeSystemVersion(lastFailedOperation.targetVersion) }) }}</span>
              <time v-if="lastFailedOperation.finishedAt" :datetime="lastFailedOperation.finishedAt">{{ formatDateTime(lastFailedOperation.finishedAt) }}</time>
            </div>
            <span class="whitespace-pre-wrap">{{ lastFailedOperation.error || lastFailedOperation.message || t('systemUpdate.errors.updateFailed') }}</span>
          </div>
        </BasePopover>
        <p
          v-if="updateInfo?.warning || updateInfo?.retryAt"
          role="status"
          class="m-0 rounded-cp bg-cp-error-container px-3 py-2 text-cp-sm leading-normal font-bold text-cp-error-on-container"
        >
          {{ updateInfo.warning }}
          <span v-if="updateInfo?.retryAt" class="mt-2 block">可重试时间：<time :datetime="updateInfo.retryAt">{{ new Date(updateInfo.retryAt).toLocaleString() }}</time></span>
        </p>
      </section>

      <section
        v-if="hasReleaseNotes"
        class="grid gap-2 rounded-cp-card bg-cp-fill-quaternary px-4 py-3.5"
      >
        <div class="flex items-center justify-between gap-3">
          <p class="m-0 text-cp font-heavy text-cp-text">
            {{ t('systemUpdate.releaseNotes') }}
          </p>
          <span class="font-mono text-cp-xs font-emphasis text-cp-text-quaternary">
            {{ presentation.releaseVersion }}
          </span>
        </div>
        <BaseScrollbar class="-mx-4" max-height="160px">
          <div class="px-4">
            <BaseMarkdown :source="updateInfo?.notes" />
          </div>
        </BaseScrollbar>
      </section>

      <section
        v-if="showUpdateProgress"
        class="overflow-hidden rounded-cp-card bg-cp-fill-quaternary"
      >
        <header class="flex items-center justify-between gap-3 px-4 pt-3.5 pb-2.5">
          <div class="flex min-w-0 items-center gap-2">
            <Terminal class="size-4 shrink-0 text-cp-success" />
            <p class="m-0 text-cp leading-none font-heavy text-cp-text">
              {{ t('systemUpdate.progress') }}
            </p>
          </div>
          <span
            class="inline-flex h-6 items-center gap-1.5 rounded-full bg-cp-fill-quaternary px-2 text-cp-xs leading-none font-bold text-cp-text-secondary"
          >
            <i
              class="size-1.5 rounded-full"
              :class="updateStreaming ? 'bg-cp-success' : 'bg-cp-text-quaternary'"
            />
            <TextDetail :text="updateStreamError">{{ presentation.streamStatusLabel }}</TextDetail>
          </span>
        </header>

        <BaseScrollbar
          v-if="updateLogRows.length"
          ref="updateLogScrollbar"
          height="260px"
        >
          <div class="grid min-h-full gap-2 px-4 pb-4">
            <div
              v-for="log in updateLogRows"
              :key="log.id"
              class="grid grid-cols-[68px_14px_minmax(0,1fr)] items-start gap-2 rounded-cp bg-cp-bg-container px-3 py-2 font-mono text-cp-xs leading-[1.55]"
            >
              <span class="tabular-nums text-cp-text-quaternary">{{ log.time }}</span>
              <Circle
                class="mt-1 size-2.5"
                :class="log.classes.marker"
                fill="currentColor"
              />
              <p class="m-0 min-w-0 wrap-break-word" :class="log.classes.text">
                <span v-if="log.step" class="mr-1 text-cp-text-quaternary">[{{ log.step }}]</span>
                {{ log.message }}
              </p>
            </div>
          </div>
        </BaseScrollbar>
        <div v-else class="grid h-30 place-items-center px-4 pb-4">
          <BaseEmpty title="暂无进度" :icon="Terminal" size="sm" surface="none" />
        </div>
      </section>
    </div>

    <template #footer>
      <label for="system-update-channel" class="flex items-center gap-2 text-cp-sm">
        更新通道
        <select id="system-update-channel" :value="selectedChannel" :disabled="!canChangeChannel || checkingRestart" aria-label="更新通道" class="rounded-cp bg-cp-bg-container px-2 py-1" @change="handleChannelChange">
          <option v-for="channel in availableChannels" :key="channel" :value="channel">{{ systemUpdateChannelLabels[channel] }}</option>
        </select>
      </label>
      <BaseButton
        v-if="!needRestart && !checking && (hasUpdate || updating)"
        variant="primary"
        :loading="updating"
        :disabled="!canUpdate || checkingRestart"
        @click="handleUpdateRequest"
      >
        <template #icon>
          <Download class="size-4" />
        </template>
        {{ updating ? t('systemUpdate.status.updating') : t('systemUpdate.actions.install') }}
      </BaseButton>
      <BaseButton
        v-else-if="!needRestart"
        variant="secondary"
        :loading="checking"
        :disabled="loading || restarting || changingChannel || checkingRestart"
        @click="handleCheckUpdates(true)"
      >
        <template #icon>
          <RefreshCw class="size-3.5" />
        </template>
        {{ t('systemUpdate.actions.check') }}
      </BaseButton>
      <BasePopover :disabled="version?.restartSupported !== false" placement="top" trigger="hover-click" role="tooltip">
        <template #trigger>
          <span class="inline-flex" :tabindex="version?.restartSupported === false ? 0 : undefined">
            <BaseButton ref="restartButton" :variant="needRestart ? 'primary' : 'secondary'" :loading="checkingRestart || (restarting && !restartConfirmOpen)" :disabled="!canRestart" @click="handleRestart">
              <template #icon><Power class="size-4" /></template>
              {{ t('systemUpdate.actions.restart') }}
            </BaseButton>
          </span>
        </template>
        <p class="max-w-64 px-3 py-2 text-cp-sm text-cp-text-secondary">
          {{ t('systemUpdate.restart.unsupported') }}
        </p>
      </BasePopover>
    </template>
  </BaseModal>
  <BaseConfirmModal
    v-model="restartConfirmOpen"
    :title="t('systemUpdate.restart.title')"
    :description="t('systemUpdate.restart.description')"
    :confirm-text="restarting ? t('systemUpdate.status.restarting') : t('systemUpdate.actions.continueRestart')"
    :loading="restarting"
    :confirm-disabled="!canRestart && !restarting"
    @confirm="confirmRestart"
  >
    {{ t('systemUpdate.restart.requestImpact') }}
  </BaseConfirmModal>
</template>
