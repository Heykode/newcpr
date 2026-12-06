<script setup lang="ts">
import type { ShiftConflict } from './intervals'
import type { Shift } from './model'
import { computed, ref } from 'vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import { t } from '@/i18n'
import { intervalLabel } from './intervals'
import SchedulePagination from './SchedulePagination.vue'

const props = defineProps<{ conflicts: ShiftConflict[], incoming: Shift[], names?: ReadonlyMap<string, string> }>()
const emit = defineEmits<{ close: [], confirm: [] }>()
const page = ref(1)
const size = ref(5)
const visible = computed(() => props.conflicts.slice((page.value - 1) * size.value, page.value * size.value))
</script>

<template>
  <BaseConfirmModal
    :model-value="true" :title="t('accounts.schedule.overwriteTitle')" :description="t('accounts.schedule.overlaps', { incoming: incoming.length, conflicts: conflicts.length })"
    destructive :cancel-text="t('accounts.schedule.cancel')" :confirm-text="t('accounts.schedule.overwrite')" @update:model-value="!$event && emit('close')" @confirm="emit('confirm')"
  >
    <div class="grid gap-3 text-cp-sm font-normal text-cp-text">
      <p class="m-0 flex items-center justify-between gap-2">
        <span>{{ t('accounts.schedule.incoming') }}</span><b class="tabular-nums">{{ intervalLabel(incoming[0]!) }}</b>
      </p>
      <ul class="m-0 grid list-none gap-2 p-0">
        <li v-for="{ original, remaining } in visible" :key="`${original.account}/${original.id}`" class="rounded-cp bg-cp-fill-quaternary px-3 py-2">
          <b v-if="names" class="mb-1 block wrap-anywhere">{{ names.get(original.account) }}</b>
          <div class="text-cp-xs text-cp-text-secondary">
            {{ `${t('accounts.schedule.original')} ` }}{{ intervalLabel(original) }}
          </div>
          <div class="text-cp-xs">
            {{ remaining.length ? `${t('accounts.schedule.remains')} ${remaining.map(intervalLabel).join('、')}` : t('accounts.schedule.fullyReplaced') }}
          </div>
        </li>
      </ul>
      <SchedulePagination v-if="conflicts.length > 5" v-model:current-page="page" v-model:page-size="size" :total="conflicts.length" :page-sizes="[5, 10, 20]" />
    </div>
  </BaseConfirmModal>
</template>
