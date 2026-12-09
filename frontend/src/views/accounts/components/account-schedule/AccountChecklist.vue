<script setup lang="ts">
import type { SchedulePageLoader } from './model'
import { Search } from '@lucide/vue'
import { computed, ref, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseScrollbar from '@/components/base/BaseScrollbar.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseSkeleton from '@/components/base/BaseSkeleton.vue'
import { usePageSelection } from '@/composables/usePageSelection'
import { t } from '@/i18n'
import AccountPlanBadge from '@/views/accounts/components/AccountPlanBadge.vue'
import SchedulePagination from './SchedulePagination.vue'
import { useAccountPages } from './useAccountPages'

const props = defineProps<{ loadPage: SchedulePageLoader, memberIds: ReadonlySet<string> }>()
const selected = defineModel<string[]>({ required: true })
const kind = ref<'account' | 'group'>('account')
const options = [
  {
    value: 'account',
    label: t('accounts.schedule.account'),
  },
  {
    value: 'group',
    label: t('accounts.schedule.group'),
  },
]
const { search, page, pageSize, items: pageRows, total, loading, error, execute } = useAccountPages(props.loadPage, () => kind.value, 10)
watch(kind, () => {
  search.value = ''
})
const checkedIds = computed({
  get: () => new Set(selected.value),
  set: (ids: Set<string>) => { selected.value = [...ids] },
})
const { allSelected, indeterminate, toggleSelection, toggleAll } = usePageSelection(pageRows, checkedIds)
</script>

<template>
  <div class="grid w-full min-w-0 gap-2">
    <div class="flex flex-wrap items-center gap-2">
      <BaseSegmented v-model="kind" :options="options" size="sm" :aria-label="t('accounts.schedule.targetType')" />
      <BaseInput v-model="search" size="sm" clearable class="min-w-28 flex-1" :aria-label="kind === 'group' ? t('accounts.schedule.findGroup') : t('accounts.schedule.findAccount')" :placeholder="kind === 'group' ? t('accounts.schedule.searchGroup') : t('accounts.schedule.search')">
        <template #prefix>
          <Search :size="14" />
        </template>
      </BaseInput>
    </div>
    <div class="flex items-center justify-between rounded-cp-sm bg-cp-fill-quaternary px-2 py-1.5 text-cp-xs text-cp-text-secondary">
      <BaseCheckbox
        :label="t('accounts.schedule.selectPage')" :disabled="loading || !!error || !pageRows.length" :model-value="allSelected"
        :indeterminate="indeterminate" @update:model-value="toggleAll()"
      />
      <span>{{ total }} {{ kind === 'group' ? t('accounts.schedule.groupsUnit') : t('accounts.schedule.accountsUnit') }}</span>
    </div>
    <BaseScrollbar :key="`${kind}:${page}:${search}`" class="[--picker-height:min(28dvh,13rem)] @min-[42rem]/editor:[--picker-height:min(40dvh,21rem)]" height="var(--picker-height)">
      <div v-if="loading" class="grid gap-3 p-2" role="status" :aria-label="t('common.status.loading')">
        <BaseSkeleton v-for="i in 4" :key="i" class="h-6 w-3/4" />
      </div>
      <div v-else-if="error" class="grid justify-items-center gap-2 p-3 text-cp-xs">
        {{ error }}<BaseButton size="sm" @click="execute()">
          {{ t('common.actions.refresh') }}
        </BaseButton>
      </div>
      <template v-else>
        <BaseCheckbox
          v-for="account in pageRows" :key="account.id" class="grid! min-h-9 w-full grid-cols-[auto_minmax(0,1fr)] rounded-cp-sm py-1.5 pr-3 pl-2 hover:bg-cp-fill-quaternary"
          :model-value="checkedIds.has(account.id)" :label="account.name" @update:model-value="toggleSelection(account.id)"
        >
          <template #label>
            <span class="flex items-center gap-2">
              <span class="min-w-0 flex-1">
                <span class="block text-cp-sm leading-snug wrap-anywhere">{{ account.name }}</span>
                <span v-if="account.subscription" class="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
                  <span v-if="account.group" class="min-w-0 text-cp-xs leading-tight font-normal wrap-anywhere text-cp-text-secondary">{{ account.group }}</span>
                  <AccountPlanBadge size="xs" class="h-3.5! px-1! text-[9px]!" v-bind="account.subscription" :plan-type-display="account.subscription.planTypeDisplay ?? t('accounts.schedule.unknownPlan')" />
                </span>
              </span>
              <span v-if="memberIds.has(account.id)" class="shrink-0 text-cp-xs font-normal text-cp-text-secondary">{{ t('accounts.schedule.enrolled') }}</span>
            </span>
          </template>
        </BaseCheckbox>
        <p v-if="!pageRows.length" class="m-0 py-3 text-center text-cp-sm text-cp-text-secondary">
          {{ kind === 'group' ? t('accounts.schedule.noGroupMatch') : t('accounts.schedule.noAccountMatch') }}
        </p>
      </template>
    </BaseScrollbar>
    <SchedulePagination v-if="total > 10" :current-page="page" :page-size="pageSize" class="mt-0!" :page-sizes="[10, 20, 50]" :total="total" @current-change="execute({ page: $event })" @size-change="execute({ page: 1, pageSize: $event })" />
  </div>
</template>
