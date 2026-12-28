import type { DefaultModelSelection, ModelInfo, ModelProvider, Settings } from '../api/tauri'
import { providerCatalogConnections, providerEnabledModelIds, providerSourceModelInfo } from '../data/modelCatalog'
import type { ProviderPreset } from './providerPresets'
import { createProviderRequestDraft } from './public/providerDraft'
import { isProviderEnabled } from './utils'

export type VerifiedModelIntent = {
  type: 'verified-model'
  provider: ModelProvider
  model: string
  connectionId?: string
  protocol: NonNullable<ModelInfo['verifiedProtocol']>
}

export type ProviderDraftIntent =
  | VerifiedModelIntent
  | { type: 'update'; id: string; updates: Partial<ModelProvider> }
  | { type: 'icon'; id: string; iconKey: string }
  | { type: 'reorder'; fromId: string; toId: string }
  | { type: 'add'; id: string; preset?: ProviderPreset }
  | { type: 'delete'; id: string }
  | { type: 'add-model'; id: string; model: string; connectionId?: string; confirmChat?: boolean }
  | { type: 'add-models'; id: string; models: string[]; connectionId?: string }
  | { type: 'remove-model'; id: string; model: string; connectionId?: string }
  | { type: 'save-override'; id: string; model: string; info: ModelInfo; connectionId?: string }
  | { type: 'reset-override'; id: string; model: string; connectionId?: string }

function clearDefaultModelProvider(
  defaultModels: Settings['defaultModels'],
  providerId: string,
): Settings['defaultModels'] {
  const next = { ...defaultModels }
  for (const key of Object.keys(next) as (keyof typeof next)[]) {
    if (next[key].providerId === providerId && !next[key].connectionId) next[key] = { providerId: '', model: '' }
  }
  return next
}

/** 目录声明只属于返回它的端点和凭据。更换来源不删除勾选和用户设置。 */
function patchProvider(provider: ModelProvider, updates: Partial<ModelProvider>): ModelProvider {
  const next = { ...provider, ...updates }
  const base = (url?: string | null) => url?.trim().replace(/\/+$/, '') || ''
  const changed = base(provider.baseUrl) !== base(next.baseUrl)
  const accountChanged = provider.request?.oauth?.credentialId !== next.request?.oauth?.credentialId
    || provider.request?.oauth?.provider !== next.request?.oauth?.provider
  // 授权、注销和切换账号共享同一失效规则，不清掉暂存的 API Key 目录。
  if (accountChanged && next.request?.oauth) next.availableModels = []
  if (changed || accountChanged || (!next.connections?.length && updates.apiKeys
    && (updates.apiKeys.length !== provider.apiKeys?.length || updates.apiKeys.some((key, index) => key !== provider.apiKeys?.[index])))) {
    next.modelInfo = undefined
  }
  // OAuth 期间供应商地址指向账号端点，暂存 Key 行仍继承原来的共用地址。
  const previousKeyBase = base(provider.request?.oauth ? provider.request.apiKeyBaseUrl : provider.baseUrl)
  const nextKeyBase = base(next.request?.oauth ? next.request.apiKeyBaseUrl : next.baseUrl)
  if (next.connections && (previousKeyBase !== nextKeyBase || updates.connections)) {
    const previous = new Map(provider.connections?.map(row => [row.id, row]))
    next.connections = next.connections.map(row => {
      const old = previous.get(row.id)
      if (!old) return row
      const sameSource = old.apiKey.trim() === row.apiKey.trim()
        && (base(old.baseUrl) || previousKeyBase) === (base(row.baseUrl) || nextKeyBase)
      // 草稿中切出再切回 Chat 也是手动选择，不能因尚未保存而继承旧版自动转换。
      const source = row.legacyChatRouting && old.apiFormat !== row.apiFormat
        ? { ...row, legacyChatRouting: false } : row
      return sameSource ? source : { ...source, modelInfo: undefined }
    })
  }
  return next
}

