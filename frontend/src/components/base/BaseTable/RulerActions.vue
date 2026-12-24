<script setup lang="ts">
import type { ColumnRuler } from './useTableResize'
import { Check, RotateCcw, Ruler, X } from '@lucide/vue'
import { useEventListener } from '@vueuse/core'
import { t } from '@/i18n'
import BaseButton from '../BaseButton.vue'
import BaseIconButton from '../BaseIconButton.vue'
import { useEscapeLayer } from '../controls/keyboard'

const props = defineProps<{ ruler: ColumnRuler }>()
const emit = defineEmits<{ start: [], reset: [] }>()

function reset() {
  props.ruler.reset()
  emit('reset')
}

const escape = useEscapeLayer(() => !!props.ruler.finish, () => props.ruler.finish?.(false))
useEventListener('keydown', escape)
</script>

<template>
  <div class="flex flex-wrap items-center justify-end gap-1">
    <template v-if="ruler.finish">
      <BaseIconButton :label="t('common.actions.cancel')" @click="ruler.finish(false)">
        <X class="size-4" />
      </BaseIconButton>
      <BaseIconButton :label="t('common.actions.save')" @click="ruler.finish(true)">
        <Check class="size-4" />
      </BaseIconButton>
    </template>
    <template v-else>
      <BaseButton variant="ghost" size="sm" :disabled="!ruler.start" @click="ruler.start?.(); emit('start')">
        <Ruler class="size-3.5" />{{ t('common.table.ruler') }}
      </BaseButton>
      <BaseIconButton size="sm" :label="t('appearance.settings.restoreDefault')" @click="reset">
        <RotateCcw class="size-3.5" />
      </BaseIconButton>
    </template>
  </div>
</template>
