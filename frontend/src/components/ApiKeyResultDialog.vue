<script setup lang="ts">
import { Copy } from '@lucide/vue'
import { computed } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import { useCopyText } from '@/composables/useCopyText'
import { t } from '@/i18n'

const props = defineProps<{
  createdKey: string
  title: string
  description?: string
  notice: string
  masked?: boolean
}>()
const emit = defineEmits<{ closed: [] }>()
const open = defineModel<boolean>({ default: true })
const copyText = useCopyText()
// 中间至少隐藏八位，其余首尾字符按可用宽度裁切
const fragmentLength = computed(() => Math.max(0, Math.floor((props.createdKey.length - 8) / 2)))
</script>

<template>
  <BaseModal
    v-model="open"
    :title="title"
    :description="description"
    tone="success"
    size="md"
    @after-leave="emit('closed')"
  >
    <div class="flex flex-col gap-4">
      <div class="rounded-cp bg-cp-warning-container px-4 py-3">
        <p class="m-0 text-cp font-semibold text-cp-warning-on-container">
          {{ notice }}
        </p>
      </div>
      <div>
        <p class="mb-2 text-cp font-medium text-cp-text-secondary">
          {{ t('common.fields.apiKey') }}
        </p>
        <div class="flex items-center gap-2">
          <code
            class="min-w-0 flex-1 rounded-cp bg-cp-fill-quaternary px-3 py-2.5 font-mono text-cp text-cp-text"
            :class="masked ? 'flex whitespace-nowrap' : 'break-all'"
          >
            <template v-if="masked">
              <span class="key-fragment">{{ createdKey.slice(0, fragmentLength) }}</span>
              <span class="shrink-0">****</span>
              <span class="key-fragment flex justify-end">
                <span class="shrink-0">{{ createdKey.slice(createdKey.length - fragmentLength) }}</span>
              </span>
            </template>
            <template v-else>
              {{ createdKey }}
            </template>
          </code>
          <BaseIconButton size="md" :label="t('common.actions.copy')" @click="copyText(createdKey, { notifyWhenEmpty: true })">
            <Copy class="size-4" />
          </BaseIconButton>
        </div>
      </div>
    </div>

    <template #footer>
      <slot name="actions" />
      <BaseButton variant="primary" @click="open = false">
        {{ t('keys.created.iHaveSaved') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>

<style scoped>
.key-fragment {
  overflow: hidden;
  max-width: calc(50% - 2ch);
  max-width: round(down, calc(50% - 2ch), 1ch);
}
</style>