function updateProvider(settings: Settings, id: string, updates: Partial<ModelProvider>): Settings {
  if (!settings.providers.some((provider) => provider.id === id)) return settings
  return {
    ...settings,
    providers: settings.providers.map((provider) => provider.id === id ? patchProvider(provider, updates) : provider),
  }
}

function resolveProvider(providers: ModelProvider[], providerId: string): ModelProvider | undefined {
  const matched = providers.find((provider) => provider.id === providerId)
  if (matched && isProviderEnabled(matched)) return matched
  return providers.find(isProviderEnabled) ?? providers[0]
}

function resolveModel(provider: ModelProvider | undefined, currentModel: string): string {
  if (!provider || provider.enabledModels.includes(currentModel)) return currentModel
  return provider.enabledModels[0] || currentModel
}

function appendModels(current: string[], candidates: string[]): string[] {
  const keys = new Set(current.map(model => model.toLowerCase()))
  const next = [...current]
  for (const candidate of candidates) {
    const model = candidate.trim()
    const key = model.toLowerCase()
    if (!model || keys.has(key)) continue
    keys.add(key)
    next.push(model)
  }
  return next
}

type ModelSelectionIntent = Extract<ProviderDraftIntent, { type: 'add-model' | 'add-models' | 'remove-model' }>

function editModelSelection(settings: Settings, provider: ModelProvider, intent: ModelSelectionIntent): Settings {
  const connections = provider.request?.oauth ? [] : provider.connections ?? []
  if (intent.connectionId && !connections.some(connection => connection.id === intent.connectionId)) return settings
  if (intent.type !== 'remove-model' && connections.length > 1 && !intent.connectionId) return settings
  const source = connections.find(connection => connection.id === intent.connectionId) ?? connections[0]
  const modelInput = intent.type === 'add-model' ? intent.model.trim() : ''
  if (intent.type === 'add-model' && !modelInput) return settings
  const catalogIds = source?.availableModels ?? provider.availableModels ?? []
  const addModel = modelInput
    ? catalogIds.find(model => model.toLowerCase() === modelInput.toLowerCase()) ?? modelInput : ''
  const edit = (models: string[]) => intent.type === 'remove-model'
    ? models.filter(model => model.toLowerCase() !== intent.model.toLowerCase())
    : appendModels(models, intent.type === 'add-models' ? intent.models : [addModel])
  const modelToConfirm = intent.type === 'add-model' && intent.confirmChat ? addModel : ''
  const purpose = modelToConfirm ? providerSourceModelInfo(modelToConfirm, provider, source).purpose : undefined
  const confirmedModel = !purpose || purpose === 'unknown' ? modelToConfirm : ''
  const confirm = (overrides: ModelProvider['modelOverrides']) => confirmedModel
    ? { ...overrides, [confirmedModel]: { ...overrides?.[confirmedModel], supportsChat: true } }
    : overrides

  // 第一次编辑时固定每个来源现有的勾选，防止兼容投影把同名模型加入其他 Key。
  const nextConnections = connections.map(connection => {
    const current = providerEnabledModelIds(provider, connection)
    const matches = !intent.connectionId || intent.connectionId === connection.id
    return { ...connection, enabledModelsConfigured: true, enabledModels: matches ? edit(current) : current,
      modelOverrides: matches ? confirm(connection.modelOverrides) : connection.modelOverrides }
  })
  // 兼容字段只汇总可选来源，保存时旧用途绑定也按这份列表兜底。
  const enabledModels = nextConnections.length > 0
    ? [...new Set(providerCatalogConnections({ ...provider, connections: nextConnections })
      .flatMap(connection => connection.enabledModels))]
    : edit(providerEnabledModelIds(provider))
  const next = updateProvider(settings, provider.id, {
    enabledModelsConfigured: true,
    enabledModels,
    ...(nextConnections.length > 0 ? { connections: nextConnections } : { modelOverrides: confirm(provider.modelOverrides) }),
  })
  if (intent.type !== 'remove-model') return next

  const removedModel = intent.model.toLowerCase()
  const remainingModels = isProviderEnabled(provider) ? enabledModels : []
  // 显式 Key 绑定只随对应 Key 取消勾选，OAuth 同名模型的勾选单独处理。
  const resolve = (selection: DefaultModelSelection): DefaultModelSelection => {
    if (selection.providerId !== provider.id || selection.model.toLowerCase() !== removedModel) return selection
    if (selection.connectionId) {
      if (provider.request?.oauth || (intent.connectionId && intent.connectionId !== selection.connectionId)) return selection
      return { providerId: '', model: '' }
    }
    if (remainingModels.some(model => model.toLowerCase() === removedModel)) return selection
    return { ...selection, model: remainingModels[0] ?? '' }
  }
  const defaultModels = { ...settings.defaultModels }
  for (const key of Object.keys(defaultModels) as (keyof Settings['defaultModels'])[]) {
    defaultModels[key] = resolve(defaultModels[key])
  }
  const screenshotTranslation = settings.screenshotTranslation
  const lens = settings.lens
  const translator = resolve({ providerId: settings.translatorProviderId, model: settings.translatorModel,
    connectionId: settings.translatorConnectionId })
  const screenshot = resolve(screenshotTranslation)
  const lensSelection = resolve({ providerId: lens.providerId || '', model: lens.model || '', connectionId: lens.connectionId })
  return {
    ...next,
    translatorProviderId: translator.providerId,
    translatorModel: translator.model,
    translatorConnectionId: translator.connectionId,
    defaultModels,
    chatProviderId: defaultModels.chat.providerId,
    chatModel: defaultModels.chat.model,
    screenshotTranslation: { ...screenshotTranslation, ...screenshot, connectionId: screenshot.connectionId },
    lens: lens.providerId === provider.id ? { ...lens, ...lensSelection, connectionId: lensSelection.connectionId } : lens,
  }
}

