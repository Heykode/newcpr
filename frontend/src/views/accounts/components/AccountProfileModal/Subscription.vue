<script setup lang="ts">
import type { AccountSubscription } from '@/api'
import { computed } from 'vue'
import BaseTag from '@/components/base/BaseTag.vue'
import { t } from '@/i18n'
import { formatDateTime } from '@/utils/date'
import AccountPlanBadge from '../AccountPlanBadge.vue'

const props = defineProps<{
  subscription: AccountSubscription
}>()

const plan = computed(() => props.subscription.planTypeDisplay ?? props.subscription.planType)
const renewal = computed(() => {
  if (props.subscription.willRenew === true)
    return t('accounts.profile.subscription.automaticRenewal')
  if (props.subscription.willRenew === false)
    return t('accounts.profile.subscription.noAutomaticRenewal')
  return t('common.values.unknown')
})
const billingPeriod = computed(() => {
  const period = props.subscription.billingPeriod
  if (!period)
    return null
  if (['month', 'monthly'].includes(period.toLowerCase()))
    return t('accounts.profile.subscription.byMonth')
  if (['year', 'yearly', 'annual'].includes(period.toLowerCase()))
    return t('accounts.profile.subscription.byYear')
  return period
})
const billing = computed(() => [billingPeriod.value, props.subscription.billingCurrency].filter(Boolean).join(' · ') || t('common.values.unknown'))
const dates = computed(() => {
  const sub = props.subscription
  const items = [
    { label: t('accounts.profile.subscription.subscriptionStarts'), value: sub.startsAt, display: sub.startsAtDisplay },
    { label: t('accounts.profile.subscription.subscriptionEnds'), value: sub.expiresAt, display: sub.expiresAtDisplay },
  ]
  if (sub.isDelinquent !== false) {
    if (sub.delinquentSince)
      items.push({ label: t('accounts.profile.subscription.delinquentSince'), value: sub.delinquentSince, display: sub.delinquentSinceDisplay })
    if (sub.graceEndsAt)
      items.push({ label: t('accounts.profile.subscription.graceEndsAt'), value: sub.graceEndsAt, display: sub.graceEndsAtDisplay })
  }
  return items
})
</script>

<template>
  <section class="min-w-0 rounded-cp-lg bg-cp-fill-alter p-4 sm:p-5" :aria-label="t('accounts.profile.subscription.label')">
    <dl class="m-0 flex flex-wrap items-center gap-x-6 gap-y-2 border-b border-cp-border-secondary pb-3 text-cp-xs text-cp-text-secondary">
      <div class="flex min-w-0 items-center gap-2">
        <dt class="shrink-0">
          {{ t('accounts.profile.subscription.plan') }}
        </dt>
        <dd class="m-0 min-w-0">
          <AccountPlanBadge v-if="plan" :plan-type="subscription.planType" :plan-type-display="plan" size="sm" wrap />
          <template v-else>
            {{ t('common.values.unknown') }}
          </template>
        </dd>
      </div>
      <div class="flex items-center gap-2">
        <dt>{{ t('accounts.profile.subscription.status') }}</dt>
        <dd class="m-0">
          <BaseTag v-if="subscription.isActive != null" :type="subscription.isActive ? 'success' : 'default'" size="sm">
            {{ subscription.isActive ? t('accounts.profile.subscription.active') : t('accounts.profile.subscription.inactive') }}
          </BaseTag>
          <template v-else>
            {{ t('common.values.unknown') }}
          </template>
        </dd>
      </div>
      <div class="flex items-center gap-2">
        <dt>{{ t('accounts.profile.subscription.payment') }}</dt>
        <dd class="m-0">
          <BaseTag v-if="subscription.isDelinquent != null" :type="subscription.isDelinquent ? 'danger' : 'success'" size="sm">
            {{ subscription.isDelinquent ? t('accounts.profile.subscription.delinquent') : t('accounts.profile.subscription.current') }}
          </BaseTag>
          <template v-else>
            {{ t('common.values.unknown') }}
          </template>
        </dd>
      </div>
    </dl>
    <dl class="mt-3 grid grid-cols-2 gap-x-4 gap-y-4 sm:grid-cols-4">
      <div v-for="(date, index) in dates" :key="date.label" class="min-w-0" :class="{ 'order-last sm:col-span-2': index >= 2 }">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ date.label }}
        </dt>
        <dd class="m-0 mt-1.5 font-mono text-cp-sm leading-relaxed wrap-anywhere tabular-nums" :class="index >= 2 && subscription.isDelinquent ? 'text-cp-error' : 'text-cp-text'">
          <time v-if="date.value" :datetime="date.value">{{ date.display ?? formatDateTime(date.value, t('common.values.unknown'), 'Asia/Shanghai') }}</time>
          <span v-else>{{ t('common.values.unknown') }}</span>
        </dd>
      </div>
      <div class="min-w-0">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('accounts.profile.subscription.renewalMethod') }}
        </dt>
        <dd class="m-0 mt-1.5 text-cp-sm leading-relaxed" :class="subscription.willRenew === true ? 'text-cp-success' : 'text-cp-text'">
          {{ renewal }}
        </dd>
      </div>
      <div class="min-w-0">
        <dt class="text-cp-xs text-cp-text-secondary">
          {{ t('accounts.usage.billing') }}
        </dt>
        <dd class="m-0 mt-1.5 text-cp-sm leading-relaxed break-words text-cp-text">
          {{ billing }}
        </dd>
      </div>
    </dl>
  </section>
</template>
