<script setup lang="ts">
import type { AccountRow } from '../../constants'
import { MonitorSmartphone, RefreshCw, UserRound } from '@lucide/vue'
import { computed, shallowRef, useTemplateRef } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import { useRefreshSpin } from '@/composables/useRefreshSpin'
import { t } from '@/i18n'
import { formatRelativeTime } from '@/utils/relative-time'
import { groupedAccountQuotaWindows, orderedPanelQuotaWindows, panelQuotaWindows } from '../../constants'
import AccountDevicesModal from '../AccountDevicesModal/index.vue'
import AccountPlanBadge from '../AccountPlanBadge.vue'
import AccountProfileModal from '../AccountProfileModal/index.vue'
import AccountQuotaOverdraftStatus from '../AccountQuotaOverdraft/Status.vue'
import AccountQuotaCredits from './Credits.vue'
import AccountQuotaPanelEntry from './Entry.vue'
import QuotaSettings from './QuotaSettings.vue'
import AccountResetCredits from './ResetCredits.vue'

const props = defineProps<{
  account: AccountRow
  refreshing: boolean
  mobile?: boolean
}>()

const emit = defineEmits<{
  refreshQuota: [accountId: string]
  accountUpdated: [account: AccountRow]
}>()

const quotaEntries = computed(() => groupedAccountQuotaWindows(
  orderedPanelQuotaWindows(panelQuotaWindows(props.account.quota.windows)),
))
const hasProfile = computed(() => props.account.capabilities
  ? props.account.capabilities.profile || props.account.capabilities.subscription
  : props.account.provider === 'openai' && props.account.authenticationKind === 'oauth')
const profileOpen = shallowRef(false)
const devicesOpen = shallowRef(false)
const spinning = useRefreshSpin(() => props.refreshing, useTemplateRef('refreshIcon'))
const lastRefreshed = computed(() => props.account.quota.refreshedAtRelative
  ? t('accounts.quota.lastRefreshed', {
      refreshedAtDisplay: formatRelativeTime(props.account.quota.refreshedAtRelative, props.account.quota.refreshedAtDisplay),
    })
  : undefined)
</script>

<template>
  <section class="flex min-h-0 flex-col" :class="mobile ? 'min-w-0' : 'rounded-lg bg-cp-bg-container p-4 shadow-cp-tertiary'">
    <div class="mb-3 grid shrink-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1">
      <div class="min-w-0">
        <h3 class="m-0 text-cp-lg font-heavy text-cp-text">
          {{ t('accounts.quota.accountLimit') }}
        </h3>
      </div>
      <div class="flex shrink-0 items-center gap-0.5">
        <BaseIconButton
          v-if="hasProfile"
          :label="t('accounts.quota.viewPersonalInformation')"
          size="sm"
          variant="ghost"
          :pressed="profileOpen"
          @click="profileOpen = true"
        >
          <UserRound class="size-3.5" />
        </BaseIconButton>
        <BaseIconButton
          v-if="account.capabilities?.devices"
          :label="t('accounts.devices.title')"
          :pressed="devicesOpen"
          aria-haspopup="dialog"
          size="sm"
          @click="devicesOpen = true"
        >
          <MonitorSmartphone class="size-3.5" />
        </BaseIconButton>
        <QuotaSettings v-if="account.quotaSettingsSupported" :key="account.id" :account="account" @account-updated="emit('accountUpdated', $event)" />
        <AccountResetCredits
          v-if="account.capabilities?.resetCredits ?? (account.provider === 'openai' && account.authenticationKind === 'oauth')"
          :account="account"
          @account-updated="emit('accountUpdated', $event)"
        />
        <BaseIconButton
          v-if="account.capabilities?.quotaRefresh"
          variant="ghost"
          size="sm"
          :label="t('accounts.quotaForecast.refreshQuota')"
          :loading="spinning"
          :disabled="spinning"
          @click="emit('refreshQuota', account.id)"
        >
          <template #loading>
            <span ref="refreshIcon" class="inline-flex motion-safe:animate-spin">
              <RefreshCw class="size-3.5" aria-hidden="true" />
            </span>
          </template>
          <RefreshCw class="size-3.5" />
        </BaseIconButton>
      </div>
      <p
        v-if="account.planType || lastRefreshed"
        class="col-span-2 m-0 flex min-w-0 items-center gap-1.5 text-cp-xs font-emphasis text-cp-text-secondary"
        :class="mobile ? 'flex-wrap break-all' : undefined"
      >
        <template v-if="account.planType">
          <AccountPlanBadge :authentication-kind="account.authenticationKind" :plan-type="account.planType" :plan-type-display="account.planTypeDisplay" size="sm" />
          <span v-if="lastRefreshed">·</span>
        </template>
        <span v-if="lastRefreshed">{{ lastRefreshed }}</span>
      </p>
    </div>

    <div class="grid min-h-0 gap-3">
      <AccountQuotaCredits
        v-if="account.capabilities?.quotaCredits ?? ((account.provider === 'openai' && account.authenticationKind === 'oauth') || account.provider === 'antigravity')"
        :editable="account.provider === 'antigravity'"
        :class="mobile ? 'w-full min-w-0' : 'max-sm:w-[calc(100vw-5.5rem)]'"
        :account="account"
        @account-updated="emit('accountUpdated', $event)"
      />
      <AccountQuotaOverdraftStatus
        v-if="account.provider === 'openai' && account.quota.overdraft"
        :state="account.quota.overdraft"
      />
      <AccountQuotaPanelEntry
        v-for="entry in quotaEntries"
        :key="entry.key"
        :label="entry.label"
        :overdraft="account.quota.overdraft"
        :windows="entry.windows"
      />
      <p v-if="quotaEntries.length === 0" class="m-0 text-cp-sm font-emphasis text-cp-text-secondary">
        {{ t('accounts.quota.unobserved') }}
      </p>
    </div>
  </section>

  <AccountDevicesModal v-if="account.capabilities?.devices" v-model="devicesOpen" :account="account" />
  <AccountProfileModal
    v-if="hasProfile"
    v-model="profileOpen"
    :account="account"
  />
</template>
