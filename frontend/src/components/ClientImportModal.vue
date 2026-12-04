<script setup lang="ts">
import type { BuiltinProvider } from '@/providers/catalog'
import { AppWindow } from '@lucide/vue'
import { shallowRef } from 'vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { t } from '@/i18n'
import { platformIcon } from '@/providers/platformIcons'

const emit = defineEmits<{ select: [provider: BuiltinProvider], afterLeave: [] }>()
const open = defineModel<boolean>({ default: false })
const provider = shallowRef<BuiltinProvider>('openai')
function choose(value: string) {
  if (value === 'openai' || value === 'xai' || value === 'antigravity')
    provider.value = value
}

function select() {
  emit('select', provider.value)
  open.value = false
}
</script>

<template>
  <BaseModal v-model="open" :title="t('keys.configuration.importTo')" :description="t('keys.configuration.selectImportTool')" size="sm" @after-leave="emit('afterLeave')">
    <BaseSegmented class="mb-4" :model-value="provider" label="客户端" :options="[{ label: 'Codex', value: 'openai' }, { label: 'Grok Build', value: 'xai' }, { label: 'Antigravity', value: 'antigravity' }]" @update:model-value="choose" />
    <div class="flex items-center gap-2 rounded-cp bg-cp-fill-quaternary pr-3 shadow-cp-tertiary">
      <button type="button" class="flex min-w-0 flex-1 items-center gap-3 rounded-cp p-3 text-left hover:bg-cp-fill-quaternary" @click="select">
        <AppWindow class="size-5 shrink-0" aria-hidden="true" />
        <span class="min-w-0">
          <span class="block">CC Switch</span>
          <span class="block text-cp-sm text-cp-text-secondary">{{ t('keys.configuration.ccSwitchDescription') }}</span>
        </span>
      </button>
      <a href="https://github.com/farion1231/cc-switch" target="_blank" rel="noopener noreferrer" :aria-label="t('keys.configuration.viewOnGitHub', { name: 'CC Switch' })" class="shrink-0 p-2">
        <component :is="platformIcon('Github')" class="size-5" />
      </a>
    </div>
  </BaseModal>
</template>
