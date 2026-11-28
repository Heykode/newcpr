import type { BuiltinProvider } from '@/providers/catalog'
import { buildCodexConfigFiles } from './codexConfig.ts'

export const clientPresets = {
  openai: { app: 'codex', model: 'gpt-6-luna', label: 'Codex' },
  xai: { app: 'grokbuild', model: 'grok-4.7', label: 'Grok Build' },
  antigravity: { app: 'agy', model: 'Gemini 4 Neon (High)', label: 'Antigravity' },
} satisfies Record<BuiltinProvider, { app: string, model: string, label: string }>

export function buildClientConfig(input: {
  provider: BuiltinProvider
  root: string
  apiKey: string
  windows: boolean
  websocketEnabled: boolean
}) {
  const root = input.root.replace(/\/+$/, '')
  const path = (relative: string) => input.windows ? `%USERPROFILE%\\${relative.replaceAll('/', '\\')}` : `~/${relative}`
  if (input.provider === 'openai') {
    const config = buildCodexConfigFiles({ apiKey: input.apiKey, baseUrl: `${root}/v1`, websocketEnabled: input.websocketEnabled })
    return [
      { path: path('.codex/config.toml'), content: config.configToml },
      { path: path('.codex/auth.json'), content: config.authJson },
    ]
  }
  if (input.provider === 'xai') {
    return [{
      path: path('.grok/config.toml'),
      content: `[models]
default = "cpr"

[model.cpr]
model = ${JSON.stringify(clientPresets.xai.model)}
base_url = ${JSON.stringify(`${root}/v1`)}
api_key = ${JSON.stringify(input.apiKey)}
api_backend = "responses"`,
    }]
  }
  return [{
    path: path('.gemini/config/config.json'),
    content: JSON.stringify({ gateway: { enabled: true, url: root, wireProtocol: 'genai', apiKey: input.apiKey } }, null, 2),
  }]
}
