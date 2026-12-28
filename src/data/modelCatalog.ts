import {
  builtinWebSearchSupported, isOfficialDeepSeekApi,
  type ModelInfo, type ModelProvider, type api, type ProviderApiFormat,
  type ProviderConnection, type ProviderConnectionInput,
} from '../api/tauri'
import { connectionModelOverride, resolveModelInfo } from './modelMatching'

type ModelCatalog = Awaited<ReturnType<typeof api.fetchModelCatalog>>

type ModelSelection = Pick<ModelProvider, 'enabledModels' | 'enabledModelsConfigured'>
  & Partial<Pick<ModelProvider, 'availableModels'>>

type CatalogConnection = Pick<ProviderConnection, 'id' | 'availableModels' | 'enabledModels' | 'enabledModelsConfigured' | 'modelInfo' | 'modelOverrides'>
  & Partial<Pick<ProviderConnection, 'label' | 'enabled' | 'apiKey' | 'baseUrl'>>

export type ProviderModelCatalogSource = ModelSelection
  & Pick<ModelProvider, 'modelInfo' | 'modelOverrides'>
  & Partial<Pick<ModelProvider, 'enabled' | 'baseUrl'>>
  & {
    request?: Pick<ModelProvider['request'], 'oauth'>
    connections?: CatalogConnection[]
  }

export type ProviderModelCandidate = {
  model: string
  connectionId?: string
  connectionLabel?: string
  info: ModelInfo
}

export function providerConnectionLabel(connections: Pick<CatalogConnection, 'label'>[], index: number): string {
  const label = connections[index].label?.trim()
  const keyName = `Key ${index + 1}`
  if (!label) return keyName
  const duplicate = connections.some((connection, i) => {
    const otherLabel = connection.label?.trim() || 'Key ' + (i + 1)
    return i !== index && otherLabel.toLowerCase() === label.toLowerCase()
  })
  return duplicate ? `${label} (${keyName})` : label
}

type ResolvedProtocol = Exclude<ProviderApiFormat, 'auto'>

const protocolNames: Record<ResolvedProtocol, string> = {
  openai_chat: 'OpenAI Chat', openai_responses: 'OpenAI Responses',
  anthropic_messages: 'Anthropic Messages', gemini: 'Gemini', xai_responses: 'xAI Responses',
}

function sourceBaseUrl(provider: { baseUrl?: string }, connection?: Pick<CatalogConnection, 'baseUrl'>): string {
  return connection?.baseUrl?.trim() || provider.baseUrl?.trim() || ''
}

function sourceProtocolHint(model: string, provider: ProviderModelCatalogSource, connection?: CatalogConnection): string | undefined {
  const info = (connection ?? provider).modelInfo?.[model]
  return connection?.modelOverrides?.[model]?.protocolHint ?? provider.modelOverrides?.[model]?.protocolHint
    ?? info?.verifiedProtocol ?? info?.protocolHint
}

function knownProtocol(format?: string): ResolvedProtocol | undefined {
  switch (format?.trim()) {
    case 'openai_chat':
    case 'openai':
      return 'openai_chat'
    case 'openai_responses':
    case 'responses':
      return 'openai_responses'
    case 'anthropic_messages':
    case 'anthropic':
      return 'anthropic_messages'
    case 'gemini':
    case 'google':
    case 'gemini_generate':
      return 'gemini'
    case 'xai_responses':
    case 'xai':
    case 'grok':
      return 'xai_responses'
    default:
      return undefined
  }
}

