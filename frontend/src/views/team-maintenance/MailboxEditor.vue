<script setup lang="ts">
import type { Mailbox } from '@/api/modules/team-desk'
import { ref, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { toast } from '@/components/base/BaseToast'
import { errorMessage } from '@/utils/async'

const props = defineProps<{ mailbox?: Mailbox }>()
const emit = defineEmits<{ saved: [] }>()
const open = defineModel<boolean>({ required: true })
const alias = ref('')
const kind = ref('imap')
const host = ref('')
const user = ref('')
const secret = ref('')
const busy = ref(false)
watch(open, (value) => {
  secret.value = ''
  if (!value)
    return
  alias.value = props.mailbox?.mailbox ?? ''
  kind.value = props.mailbox?.kind ?? 'imap'
  host.value = props.mailbox?.host ?? ''
  user.value = props.mailbox?.user ?? ''
})
async function save() {
  if (busy.value)
    return
  busy.value = true
  try {
    await teamDesk('save_mailbox', { mailbox: alias.value.trim().toLowerCase(), revision: props.mailbox?.revision ?? 0, settings: kind.value === 'pickup' ? { pickup_url: secret.value.trim() } : { host: host.value.trim(), user: user.value.trim(), password: secret.value } })
    open.value = false
    secret.value = ''
    emit('saved')
  }
  catch (e) { toast.error(errorMessage(e)) }
  finally { busy.value = false }
}
</script>

<template>
  <BaseModal v-model="open" :title="mailbox ? '修改收件配置' : '添加收件邮箱'">
    <form class="space-y-4" @submit.prevent="save">
      <BaseFormItem label="账号邮箱">
        <BaseInput v-model="alias" type="email" :disabled="busy || !!mailbox" required />
      </BaseFormItem>
      <BaseFormItem label="收件方式">
        <BaseSelect v-model="kind" :disabled="busy" :options="[{ value: 'imap', label: 'IMAP 邮箱' }, { value: 'pickup', label: '自有取件链接' }]" />
      </BaseFormItem>
      <template v-if="kind === 'imap'">
        <BaseFormItem label="IMAP 服务器">
          <BaseInput v-model="host" :disabled="busy" required />
        </BaseFormItem>
        <BaseFormItem label="邮箱登录名">
          <BaseInput v-model="user" :disabled="busy" required />
        </BaseFormItem>
      </template>
      <BaseFormItem :label="kind === 'imap' ? '邮箱密码或授权码' : '取件链接'">
        <BaseInput v-model="secret" type="password" autocomplete="new-password" :disabled="busy" required />
      </BaseFormItem>
      <div class="flex justify-end gap-2">
        <BaseButton variant="secondary" :disabled="busy" @click="open = false">
          取消
        </BaseButton><BaseButton type="submit" :loading="busy">
          保存
        </BaseButton>
      </div>
    </form>
  </BaseModal>
</template>
