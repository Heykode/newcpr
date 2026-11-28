import type { ApiKeyValidity } from '@/api'

/** datetime-local uses the browser's time zone; the wire always carries an offset. */
export function localDateTime(value: string | Date | null | undefined): string {
  if (!value)
    return ''
  const date = new Date(value)
  if (!Number.isFinite(date.getTime()))
    return ''
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
}

interface ValidityInput {
  startsAt: string
  expiresAt: string
  originalValidity?: ApiKeyValidity
}

function wireBoundary(input: string, original?: string | null) {
  if (!input)
    return null
  // datetime-local may omit zero seconds. Keep the offset and fractional seconds
  // of an unchanged boundary, including the second occurrence of a repeated hour.
  const local = input.length === 16 ? `${input}:00` : input
  if (original && local === localDateTime(original))
    return original
  const date = new Date(local)
  return localDateTime(date) === local ? date.toISOString() : null
}

export function toValidity(value: ValidityInput): ApiKeyValidity {
  return {
    startsAt: wireBoundary(value.startsAt, value.originalValidity?.startsAt),
    expiresAt: wireBoundary(value.expiresAt, value.originalValidity?.expiresAt),
  }
}

export function validityPatch(value: ValidityInput) {
  const validity = toValidity(value)
  const original = value.originalValidity
  return original && validity.startsAt === original.startsAt && validity.expiresAt === original.expiresAt ? {} : { validity }
}

export function isOrderedRange(start: string, end: string) {
  const ms = Date.parse(end) - Date.parse(start)
  if (ms !== 0)
    return ms > 0
  // Date.parse truncates to milliseconds; the wire can carry finer precision.
  const fraction = (value: string) => (value.match(/\.(\d+)/)?.[1] ?? '').padEnd(9, '0')
  return fraction(start) < fraction(end)
}

export function nextDays(days: number, now = new Date()) {
  const start = new Date(now)
  start.setHours(0, 0, 0, 0)
  const end = new Date(start)
  end.setDate(start.getDate() + days)
  return { startsAt: localDateTime(start), expiresAt: localDateTime(end) }
}