/** 目录显示以宿主的逐模型决策为准。迁移后的 Chat 还可在发送时按请求适配。 */
export function providerProtocolLabel(provider: ModelProvider, connection: ProviderConnection | undefined,
  lang: 'zh' | 'en', model?: string): string {
  const zh = lang === 'zh'
  const format = connection?.apiFormat ?? provider.apiFormat
  const pending = zh ? '待确认' : 'Pending'
  if (format !== 'auto') {
    const protocol = knownProtocol(format)
    const compatibility = protocol === 'openai_chat' && connection?.legacyChatRouting
    const dynamic = compatibility && builtinWebSearchSupported(protocol, sourceBaseUrl(provider, connection), provider.request?.oauth?.provider)
    const name = protocol ? protocolNames[protocol] : pending
    const label = dynamic ? name + (zh ? '（可按模型或工具切换）' : ' (may switch by model or tools)') : name
    if (model !== undefined) return label
    return (compatibility ? (zh ? '兼容 · ' : 'Compatibility · ') : (zh ? '手动 · ' : 'Manual · ')) + label
  }

  const label = (id: string) => {
    const protocol = knownProtocol(sourceProtocolHint(id, provider, connection))
    return protocol ? protocolNames[protocol] : pending
  }
  if (model !== undefined) return label(model)
  // 分组反映全部可对话模型；专用模型不参与聊天协议的合并。
  const source = connection ?? provider
  const names = new Set<string>()
  for (const id of new Set([...source.availableModels, ...source.enabledModels])) {
    const info = source.modelInfo?.[id]
    if (info?.supportsChat === false && !source.modelOverrides?.[id]?.supportsChat) continue
    const name = label(id)
    if (name !== pending) names.add(name)
    if (names.size > 1) break
  }
  const summary = names.size > 1 ? (zh ? '多协议' : 'Multiple protocols') : [...names][0] ?? pending
  return (zh ? '自动 · ' : 'Auto · ') + summary
}

/** 旧会话可引用目录外的模型。缺少宿主提示时，只识别明确的端点协议。 */
function automaticEndpointProtocol(baseUrl: string, chatModel: boolean): ResolvedProtocol {
  let endpoint: URL
  try {
    endpoint = new URL(baseUrl)
  } catch {
    return 'openai_chat'
  }
  const pathname = endpoint.pathname.replace(/\/+$/, '')
  if (pathname.endsWith('/openai') || pathname.endsWith('/chat/completions')) return 'openai_chat'
  if (endpoint.hostname === 'generativelanguage.googleapis.com') return 'gemini'
  if (endpoint.hostname === 'api.anthropic.com') return 'anthropic_messages'
  if (endpoint.hostname === 'api.x.ai') return 'xai_responses'
  if (endpoint.hostname === 'api.openai.com' && chatModel) return 'openai_responses'
  if (pathname.endsWith('/v1beta')) return 'gemini'
  if (pathname.endsWith('/messages')) return 'anthropic_messages'
  if (pathname.endsWith('/responses')) return 'openai_responses'
  return 'openai_chat'
}

/** 只为未绑定的旧会话补来源。先找选择器可见的首项，再兼容未勾选的历史目录。 */
export function legacyChatConnection(provider: ModelProvider, model: string): ProviderConnection | undefined {
  const id = model.trim()
  if (!id || provider.request?.oauth || provider.enabled === false) return undefined
  const enabled = provider.connections?.filter(candidate => candidate.enabled) ?? []
  return enabled.find(candidate => providerEnabledModelIds(provider, candidate).includes(id)
    && (candidate.modelOverrides?.[id]?.supportsChat ?? provider.modelOverrides?.[id]?.supportsChat
      ?? candidate.modelInfo?.[id]?.supportsChat) === true)
    ?? enabled.find(candidate => candidate.availableModels.includes(id) || candidate.enabledModels.includes(id))
}