/** One pure Interface for provider/model draft edits, including dependent selections. */
export function applyProviderDraftIntent(settings: Settings, intent: ProviderDraftIntent): Settings {
  switch (intent.type) {
    case 'update': return updateProvider(settings, intent.id, intent.updates)
    case 'verified-model': {
      // 多个测试可同时完成。用最新草稿逐条合入，只接受地址和密钥仍相同的结果。
      const { provider: tested, connectionId, model, protocol } = intent
      const current = settings.providers.find(p => p.id === tested.id)
      if (!current || current.request?.oauth || tested.request?.oauth) return settings
      const before = tested.connections?.find(c => c.id === connectionId)
      const after = current.connections?.find(c => c.id === connectionId)
      if (connectionId ? !before || !after?.enabled || before.apiKey !== after.apiKey
        : current.connections?.length || current.apiKeys[0] !== tested.apiKeys[0]) return settings
      if ((before?.baseUrl?.trim() || tested.baseUrl) !== (after?.baseUrl?.trim() || current.baseUrl)) return settings
      const info = (after ?? current).modelInfo
      if (info?.[model]?.verifiedProtocol === protocol) return settings
      const modelInfo = { ...info, [model]: { ...info?.[model], verifiedProtocol: protocol } }
      return updateProvider(settings, tested.id, after ? {
        connections: current.connections?.map(row => row === after ? { ...row, modelInfo } : row),
      } : { modelInfo })
    }
    case 'icon': {
      const providerIcons = { ...(settings.providerIcons ?? {}) }
      if (intent.iconKey) providerIcons[intent.id] = intent.iconKey
      else delete providerIcons[intent.id]
      return { ...settings, providerIcons }
    }
    case 'reorder': {
      if (intent.fromId === intent.toId) return settings
      const fromIndex = settings.providers.findIndex((provider) => provider.id === intent.fromId)
      const toIndex = settings.providers.findIndex((provider) => provider.id === intent.toId)
      if (fromIndex < 0 || toIndex < 0) return settings
      const providers = [...settings.providers]
      const [moved] = providers.splice(fromIndex, 1)
      providers.splice(toIndex, 0, moved)
      return { ...settings, providers }
    }
    case 'add': {
      if (settings.providers.some((provider) => provider.id === intent.id)) return settings
      const preset = intent.preset
      const provider: ModelProvider = {
        id: intent.id,
        name: preset?.name ?? 'New Provider',
        apiKeys: [],
        baseUrl: preset?.baseUrl ?? 'https://api.openai.com/v1',
        availableModels: [],
        enabledModels: [],
        enabledModelsConfigured: true,
        enabled: true,
        apiFormat: preset?.apiFormat ?? 'openai_chat',
        request: createProviderRequestDraft(preset?.oauth),
      }
      return { ...settings, providers: [...settings.providers, provider] }
    }
    case 'delete': {
      if (!settings.providers.some((provider) => provider.id === intent.id)) return settings
      const providers = settings.providers.filter((provider) => provider.id !== intent.id)
      const translatorProvider = resolveProvider(providers, settings.translatorProviderId)
      const screenshotProvider = resolveProvider(providers, settings.screenshotTranslation?.providerId || '')
      const lensHadOwnProvider = !!settings.lens?.providerId
      const lensProvider = lensHadOwnProvider
        ? resolveProvider(providers, settings.lens?.providerId || '')
        : undefined
      const deletedProviderWasChatModel = settings.defaultModels.chat.providerId === intent.id
        || settings.chatProviderId === intent.id
      const defaultModels = clearDefaultModelProvider(settings.defaultModels, intent.id)
      const providerIcons = { ...(settings.providerIcons ?? {}) }
      delete providerIcons[intent.id]
      return {
        ...settings,
        providers,
        providerIcons,
        translatorProviderId: settings.translatorConnectionId ? settings.translatorProviderId : translatorProvider?.id ?? '',
        translatorModel: settings.translatorConnectionId ? settings.translatorModel : resolveModel(translatorProvider, settings.translatorModel),
        defaultModels,
        screenshotTranslation: settings.screenshotTranslation?.connectionId ? settings.screenshotTranslation : {
          ...settings.screenshotTranslation,
          providerId: screenshotProvider?.id ?? '',
          model: resolveModel(screenshotProvider, settings.screenshotTranslation?.model || ''),
        },
        ...(lensHadOwnProvider && !settings.lens?.connectionId ? {
          lens: {
            ...settings.lens,
            providerId: lensProvider?.id ?? '',
            model: resolveModel(lensProvider, settings.lens?.model || ''),
          },
        } : {}),
        chatProviderId: deletedProviderWasChatModel ? '' : settings.chatProviderId,
        chatModel: deletedProviderWasChatModel ? '' : settings.chatModel,
      }
    }
    case 'add-model':
    case 'add-models':
    case 'remove-model': {
      const provider = settings.providers.find((item) => item.id === intent.id)
      return provider ? editModelSelection(settings, provider, intent) : settings
    }
    case 'save-override':
    case 'reset-override': {
      const provider = settings.providers.find(item => item.id === intent.id)
      if (!provider) return settings
      const connection = provider.connections?.find(item => item.id === intent.connectionId)
      if (intent.connectionId && !connection) return settings
      const existingOverrides = connection ? connection.modelOverrides : provider.modelOverrides
      const existing = existingOverrides?.[intent.model]
      const modelOverrides = { ...existingOverrides }
      const { advertisedDisplayName, advertisedVideoInput, supportsChat, protocolHint } = existing ?? {}
      const preserved = { advertisedDisplayName, advertisedVideoInput, supportsChat, protocolHint }
      if (intent.type === 'save-override') {
        modelOverrides[intent.model] = { ...preserved, ...intent.info }
      } else if (existing) {
        // 参数重置保留目录元数据和已明确确认的对话用途。
        if (Object.values(preserved).some(value => value !== undefined)) modelOverrides[intent.model] = preserved
        else delete modelOverrides[intent.model]
      } else {
        return settings
      }
      return updateProvider(settings, intent.id, connection ? {
        connections: provider.connections?.map(item => item.id === connection.id ? { ...item, modelOverrides } : item),
      } : { modelOverrides })
    }
  }
}
