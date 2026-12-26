import { executionPreferenceKey } from '../api/environmentView'
import { providerModelCandidates, type ProviderModelCatalogSource } from './modelCatalog'
/**
 * 记住用户在顶栏最后一次选的聊天模型，作为新会话/空会话草稿。
 * 以聊天界面的选择为准，不再单独设「Chat 默认模型」。仅前端偏好，存 localStorage。
 */

export const LAST_MODEL_KEY = 'kivio.chat.lastModel'

export type ChatModelBinding = {
  providerId: string
  model: string
  connectionId?: string | null
}

export function loadLastModel(): ChatModelBinding | null {
  try {
    if (typeof window === 'undefined') return null
    const raw = window.localStorage.getItem(executionPreferenceKey(LAST_MODEL_KEY))
    if (!raw) return null
    const value = JSON.parse(raw) as Partial<ChatModelBinding>
    if (
      value
      && typeof value.providerId === 'string'
      && typeof value.model === 'string'
      && value.providerId
    ) {
      const connectionId = typeof value.connectionId === 'string' && value.connectionId ? value.connectionId : undefined
      return { providerId: value.providerId, model: value.model, ...(connectionId ? { connectionId } : {}) }
    }
  } catch {
    /* ignore */
  }
  return null
}

export function saveLastModel(providerId: string, model: string, connectionId?: string | null): void {
  try {
    if (typeof window === 'undefined' || !providerId) return
    window.localStorage.setItem(executionPreferenceKey(LAST_MODEL_KEY), JSON.stringify({ providerId, model, ...(connectionId ? { connectionId } : {}) }))
  } catch {
    /* ignore */
  }
}

/**
 * 聊天草稿 / 设置页「当前模型」共用同一条回落：上次选择 → 已写入的 last-used →
 * 旧字段 chatProviderId → Lens → 翻译 → 首个启用模型。
 * 旧绑定沿候选顺序补齐来源。显式来源失效时留空，由用户重新选择。
 */
export function resolvePreferredChatModel(input: {
  providers: Array<ProviderModelCatalogSource & { id: string }>
  last: ChatModelBinding | null
  storedChat: ChatModelBinding
  legacyChat: ChatModelBinding
  lens: ChatModelBinding
  translator: ChatModelBinding
}): ChatModelBinding {
  for (const binding of [input.last, input.storedChat, input.legacyChat, input.lens, input.translator]) {
    if (!binding?.model) continue
    const provider = input.providers.find(item => item.id === binding.providerId)
    const candidate = provider && providerModelCandidates(provider, 'chat').find(({ model, connectionId }) =>
      model === binding.model && (!binding.connectionId || connectionId === binding.connectionId),
    )
    if (candidate) {
      return candidate.connectionId ? { ...binding, connectionId: candidate.connectionId } : binding
    }
    if (binding.connectionId) return { providerId: '', model: '' }
  }
  for (const provider of input.providers) {
    const [candidate] = providerModelCandidates(provider, 'chat')
    if (candidate) {
      const { model, connectionId } = candidate
      return { providerId: provider.id, model, ...(connectionId ? { connectionId } : {}) }
    }
  }
  return { providerId: '', model: '' }
}
