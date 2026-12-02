<script setup lang="ts">
import type { GoogleProfileSummary } from '@/api/modules/google-profiles'
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { deleteGoogleProfile, getGoogleProfiles, importGoogleProfiles } from '@/api/modules/google-profiles'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseTextarea from '@/components/base/BaseTextarea.vue'
import { toast } from '@/components/base/BaseToast'
import { errorMessage } from '@/utils/async'
import GoogleProfileCredentials from './GoogleProfileCredentials.vue'

const emit = defineEmits<{ authorize: [profile: Pick<GoogleProfileSummary, 'id' | 'email'>] }>()
const open = defineModel<boolean>({ default: false })
const items = shallowRef<GoogleProfileSummary[]>([])
const query = ref('')
const page = ref(1)
const importOpen = ref(false)
const text = ref('')
const replaceExisting = ref(false)
const loading = ref(false)
const saving = ref(false)
const detailBusy = ref(false)
const failure = ref('')
const selected = shallowRef<GoogleProfileSummary | null>(null)
const deleting = shallowRef<GoogleProfileSummary | null>(null)
const deleteOpen = ref(false)
const busy = computed(() => saving.value || detailBusy.value)
const filtered = computed(() => items.value.filter(item => `${item.email}\n${item.notes}`.toLowerCase().includes(query.value.trim().toLowerCase())))
const pages = computed(() => Math.max(1, Math.ceil(filtered.value.length / 50)))
const visible = computed(() => filtered.value.slice((page.value - 1) * 50, page.value * 50))
let controller: AbortController | undefined
let loadGeneration = 0
let pendingAuthorization: Pick<GoogleProfileSummary, 'id' | 'email'> | undefined

function current(active: AbortController | undefined) {
  return active && active === controller && !active.signal.aborted && open.value
}
async function reload() {
  const active = controller
  if (!current(active))
    return
  const generation = ++loadGeneration
  loading.value = true
  failure.value = ''
  try {
    const result = await getGoogleProfiles({ signal: active?.signal, silent: true })
    if (!current(active) || generation !== loadGeneration)
      return
    items.value = result
    page.value = Math.min(page.value, pages.value)
    if (selected.value)
      selected.value = result.find(item => item.id === selected.value?.id) ?? null
  }
  catch (error) {
    if (current(active) && generation === loadGeneration)
      failure.value = errorMessage(error, '账号资料读取失败')
  }
  finally {
    if (current(active) && generation === loadGeneration)
      loading.value = false
  }
}
async function importProfiles() {
  const active = controller
  if (!current(active) || busy.value || !text.value.trim())
    return
  saving.value = true
  failure.value = ''
  try {
    const result = await importGoogleProfiles(text.value, replaceExisting.value, { signal: active?.signal, silent: true })
    if (!current(active))
      return
    text.value = ''
    importOpen.value = false
    selected.value = null
    toast.success(`新增 ${result.imported} 条，更新 ${result.replaced} 条，跳过 ${result.skipped} 条`)
    await reload()
  }
  catch (error) {
    if (current(active))
      failure.value = errorMessage(error, '资料导入失败')
  }
  finally {
    if (current(active))
      saving.value = false
  }
}
async function remove() {
  const active = controller
  const item = deleting.value
  if (!current(active) || !item || busy.value)
    return
  saving.value = true
  failure.value = ''
  try {
    await deleteGoogleProfile(item.id, item.revision, { signal: active?.signal, silent: true })
    if (!current(active))
      return
    if (selected.value?.id === item.id)
      selected.value = null
    deleteOpen.value = false
    await reload()
    toast.success('账号资料已删除')
  }
  catch (error) {
    if (current(active)) {
      deleteOpen.value = false
      failure.value = errorMessage(error, '删除失败，请刷新后重试')
    }
  }
  finally {
    if (current(active))
      saving.value = false
  }
}
function authorize(item: GoogleProfileSummary) {
  pendingAuthorization = { id: item.id, email: item.email }
  open.value = false
}
function clear() {
  items.value = []
  query.value = ''
  page.value = 1
  text.value = ''
  replaceExisting.value = false
  importOpen.value = false
  selected.value = null
  deleting.value = null
  deleteOpen.value = false
  failure.value = ''
  detailBusy.value = false
  saving.value = false
}
function afterLeave() {
  if (open.value)
    return
  const target = pendingAuthorization
  pendingAuthorization = undefined
  clear()
  if (target)
    emit('authorize', target)
}
watch(query, () => {
  page.value = 1
})
watch(open, (value) => {
  controller?.abort()
  ++loadGeneration
  if (value) {
    pendingAuthorization = undefined
    clear()
    controller = new AbortController()
    void reload()
  }
}, { immediate: true, flush: 'sync' })
onBeforeUnmount(() => {
  controller?.abort()
  clear()
  pendingAuthorization = undefined
})
</script>

