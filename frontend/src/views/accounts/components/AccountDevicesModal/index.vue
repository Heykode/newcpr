<script setup lang="ts">
import type { AccountRow } from '../../constants'
import { LogOut, MonitorSmartphone, RefreshCw } from '@lucide/vue'
import { computed, toRef } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseEmpty from '@/components/base/BaseEmpty.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSkeleton from '@/components/base/BaseSkeleton.vue'
import BaseTag from '@/components/base/BaseTag.vue'
import { t } from '@/i18n'
import AccountIdentityCell from '../AccountIdentityCell.vue'
import { useAccountDevices } from './useAccountDevices'

const props = defineProps<{ account: AccountRow }>()
const open = defineModel<boolean>({ required: true })
const { devices, loading, queryError, actionError, busy, confirmAll, load, signOut } = useAccountDevices(toRef(() => props.account.id), open)
const disabled = computed(() => busy.value || loading.value)
</script>

<template>
  <BaseModal
    v-model="open" :title="t('accounts.devices.title')" size="lg" :dismissible="!busy"
  >
    <div class="flex min-w-0 flex-col gap-4">
      <AccountIdentityCell :account="account" :schedule-duty="account.scheduleDuty" show-plan />
      <div v-if="loading && !devices" role="status" :aria-label="t('accounts.devices.loading')" aria-busy="true" class="grid gap-3">
        <BaseSkeleton v-for="index in 3" :key="index" class="h-24 w-full rounded-cp-lg" />
      </div>
      <p v-else-if="actionError" role="alert" class="m-0 whitespace-pre-line wrap-anywhere text-cp-sm text-cp-error">
        {{ actionError }}
      </p>
      <BaseEmpty
        v-else-if="queryError || !devices?.devices.length" role="status" surface="none"
        :title="queryError ? t('accounts.devices.queryFailed') : t('accounts.devices.empty')"
      />
      <ul v-else-if="devices" class="m-0 grid list-none gap-3 p-0" :aria-label="t('accounts.devices.title')">
        <li v-for="device in devices.devices" :key="device.id" class="flex min-w-0 items-start gap-3 rounded-cp-lg bg-cp-fill-alter p-4">
          <MonitorSmartphone class="mt-0.5 size-5 shrink-0 text-cp-text-secondary" aria-hidden="true" />
          <div class="min-w-0 flex-1">
            <div class="flex flex-wrap items-center gap-2">
              <span class="wrap-anywhere font-emphasis text-cp-text">{{ device.name || t('accounts.devices.unknown') }}</span>
              <BaseTag v-if="device.current" type="primary" size="sm">
                {{ t('accounts.devices.current') }}
              </BaseTag>
              <BaseTag v-else-if="device.credentialSession" type="primary" size="sm">
                {{ t('accounts.devices.credentialSession') }}
              </BaseTag>
              <BaseTag v-if="device.trusted" type="success" size="sm">
                {{ t('accounts.devices.trusted') }}
              </BaseTag>
            </div>
            <p v-if="device.platform || device.apps.length" class="mb-0 mt-1 wrap-anywhere text-cp-sm text-cp-text-secondary">
              {{ [device.platform, ...device.apps].filter(Boolean).join(' · ') }}
            </p>
            <p v-if="device.location" class="mb-0 mt-1 wrap-anywhere text-cp-sm text-cp-text-secondary">
              {{ device.location }}
            </p>
            <p v-if="device.signedInAtDisplay" class="mb-0 mt-1 text-cp-xs text-cp-text-tertiary">
              {{ t('accounts.devices.signedIn', { time: device.signedInAtDisplay }) }}
            </p>
          </div>
          <BaseIconButton
            variant="destructive" class="shrink-0" :disabled="disabled || !device.canSignOut"
            :label="t('accounts.devices.signOut')"
            :aria-description="device.canSignOut ? undefined : t('accounts.devices.currentProtected')"
            @click="signOut({ scope: 'one', deviceId: device.id })"
          >
            <LogOut class="size-4" />
          </BaseIconButton>
        </li>
      </ul>
    </div>
    <template #footer>
      <div class="flex w-full flex-wrap items-center justify-end gap-2">
        <span v-if="devices" class="mr-auto text-cp-xs text-cp-text-tertiary">
          {{ t('accounts.devices.checked', { time: devices.checkedAtDisplay }) }}
        </span>
        <BaseButton :disabled="disabled" :aria-busy="loading" @click="load">
          <template #icon>
            <RefreshCw class="size-4" :class="loading ? 'animate-spin motion-reduce:animate-none' : undefined" />
          </template>
          {{ t('common.actions.refresh') }}
        </BaseButton>
        <BaseButton v-if="devices" variant="destructive" :disabled="disabled" @click="confirmAll = true">
          {{ t('accounts.devices.signOutAll') }}
        </BaseButton>
      </div>
    </template>
  </BaseModal>
  <BaseConfirmModal
    v-model="confirmAll" :title="t('accounts.devices.confirmAllTitle')" :description="t('accounts.devices.confirmAll')"
    :confirm-text="t('accounts.devices.signOutAll')" destructive @confirm="signOut({ scope: 'all', confirmed: true })"
  >
    <AccountIdentityCell :account="account" show-plan class="rounded-cp bg-cp-fill-quaternary p-2 sm:p-3" />
  </BaseConfirmModal>
</template>
