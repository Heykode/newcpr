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

export function toValidity(value: { startsAt: string, expiresAt: string }): ApiKeyValidity {
  return {
    startsAt: value.startsAt ? new Date(value.startsAt).toISOString() : null,
    expiresAt: value.expiresAt ? new Date(value.expiresAt).toISOString() : null,
  }
}

export function nextDays(days: number, now = new Date()) {
  const start = new Date(now)
  start.setHours(0, 0, 0, 0)
  const end = new Date(start)
  end.setDate(start.getDate() + days)
  return { startsAt: localDateTime(start), expiresAt: localDateTime(end) }
}