/** 按当前会话的来源检查联网。失效的显式连接不会回退到同名模型的其他连接。 */
export function providerSupportsBuiltinWebSearch(
  provider: ModelProvider | undefined,
  model: string | null | undefined,
  connectionId?: string | null,
): boolean {
  const id = model?.trim()
  if (!provider || provider.enabled === false || !id) return false
  const oauth = provider.request?.oauth
  const connections = oauth ? [] : provider.connections ?? []
  const hasModel = (connection: ProviderConnection) =>
    connection.availableModels.includes(id) || connection.enabledModels.includes(id)
  let connection: ProviderConnection | undefined
  if (connectionId != null) {
    const selectedId = connectionId.trim()
    if (!selectedId) return false
    connection = connections.find(candidate => candidate.id === selectedId && candidate.enabled && hasModel(candidate))
    if (!connection) return false
  } else if (connections.length > 0) {
    connection = legacyChatConnection(provider, id)
    if (!connection) {
      if (connections.some(hasModel)) return false
      connection = connections.find(candidate => candidate.enabled)
      if (!connection) return false
    }
  }

  const baseUrl = sourceBaseUrl(provider, connection)
  const configured = connection?.apiFormat ?? provider.apiFormat
  const hint = configured === 'auto' && connection ? sourceProtocolHint(id, provider, connection) : undefined
  const protocol = configured === 'auto' && connection && hint === undefined
    ? automaticEndpointProtocol(baseUrl, connection.modelInfo?.[id]?.supportsChat === true)
    : knownProtocol(hint ?? configured) ?? 'openai_chat'
  if (!builtinWebSearchSupported(protocol, baseUrl, oauth?.provider)) return false
  if (protocol !== 'openai_chat' || !connection || connection.legacyChatRouting) return true
  // 锁定 Chat 的连接不适配 Responses。只有官方 OpenAI 的专用搜索模型能在 Chat 中联网。
  return !isOfficialDeepSeekApi(baseUrl) && /^gpt-5-search-api(?:-\d{4}-\d{2}-\d{2})?$/.test(id)
}

/** 旧快照缺少勾选标记时兼容历史默认值，显式清空始终返回空列表。 */
export function providerEnabledModelIds(provider: ModelSelection, connection?: CatalogConnection): string[] {
  if (!connection) {
    return provider.enabledModelsConfigured || provider.enabledModels.length > 0
      ? provider.enabledModels : (provider.availableModels ?? [])
  }
  if (connection.enabledModelsConfigured || connection.enabledModels.length > 0) return connection.enabledModels
  if (provider.enabledModelsConfigured || provider.enabledModels.length > 0) {
    const selected = new Set(provider.enabledModels.map(model => model.toLowerCase()))
    return connection.availableModels.filter(model => selected.has(model.toLowerCase()))
  }
  return connection.availableModels
}

export function providerSourceModelInfo(model: string, provider: ProviderModelCatalogSource, connection?: CatalogConnection): ModelInfo {
  const catalogInfo = connection ? connection.modelInfo?.[model] : provider.modelInfo?.[model]
  const providerOverride = provider.modelOverrides?.[model]
  const override = connection
    ? connectionModelOverride(providerOverride, connection.modelOverrides?.[model])
    : providerOverride
  const info = {
    ...catalogInfo, ...override,
    supportsChat: override?.supportsChat ?? catalogInfo?.supportsChat,
    capabilities: { ...catalogInfo?.capabilities, ...override?.capabilities },
  }
  const context = { baseUrl: sourceBaseUrl(provider, connection), request: provider.request }
  return { ...resolveModelInfo(model, { [model]: info }, context),
    supportsChat: info.supportsChat, purpose: info.purpose,
    protocolHint: sourceProtocolHint(model, provider, connection),
    verifiedProtocol: info.verifiedProtocol,
    advertisedProtocols: info.advertisedProtocols }
}

/** 选模入口共用来源与勾选规则。用途取 Rust 返回的能力，未知模型需显式确认。 */
export function providerModelCandidates(provider: ProviderModelCatalogSource, purpose?: 'chat'): ProviderModelCandidate[] {
  if (provider.enabled === false) return []
  const connections = provider.request?.oauth ? [] : provider.connections ?? []
  const candidates = connections.length > 0
    ? providerCatalogConnections(provider).flatMap(connection => {
      const label = providerConnectionLabel(connections, connections.indexOf(connection))
      return providerEnabledModelIds(provider, connection).map(model => ({
        model, connectionId: connection.id, connectionLabel: label,
        info: providerSourceModelInfo(model, provider, connection),
      }))
    })
    : providerEnabledModelIds(provider).map(model => ({ model, info: providerSourceModelInfo(model, provider) }))
  return purpose === 'chat' ? candidates.filter(({ info }) => info.supportsChat === true) : candidates
}

