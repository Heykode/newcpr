<script setup lang="ts">
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import HelpPopover from '@/components/HelpPopover.vue'
import { chinaToday } from '../utils/purchaseCost'

defineProps<{ disabled?: boolean, batch?: boolean, importing?: boolean }>()
const amount = defineModel<string>('amount', { default: '' })
const salePrice = defineModel<string>('salePrice', { default: '' })
const cycleStart = defineModel<string>('cycleStart', { default: '' })
const apply = defineModel<boolean>('apply', { default: false })
const applySalePrice = defineModel<boolean>('applySalePrice', { default: false })
</script>

<template>
  <fieldset class="@container m-0 min-w-0 border-0 p-0">
    <legend class="sr-only">
      账号成本与售价
    </legend>
    <div class="grid grid-cols-2 gap-2 @min-[33rem]:grid-cols-[1fr_1fr_15rem] @min-[33rem]:gap-3">
      <div class="flex min-w-0 items-center gap-1.5">
        <BaseCheckbox v-if="batch" v-model="apply" label="修改所选账号成本" :disabled="disabled" />
        <BaseFormItem label="成本" label-position="left" label-width="max-content" class="flex-1 gap-x-1.5!">
          <BaseInput v-model="amount" aria-label="每账号月成本" inputmode="decimal" placeholder="元/月" :disabled="disabled || (batch && !apply)" />
        </BaseFormItem>
      </div>
      <div class="flex min-w-0 items-center gap-1.5">
        <BaseCheckbox v-if="batch" v-model="applySalePrice" label="修改所选账号售价" :disabled="disabled" />
        <BaseFormItem label="售价" label-position="left" label-width="max-content" class="flex-1 gap-x-1.5!">
          <BaseInput v-model="salePrice" aria-label="每账号售价" inputmode="decimal" placeholder="元/美元" :disabled="disabled || (batch && !applySalePrice)" />
        </BaseFormItem>
      </div>
      <div class="col-span-2 flex min-w-0 items-center gap-2 @min-[33rem]:col-span-1">
        <BaseFormItem label="起算日" label-position="left" label-width="max-content" class="flex-1 gap-x-1.5!">
          <BaseInput v-model="cycleStart" aria-label="续费起算日" type="date" min="2000-01-01" :max="chinaToday()" :disabled="disabled || (batch && !apply)" />
        </BaseFormItem>
        <HelpPopover label="成本与售价说明">
          <div>成本：每个账号的月成本（元）</div>
          <div>售价：每美元额度的售价（元），仅用于计算本期利润</div>
          <div>{{ importing ? '价格留空保留原值' : batch ? '只修改勾选项，勾选后留空会清除该价格' : '留空并保存可清除对应价格' }}</div>
          <div>起算日留空沿用原周期，首次设置月成本默认为今天</div>
        </HelpPopover>
      </div>
    </div>
  </fieldset>
</template>
