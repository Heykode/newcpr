<script setup lang="ts">
import type { getAccounts } from '@/api'
import { KeyRound, Moon, Sun } from '@lucide/vue'
import { computed } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import DaybreakFlags from '@/components/daybreak-flags/index.vue'
import ProviderIconGroup from '@/components/ProviderIconGroup.vue'

import AccountQualityMonitorBadge from '@/components/quality-ops/AccountQualityMonitorBadge.vue'
import { t } from '@/i18n'
import { accountIdentityLabel } from '@/utils/accountIdentity'
import { stablePresetVisualToneClass } from '../utils/visualTone'
import AccountPlanBadge from './AccountPlanBadge.vue'
import AccountSecondaryText from './AccountSecondaryText.vue'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]
type AccountIdentity = Pick<AccountRow, 'id' | 'email' | 'planType' | 'planTypeDisplay'>
  & Partial<Pick<AccountRow, 'customName' | 'name' | 'daybreak'>>
  & Partial<Pick<AccountRow, 'provider' | 'authenticationKind' | 'platformIcon'>>
  & Partial<Pick<AccountRow, 'accountId'>>
  & Partial<Pick<AccountRow, 'qualityMonitoring'>>
  & Partial<Pick<AccountRow, 'enabled' | 'status' | 'errorReason'>>

const props = withDefaults(
  defineProps<{
    account: AccountIdentity
    hasTotp?: boolean
    mobile?: boolean
    showAvatar?: boolean
    size?: 'md' | 'lg'
    scheduleDuty?: AccountRow['scheduleDuty']
    showPlan?: boolean
    titleMode?: 'local-part' | 'email'
    metaPosition?: 'title' | 'secondary'
    metaSize?: 'xs' | 'sm'
  }>(),
  {
    size: 'md',
    hasTotp: false,
    showAvatar: true,
    showPlan: false,
    titleMode: 'local-part',
    metaPosition: 'title',
    metaSize: 'sm',
  },
)

const tierLabel = computed(() => props.account.daybreak?.map(tier => t(`accounts.daybreak.${tier}`)).join(', '))
const dutyLabel = computed(() => props.scheduleDuty ? t(`accounts.schedule.duty.${props.scheduleDuty}`) : '')
const emailText = computed(() => {
  const email = props.account.email?.trim()
  if (email)
    return email
  return accountIdentityLabel({ ...props.account, customName: null }) || '未命名账号'
})

const customName = computed(() => props.account.customName?.trim() || null)
const displayTitle = computed(() => customName.value
  ?? (props.titleMode === 'email' ? emailText.value : emailText.value.split('@')[0]))

const secondaryText = computed(() =>
  props.titleMode === 'email' && !customName.value ? null : emailText.value,
)

const avatarSizeClass = computed(() =>
  props.mobile ? 'size-6 text-cp-sm' : props.size === 'lg' ? 'size-10 text-cp-xl' : 'size-9 text-cp',
)

const secondaryClass = computed(() =>
  props.size === 'lg'
    ? 'mt-1 text-cp-sm text-cp-text-secondary'
    : 'mt-0.5 font-mono text-cp-xs text-cp-text-quaternary',
)

const metaGapClass = computed(() => props.metaSize === 'xs' ? 'gap-1' : 'gap-1.5')

const avatarToneClass = computed(() => {
  const identity = props.account.id || props.account.email || displayTitle.value
  return `border-transparent ${stablePresetVisualToneClass(identity)}`
})
</script>