function importCatalogOverrides(overrides: ModelProvider['modelOverrides'], catalog: ModelCatalog) {
  const next = { ...overrides }
  for (const [id, capabilities] of Object.entries(catalog.capabilities)) {
    next[id] = { ...next[id], advertisedVideoInput: capabilities.videoInput }
  }
  for (const [id, displayName] of Object.entries(catalog.displayNames ?? {})) {
    next[id] = { ...next[id], advertisedDisplayName: displayName }
  }
  return next
}

/** 只有同一来源已经验证的模型才能沿用实测协议；刷新遗漏的手动/已选模型继续保留。 */
function refreshedInfo(source: ModelProvider | ProviderConnection, catalog: ModelCatalog) {
  if (!catalog.modelInfo) return source.modelInfo
  const next = { ...catalog.modelInfo }
  for (const [id, info] of Object.entries(source.modelInfo ?? {})) {
    if (!Object.hasOwn(next, id)) {
      if (source.enabledModels.includes(id)) next[id] = info
    } else if (info.verifiedProtocol) {
      next[id] = { ...next[id], verifiedProtocol: info.verifiedProtocol }
    }
  }
  return next
}

/** 导入发现目录及能力，保持各连接的勾选、手动模型和用户覆盖不变。 */
export function applyModelCatalog(
  provider: ModelProvider,
  catalog: ModelCatalog,
  connectionId?: string,
): Pick<ModelProvider, 'availableModels' | 'modelOverrides' | 'modelInfo' | 'connections'> {
  if (!connectionId) {
    return {
      availableModels: catalog.models,
      modelInfo: refreshedInfo(provider, catalog),
      modelOverrides: importCatalogOverrides(provider.modelOverrides, catalog),
    }
  }
  const connections = (provider.connections ?? []).map(connection => connection.id === connectionId
    ? { ...connection, availableModels: catalog.models, modelInfo: refreshedInfo(connection, catalog),
      modelOverrides: importCatalogOverrides(connection.modelOverrides, catalog) }
    : connection)
  const availableModels = [...new Set(connections.flatMap(connection => connection.availableModels))]
  return { availableModels, connections }
}

/** OAuth 目录保留原始请求 ID，同时优先展示上游提供的名称。 */
export function providerModelLabel(model: string, provider?: ModelProvider): string {
  if (provider?.request?.oauth?.provider !== 'chatgpt') return model
  const info = provider.modelOverrides?.[model]
  return info?.displayName || info?.advertisedDisplayName || model
}

/** 测试与目录刷新共用同一份未保存的连接配置。 */
export function providerConnectionInput(provider: ModelProvider, connection?: ProviderConnection): ProviderConnectionInput {
  return {
    id: provider.id,
    connectionId: connection?.id,
    baseUrl: sourceBaseUrl(provider, connection),
    apiKeys: provider.request?.oauth ? [] : connection ? [connection.apiKey.trim()] : provider.apiKeys,
    disabledKeyIndices: provider.request?.oauth || connection ? [] : provider.disabledKeyIndices,
    apiFormat: connection?.apiFormat ?? provider.apiFormat,
    request: provider.request,
  }
}

/** 空 Key 只参与无凭据端点或 OAuth，避免新增的空白行替已停用的凭据请求目录。 */
export function providerCatalogConnections<Connection extends Pick<CatalogConnection, 'enabled' | 'apiKey' | 'baseUrl'>>(provider: {
  connections?: Connection[]
  request?: ProviderModelCatalogSource['request']
}): Connection[] {
  if (provider.request?.oauth) return []
  const connections = provider.connections ?? []
  const anonymous = !connections.some(connection => connection.apiKey?.trim())
  return connections.filter(connection => connection.enabled !== false && (
    anonymous || connection.apiKey?.trim() || connection.baseUrl?.trim() || provider.request?.oauth
  ))
}

/** 刷新和测试共享脱敏规则，避免错误响应将请求使用的密钥带回界面。 */
export function redactProviderKey(message: string, apiKeys: string[]): string {
  for (const value of apiKeys) {
    const key = value.trim()
    if (key) message = message.split(key).join('[redacted]')
  }
  return message
}
