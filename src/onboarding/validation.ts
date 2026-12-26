import { providerAuthenticationReady, type DefaultModelSelection, type ModelProvider, type Settings } from '../api/tauri'
import { providerCatalogConnections, providerModelCandidates } from '../data/modelCatalog'
import { isWebSearchConfigured } from '../settings/public/webSearch'

/** 引导验证、默认候选与测试校验同一个尚未保存的连接来源。 */
export function onboardingConnectionSources(provider: ModelProvider) {
  if (!provider.request.oauth && provider.connections?.length) {
    return providerCatalogConnections(provider).filter(connection =>
      Boolean(connection.baseUrl?.trim() || provider.baseUrl.trim()),
    )
  }
  return provider.baseUrl.trim() && providerAuthenticationReady(provider) ? [undefined] : []
}

export function onboardingModelCandidates(provider: ModelProvider, purpose?: 'chat') {
  const sourceIds = new Set(onboardingConnectionSources(provider).map(connection => connection?.id))
  return providerModelCandidates(provider, purpose).filter(candidate => sourceIds.has(candidate.connectionId))
}

export function providerHasUsableConfig(settings: Settings): boolean {
  return settings.providers.some(provider => onboardingModelCandidates(provider, 'chat').length > 0)
}

export function isProviderModelBindingUsable(
  settings: Settings,
  providerId: string,
  model: string,
  connectionId?: string | null,
): boolean {
  const provider = settings.providers.find(item => item.id === providerId.trim())
  return Boolean(provider && onboardingModelCandidates(provider, 'chat').some(candidate =>
    candidate.model === model.trim() && (!connectionId || candidate.connectionId === connectionId),
  ))
}

export function onboardingChatBinding(settings: Settings): DefaultModelSelection {
  return settings.defaultModels?.chat ?? { providerId: settings.chatProviderId, model: settings.chatModel }
}

export function validateProviderStep(settings: Settings): { ok: boolean; reason?: string } {
  if (settings.providers.length === 0) {
    return { ok: false, reason: 'no_provider' }
  }

  const { providerId, model, connectionId } = onboardingChatBinding(settings)
  if (!isProviderModelBindingUsable(settings, providerId, model, connectionId)) {
    return { ok: false, reason: 'missing_chat_model' }
  }

  return { ok: true }
}

export function canCompleteOnboarding(settings: Settings): boolean {
  return validateProviderStep(settings).ok
}

export function webSearchConfigured(settings: Settings): boolean {
  return isWebSearchConfigured(settings.lens?.webSearch)
}