<template>
  <div :class="mobile ? 'grid min-w-0 grid-cols-[24px_minmax(0,1fr)_auto] items-center gap-x-1.5 gap-y-1' : 'flex min-w-0 items-center gap-3'">
    <div v-if="mobile" class="col-start-1 row-start-1 flex min-h-8 items-center [&>label]:min-h-8 [&>label]:min-w-6">
      <slot name="selection" />
    </div>
    <span v-if="showAvatar" class="relative inline-flex shrink-0" :class="mobile ? 'col-start-1 row-start-3' : undefined">
      <span
        data-account-avatar
        data-swipe-select-handle
        class="inline-flex items-center justify-center rounded-lg border-2"
        :class="[avatarSizeClass, avatarToneClass]"
        :aria-label="displayTitle"
        role="img"
      >
        <ProviderIconGroup
          v-if="account.provider"
          :provider="account.provider" :platform-icon="account.platformIcon"
          size="md"
        />
        <span v-else class="font-extrabold">{{ displayTitle.slice(0, 1).toUpperCase() }}</span>
      </span>
      <BasePopover v-if="scheduleDuty" class="absolute! -right-0.5 -bottom-0.5 rounded-full bg-cp-bg-container" trigger="hover-click" placement="top" role="tooltip" :hover-delay="180">
        <template #trigger="{ id, open }">
          <BaseIconButton variant="link" size="sm" class="size-4! rounded-full!" :label="dutyLabel" :aria-expanded="open" :aria-describedby="open ? id : undefined">
            <component :is="scheduleDuty === 'onDuty' ? Sun : Moon" class="size-3" :class="scheduleDuty === 'onDuty' ? 'text-cp-orange-on-container' : 'text-cp-purple-on-container'" aria-hidden="true" />
          </BaseIconButton>
        </template>
        <div class="px-3 py-2 text-cp-xs text-cp-text">{{ dutyLabel }}</div>
      </BasePopover>
      <span
        v-if="hasTotp"
        data-account-totp-mark
        data-swipe-select-handle
        class="absolute -left-1 -top-1 z-10 inline-flex size-4 items-center justify-center rounded-full border-2 border-cp-bg-container bg-cp-primary text-white shadow-sm"
        title="已配置 2FA，可用于失效重登"
        aria-label="已配置 2FA，可用于失效重登"
        role="img"
      >
        <KeyRound class="size-2.5" :stroke-width="2.5" />
      </span>
    </span>
    <div class="min-w-0 flex-1" :class="{ contents: mobile }" data-swipe-select-ignore>
      <div class="flex min-w-0 items-center gap-x-2 gap-y-1" :class="{ 'col-start-2 row-start-1 min-h-8': mobile, 'max-sm:flex-wrap': showPlan }">
        <slot name="title" :title="displayTitle">
          <span data-overflow-tooltip class="min-w-0 truncate text-cp font-heavy text-cp-text">
            {{ displayTitle }}
          </span>
        </slot>
        <BasePopover v-if="account.daybreak?.length" class="shrink-0" trigger="hover-click" placement="top" role="tooltip" :hover-delay="180">
          <template #trigger="{ id, open }">
            <button type="button" class="flex min-h-6 items-center" :aria-label="tierLabel" :aria-expanded="open" :aria-describedby="open ? id : undefined">
              <DaybreakFlags :tiers="account.daybreak" />
            </button>
          </template>
          <DaybreakFlags class="max-w-[min(24rem,calc(100vw-2rem))] px-3 py-2" :tiers="account.daybreak" explain />
        </BasePopover>
        <span
          v-if="metaPosition === 'title' && (showPlan || $slots.meta)"
          class="inline-flex max-w-full shrink-0 items-center justify-end"
          :class="metaGapClass"
        >
          <slot name="meta" />
          <AccountPlanBadge v-if="showPlan" :authentication-kind="account.authenticationKind" :plan-type="account.planType" :plan-type-display="account.planTypeDisplay" :size="metaSize" wrap />
        </span>
      </div>
      <div v-if="mobile" class="col-start-3 row-start-1">
        <slot name="actions" />
      </div>
      <div
        v-if="metaPosition === 'secondary' && (showPlan || $slots.meta)"
        class="mt-0.5 inline-flex min-w-0 items-center"
        :class="metaGapClass"
      >
        <slot name="meta" />
        <AccountPlanBadge v-if="showPlan" :authentication-kind="account.authenticationKind" :plan-type="account.planType" :plan-type-display="account.planTypeDisplay" :size="metaSize" />
      </div>
      <slot v-if="$slots.secondary" name="secondary" :title="displayTitle" />
      <div v-else-if="secondaryText && (customName || metaPosition !== 'secondary' || (!showPlan && !$slots.meta))" :class="mobile ? 'col-span-3 col-start-1 row-start-2 min-w-0 break-all text-xs leading-4 text-cp-text-secondary' : ['truncate font-emphasis', secondaryClass]">
        <span v-if="mobile">{{ secondaryText }}</span>
        <AccountSecondaryText v-else :text="secondaryText" label="邮箱" />
      </div>
      <div v-if="mobile" data-account-mobile-meta class="col-span-2 col-start-2 row-start-3 flex min-h-7 min-w-0 items-center gap-1.5">
        <slot name="status">
          <AccountQualityMonitorBadge v-if="account.qualityMonitoring" :account-id="account.id" :monitor="account.qualityMonitoring" class="mt-0!" />
        </slot>
      </div>
      <div v-if="account.qualityMonitoring && !mobile">
        <AccountQualityMonitorBadge :account-id="account.id" :monitor="account.qualityMonitoring" />
      </div>
    </div>
  </div>
</template>
