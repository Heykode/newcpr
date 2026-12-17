const flags = import.meta.glob<string>('/node_modules/circle-flags/flags/??.svg', { eager: true, import: 'default', query: '?url&no-inline' })

export function countryFlagUrl(code: string): string | undefined {
  return /^[A-Z]{2}$/u.test(code)
    ? flags[`/node_modules/circle-flags/flags/${code.toLowerCase()}.svg`]
    : undefined
}
