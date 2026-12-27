import { t } from '@/i18n'

export interface AccountSchedulingValues {
  concurrencyLimit: number | null
  rpmLimit: number | null
  weight: number
}

const MAX_ACCOUNT_CONCURRENCY = 4_294_967_295

type AccountSchedulingParseResult
  = | { valid: true, values: AccountSchedulingValues }
    | { valid: false, message: string }

export function parseAccountSchedulingForm(
  concurrencyLimit: string,
  weight: string,
  rpmLimit = '',
): AccountSchedulingParseResult {
  const result = parseTemplateSchedulingForm(concurrencyLimit, weight, rpmLimit)
  if (!result.valid)
    return result
  if (result.values.weight === null)
    return { valid: false, message: t('accounts.scheduling.weightMustBeIntegerFromTo') }
  return { valid: true, values: { ...result.values, weight: result.values.weight } }
}

export function parseTemplateSchedulingForm(concurrencyLimit: string, weight: string, rpmLimit = '') {
  const parsedRpm = rpmLimit.trim() === '' ? null : Number(rpmLimit)
  if (parsedRpm !== null && (!Number.isSafeInteger(parsedRpm) || parsedRpm < 0 || parsedRpm > MAX_ACCOUNT_CONCURRENCY))
    return { valid: false, message: t('accounts.scheduling.invalidRpm', { value: MAX_ACCOUNT_CONCURRENCY }) } as const

  const limitText = concurrencyLimit.trim()
  const parsedLimit = limitText === '' ? null : Number(limitText)
  if (
    parsedLimit !== null
    && (!Number.isSafeInteger(parsedLimit)
      || parsedLimit < 1
      || parsedLimit > MAX_ACCOUNT_CONCURRENCY)
  ) {
    return { valid: false, message: t('accounts.scheduling.invalidConcurrency', { value: MAX_ACCOUNT_CONCURRENCY }) } as const
  }

  const parsedWeight = weight.trim() === '' ? null : Number(weight)
  if (parsedWeight !== null && (!Number.isSafeInteger(parsedWeight) || parsedWeight < 1 || parsedWeight > 100)) {
    return { valid: false, message: t('accounts.scheduling.weightMustBeIntegerFromTo') } as const
  }

  return {
    valid: true,
    values: {
      concurrencyLimit: parsedLimit,
      rpmLimit: parsedRpm,
      weight: parsedWeight,
    },
  } as const
}

export function concurrencyLimitInput(value: number | null) {
  return value === null ? '' : String(value)
}