<template>
  <BaseModal v-model="open" title="Google 账号资料" description="管理登录资料和 2FA 验证码，完成 OAuth 授权后才能进入号池" size="lg" :dismissible="!busy" @after-leave="afterLeave">
    <div class="grid gap-4">
      <div class="flex flex-wrap gap-2">
        <BaseButton size="sm" :disabled="busy" @click="importOpen = !importOpen">
          导入资料
        </BaseButton>
        <BaseButton size="sm" :disabled="busy || loading" @click="reload">
          刷新列表
        </BaseButton>
      </div>
      <div v-if="importOpen" class="grid gap-3 rounded-cp border border-cp-border-secondary p-3">
        <BaseTextarea v-model="text" aria-label="Google 账号资料内容" placeholder="每行：邮箱----密码----2FA 密钥" :rows="4" autocomplete="off" :spellcheck="false" :disabled="busy" />
        <p class="text-cp-xs text-cp-text-secondary">
          每次最多 500 条；仅保存资料，不会自动登录 Google
        </p>
        <BaseCheckbox v-model="replaceExisting" label="更新已有同邮箱资料" show-label :disabled="busy" />
        <BaseButton size="sm" variant="primary" :loading="saving" :disabled="busy || !text.trim()" @click="importProfiles">
          保存导入资料
        </BaseButton>
      </div>
      <p v-if="failure" role="alert" class="text-cp-error">
        {{ failure }}
      </p>
      <template v-if="selected">
        <div class="flex flex-wrap items-center gap-2">
          <BaseButton size="sm" :disabled="busy" @click="selected = null">
            返回列表
          </BaseButton>
          <BaseButton size="sm" variant="primary" :disabled="busy" @click="authorize(selected)">
            去 OAuth 授权
          </BaseButton>
        </div>
        <GoogleProfileCredentials :key="selected.id" :profile-id="selected.id" :active="open" editable @busy="detailBusy = $event" @changed="reload" />
      </template>
      <template v-else>
        <BaseInput v-model="query" aria-label="搜索 Google 账号资料" placeholder="搜索邮箱或备注" />
        <p v-if="loading" role="status" class="text-cp-text-secondary">
          正在读取
        </p>
        <p v-else-if="!filtered.length" class="text-cp-text-secondary">
          暂无匹配的账号资料
        </p>
        <div v-for="item in visible" :key="item.id" class="grid gap-3 rounded-cp border border-cp-border-secondary p-3 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-center">
          <div class="min-w-0">
            <p class="break-all text-cp-sm">
              {{ item.email }}
            </p>
            <p class="text-cp-xs text-cp-text-secondary">
              {{ item.inPool ? '号池已有同邮箱账号' : '待 OAuth 授权' }}
            </p>
            <p v-if="item.notes" class="whitespace-pre-wrap break-all text-cp-xs text-cp-text-secondary">
              {{ item.notes }}
            </p>
          </div>
          <div class="flex flex-wrap gap-2">
            <BaseButton size="sm" :disabled="busy" @click="selected = item">
              查看资料
            </BaseButton>
            <BaseButton size="sm" :disabled="busy" @click="authorize(item)">
              授权
            </BaseButton>
            <BaseButton size="sm" variant="destructive" :disabled="busy" @click="deleting = item; deleteOpen = true">
              删除
            </BaseButton>
          </div>
        </div>
        <div v-if="pages > 1" class="flex items-center justify-end gap-3">
          <BaseButton size="sm" :disabled="page <= 1" @click="page--">
            上一页
          </BaseButton>
          <span class="text-cp-xs">{{ page }} / {{ pages }}</span>
          <BaseButton size="sm" :disabled="page >= pages" @click="page++">
            下一页
          </BaseButton>
        </div>
      </template>
    </div>
  </BaseModal>
  <BaseConfirmModal v-model="deleteOpen" title="删除 Google 账号资料" destructive :loading="saving" @confirm="remove" @after-leave="!deleteOpen && (deleting = null)">
    <p class="mb-2 break-all">
      {{ deleting?.email }}
    </p>
    <p>只删除此处保存的密码和 2FA 资料，保留号池账号</p>
  </BaseConfirmModal>
</template>
