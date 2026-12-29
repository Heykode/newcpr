<script setup lang="ts">
import type { AccountRow } from '../../constants'
import { RefreshCw, TriangleAlert } from '@lucide/vue'
import { computed, toRef } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'

import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import { t } from '@/i18n'
import { useAccountPersonalInfo } from '../../composables/useAccountPersonalInfo'
import AccountProfileActivityInsights from './ActivityInsights.vue'
import AccountProfileMetrics from './Metrics.vue'
import AccountProfileHero from './ProfileHero.vue'
import AccountProfileSkeleton from './Skeleton.vue'
import AccountSubscription from './Subscription.vue'
import AccountProfileTokenActivity from './TokenActivity.vue'

const props = defineProps<{ account: AccountRow }>()
const open = defineModel<boolean>({ required: true })
const accountId = toRef(() => props.account.id)
const canQuerySubscription = computed(() => props.account.capabilities?.subscription
  ?? (props.account.provider === 'openai' && props.account.authenticationKind === 'oauth'))
const { profile, subscription, loading, error, load, loadSubscription, loadingSubscription, subscriptionError } = useAccountPersonalInfo(accountId, open)
</script>

<template>
  <BaseModal v-model="open" :title="t('accounts.profile.personalInformation')" size="xl">
    <div class="flex min-h-0 min-w-0 flex-col gap-6 pb-2">
      <div class="grid min-w-0 grid-cols-1 gap-4 rounded-cp-lg bg-cp-fill-alter p-4 sm:p-5 lg:grid-cols-[minmax(310px,1.05fr)_minmax(0,1.95fr)] lg:items-center">
        <AccountProfileHero :account="account" :profile="profile" />
        <AccountProfileMetrics :profile="profile" :loading="loading" />
      </div>

      <section v-if="subscription || canQuerySubscription" class="grid min-w-0 grid-cols-1 gap-2" aria-labelledby="profile-subscription-title" :aria-busy="loadingSubscription">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 id="profile-subscription-title" class="m-0 text-cp font-heavy text-cp-text">
            {{ t('accounts.profile.subscriptionInformation') }}
          </h3>
          <BaseButton
            v-if="canQuerySubscription" variant="link" size="sm" :loading="loadingSubscription" :disabled="loading"
            @click="loadSubscription(account.outboundProxyId)"
          >
            <template #icon>
              <RefreshCw class="size-3.5" />
            </template>
            {{ t('accounts.profile.subscription.query') }}
          </BaseButton>
        </div>
        <p v-if="subscriptionError" role="alert" class="m-0 wrap-anywhere text-cp-sm text-cp-error">
          {{ subscriptionError }}
        </p>
        <AccountSubscription v-else-if="subscription" :subscription="subscription" />
        <p v-else role="status" class="m-0 text-cp-sm text-cp-text-secondary">
          {{ loading || loadingSubscription ? t('accounts.profile.loadingSubscription') : t('accounts.profile.noSubscriptionInformationYet') }}
        </p>
      </section>

      <AccountProfileSkeleton v-if="loading && !profile" />
      <BaseEmpty
        v-else-if="error && !profile"
        title="个人资料加载失败"
        :description="error"
        :icon="TriangleAlert"
        surface="none"
      />
      <template v-else-if="profile">
        <BaseEmpty
          v-if="profile.hasStatsError"
          :title="t('accounts.profile.statisticsUnavailable')"
          description="本次未获取到统计数据，可以点击刷新信息重试。"
          :icon="TriangleAlert"
          surface="none"
        />
        <template v-else>
          <AccountProfileTokenActivity :daily-usage="profile.dailyUsage" />
          <AccountProfileActivityInsights :insights="profile.activityInsights" />
        </template>
        <p v-if="error" role="status" class="m-0 text-cp-sm text-cp-warning">
          本次信息刷新未完成，保留已获取的结果。
        </p>
      </template>
    </div>
    <template #footer>
      <BaseButton variant="secondary" @click="open = false">
        {{ t('common.actions.close') }}
      </BaseButton>
      <BaseButton :aria-busy="loading" :disabled="loading || loadingSubscription" @click="load">
        <template #icon>
          <RefreshCw class="size-4" :class="loading ? 'animate-spin motion-reduce:animate-none' : undefined" />
        </template>
        {{ t('accounts.profile.refreshInformation') }}
      </BaseButton>
    </template>
  </BaseModal>
</template>
