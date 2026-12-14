import type { AccountPurchaseCost, AccountPurchaseUpdate } from '@/api/modules/accounts'

export function chinaToday(now = new Date()): string {
  return new Date(now.getTime() + 8 * 3600 * 1000).toISOString().slice(0, 10)
}

function priceInput(input: string, label: string) {
  const value = input.trim()
  if (value && !/^\d{1,10}(?:\.\d{1,10})?$/.test(value))
    throw new Error(`${label}必须为非负金额，最多10位整数和10位小数`)
  return value || null
}

// undefined keeps the saved value, while an explicitly blank edit clears it.
export function purchaseCostPatch(amount: string | undefined, date: string, salePrice?: string): AccountPurchaseUpdate {
  const parsed = date ? new Date(`${date}T00:00:00Z`) : null
  if (date && (!/^\d{4}-\d{2}-\d{2}$/.test(date) || date < '2000-01-01' || date > chinaToday()
    || !parsed || Number.isNaN(parsed.getTime()) || parsed.toISOString().slice(0, 10) !== date)) {
    throw new Error('请选择2000年起至今天之间的有效起算日期')
  }
  return {
    ...(amount !== undefined ? { amountCny: priceInput(amount, '月成本') } : {}),
    ...(salePrice !== undefined ? { salePriceCnyPerUsd: priceInput(salePrice, '售价') } : {}),
    ...(date ? { cycleStart: date } : {}),
  }
}

// Intl supports decimal strings, although the project's TS lib only declares number/bigint.
const formatPrice = new Intl.NumberFormat('zh-CN', {
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
}).format as (value: string | number | bigint) => string

function displayAmount(value?: string | null): string {
  if (!value || !/^-?\d+(?:\.\d+)?$/.test(value))
    return '—'
  // Pass a decimal string directly so large amounts keep their cents.
  return formatPrice(value)
}

export function purchaseCostLabel(cost?: AccountPurchaseCost | null): string {
  if (cost?.amountCny == null || cost.breakevenCnyPerUsd?.startsWith('-'))
    return '—'
  return displayAmount(cost.breakevenCnyPerUsd)
}

export function purchaseProfitLabel(cost?: AccountPurchaseCost | null): string {
  if (cost?.salePriceCnyPerUsd == null || cost.amountCny == null || cost.breakevenCnyPerUsd == null)
    return '—'
  return displayAmount(cost.profitCny)
}

export function purchaseCostTitle(cost?: AccountPurchaseCost | null): string {
  if (!cost)
    return '尚无可关联的成本身份'
  const parts = [
    `每账号月成本：${cost.amountCny === null ? '未设置' : `${trimAmount(cost.amountCny)} 元`}`,
    `每账号售价：${cost.salePriceCnyPerUsd == null ? '未设置' : `${trimAmount(cost.salePriceCnyPerUsd)} 元／美元额度`}`,
    `本期累计消费：${trimAmount(cost.usageUsd)} 美元`,
    `保本价：${cost.breakevenCnyPerUsd == null ? '—' : `${trimAmount(cost.breakevenCnyPerUsd)} 元／美元额度`}`,
    ...(cost.periodStart && cost.periodEnd ? [`周期：${cost.periodStart} 至 ${cost.periodEnd}（不含结束日，上海时间）`] : []),
    '保本价 = 本期人民币成本 ÷ 本期美元消费，不换汇',
    '利润（元）= 本期累计消费 ×（售价 − 保本价）',
  ]
  if (!cost.historyComplete)
    parts.push('历史记录不完整，仅统计可核实消费')
  return parts.join('\n')
}

export function trimAmount(value: string): string {
  return value.includes('.') ? value.replace(/0+$/, '').replace(/\.$/, '') : value
}
