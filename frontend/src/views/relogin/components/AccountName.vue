<script setup lang="ts">
import type { ReloginEntry } from '@/api/modules/relogin'
import { Crown } from '@lucide/vue'
import { reloginDisplayName } from '../presentation'

defineProps<{ row: ReloginEntry }>()
</script>

<template>
  <span class="flex min-w-0 max-w-full items-center gap-1.5" :data-team-entry="row.id">
    <span class="min-w-0 truncate font-semibold" :title="reloginDisplayName(row)">{{ reloginDisplayName(row) }}</span>
    <span v-if="row.team?.mother" class="mother-mark inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-full px-1.5 py-0.5 text-[11px] font-semibold leading-4" data-mother-mark>
      <Crown class="size-3" aria-hidden="true" :stroke-width="2.25" />母号
    </span>
  </span>
</template>

<style scoped>
.mother-mark {
  color: #08664d;
  background: #e0f6ed;
  box-shadow: inset 0 0 0 1px #13845f35;
}
html[data-theme='dark'] .mother-mark {
  color: #86efcc;
  background: #103d34;
  box-shadow: inset 0 0 0 1px #6ce3b845;
}
</style>
