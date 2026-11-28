<script setup lang="ts">
import type { BuiltinProvider } from '@/providers/catalog'
import { Apple, Copy, Monitor } from '@lucide/vue'
import { computed, shallowRef } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'

import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSwitch from '@/components/base/BaseSwitch.vue'
import { t } from '@/i18n'
import { buildClientConfig, clientPresets } from '../utils/clientConfig'
import {
  CODEX_WEBSOCKET_ENABLED_BY_DEFAULT,
} from '../utils/codexConfig'

const props = defineProps<{
  apiKey: {
    name?: string
    key?: string
  } | null
  apiBaseUrl: string
}>()

const emit = defineEmits<{
  copy: [text: string]
}>()

const open = defineModel<boolean>({ default: false })

const activePlatform = shallowRef('unix')
const provider = shallowRef<BuiltinProvider>('openai')
const clientOptions = Object.entries(clientPresets).map(([value, preset]) => ({ value, label: preset.label }))
function chooseClient(value: string) {
  if (value === 'openai' || value === 'xai' || value === 'antigravity')
    provider.value = value
}
const websocketEnabled = shallowRef(CODEX_WEBSOCKET_ENABLED_BY_DEFAULT)

const platformOptions = [
  { label: 'macOS / Linux', value: 'unix', icon: Apple },
  { label: 'Windows', value: 'windows', icon: Monitor },
]

const keyValue = computed(() => props.apiKey?.key ?? '')
const visibleFiles = computed(() => buildClientConfig({
  provider: provider.value,
  root: props.apiBaseUrl.replace(/\/v1\/?$/, ''),
  apiKey: keyValue.value,
  windows: activePlatform.value === 'windows',
  websocketEnabled: websocketEnabled.value,
}))
</script>

<template>
  <BaseModal
    v-model="open"
    :title="t('keys.configuration.title')"
    :description="`将下方内容保存或合并到对应文件，保存后重新启动 ${clientPresets[provider].label}`"
    size="lg"
  >
    <div class="flex flex-col gap-5">
      <BaseSegmented :model-value="provider" label="客户端" :options="clientOptions" @update:model-value="chooseClient" />
      <div class="flex flex-wrap items-center justify-between gap-3">
        <BaseSegmented v-model="activePlatform" :label="t('keys.configuration.platform')" :options="platformOptions" />
        <BaseSwitch
          v-if="provider === 'openai'"
          v-model="websocketEnabled"
          :label="t('keys.configuration.toggleWebSocket')"
          active-text="WS"
          inactive-text="WS"
          inline-prompt
          :width="56"
        />
      </div>

      <p class="text-cp-sm text-cp-text-secondary">
        配置含密钥，请勿分享，覆盖前请备份。
      </p>

      <div class="flex flex-col gap-3">
        <section
          v-for="file in visibleFiles"
          :key="file.path"
          class="overflow-hidden rounded-cp-card bg-cp-fill-quaternary shadow-cp-tertiary"
        >
          <div class="flex items-center justify-between gap-3 px-4 py-2.5">
            <span
              class="min-w-0 truncate font-mono text-cp-sm font-emphasis text-cp-text-secondary"
            >
              {{ file.path }}
            </span>
            <BaseIconButton
              variant="secondary"
              size="sm"
              :label="t('common.actions.copy')"
              @click="emit('copy', file.content)"
            >
              <Copy class="size-3.5" />
            </BaseIconButton>
          </div>
          <BaseScrollbar

            max-height="360px"
          >
            <div class="mx-3 mb-3 rounded-cp bg-cp-bg-container px-3.5 py-3 shadow-cp-tertiary">
              <pre
                class="m-0 whitespace-pre-wrap wrap-break-word font-mono text-cp-sm leading-[1.65] font-emphasis text-cp-text"
                v-text="file.content"
              />
            </div>
          </BaseScrollbar>
        </section>
      </div>
    </div>

    <template #footer>
      <BaseButton variant="primary" @click="open = false">
        {{ t('common.actions.close') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
