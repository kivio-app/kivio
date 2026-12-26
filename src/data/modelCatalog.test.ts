import { describe, expect, it } from 'vitest'
import type { ModelProvider, ProviderConnection } from '../api/tauri'
import { applyModelCatalog, providerModelCandidates, providerProtocolLabel, providerSupportsBuiltinWebSearch } from './modelCatalog'
import { resolveModelInfo, seedModelDatabase } from './modelMatching'
import { createProviderRequestDraft } from '../settings/public/providerDraft'

// 目录不再随模块静态引入；与没有后端的运行环境一样，显式给一份起始目录。
seedModelDatabase({
  _meta: { version: 'test' },
  'known-video': { capabilities: { videoInput: true } },
  'known-image': { capabilities: { vision: true } },
})

const provider: ModelProvider = {
  id: 'test', name: 'Test', baseUrl: 'https://example.com/v1', apiKeys: [],
  apiFormat: 'openai_chat', availableModels: [], enabledModels: [], enabled: true,
  request: createProviderRequestDraft(),
}

describe('providerModelCandidates', () => {
  const modelInfo = {
    'shared-chat': { supportsChat: true },
    'extra-chat': { supportsChat: true },
    'embed-model': { supportsChat: false },
  }
  const connection = {
    id: 'key-a', availableModels: ['shared-chat', 'extra-chat', 'embed-model', 'unknown-model'],
    enabledModels: [], modelInfo,
  }
  const legacy = { enabledModels: ['shared-chat'], modelInfo, connections: [connection] }

  it('inherits the legacy provider selection only while the connection has no selection of its own', () => {
    expect(providerModelCandidates(legacy, 'chat')).toMatchObject([
      { model: 'shared-chat', connectionId: 'key-a', connectionLabel: 'Key 1' },
    ])
    expect(providerModelCandidates({ ...legacy, enabledModels: [], enabledModelsConfigured: true }, 'chat')).toEqual([])
    expect(providerModelCandidates({ ...legacy, connections: [{
      ...connection, enabledModelsConfigured: true,
    }] }, 'chat')).toEqual([])

    const selected = { ...connection, enabledModels: ['extra-chat', 'embed-model', 'unknown-model'] }
    const connected = { ...legacy, enabledModels: [], enabledModelsConfigured: true, connections: [selected] }
    expect(providerModelCandidates(connected, 'chat').map(candidate => candidate.model)).toEqual(['extra-chat'])
    expect(providerModelCandidates(connected).map(candidate => candidate.model))
      .toEqual(['extra-chat', 'embed-model', 'unknown-model'])
  })

  it('keeps same-name sources separate and evaluates model capability on each connection', () => {
    const sourceB = { ...connection, id: 'key-b', label: '备用' }
    const sourceC = { ...sourceB, id: 'key-c', modelInfo: { 'shared-chat': { supportsChat: false } } }
    const sourceD = { ...sourceB, id: 'key-d', enabled: false }
    expect(providerModelCandidates({ ...legacy, connections: [connection, sourceB, sourceC, sourceD] }, 'chat'))
      .toMatchObject([
        { model: 'shared-chat', connectionId: 'key-a' },
        { model: 'shared-chat', connectionId: 'key-b' },
      ])
  })

  it('keeps no-connection legacy discovery compatible and honors explicit clearing', () => {
    const source = { enabledModels: [], availableModels: ['shared-chat', 'embed-model'], modelInfo }
    expect(providerModelCandidates(source, 'chat')).toMatchObject([{ model: 'shared-chat' }])
    expect(providerModelCandidates({ ...source, enabledModelsConfigured: true }, 'chat')).toEqual([])
  })
})

describe('imported model video capabilities', () => {
  it('retains catalog video capability when an imported model has only an ID', () => {
    const imported = applyModelCatalog(provider, { models: ['known-video'], capabilities: {} })
    expect(resolveModelInfo('known-video', imported.modelOverrides, provider).capabilities?.videoInput).toBe(true)
  })

  it('preserves explicit settings while importing advertised capabilities', () => {
    const id = 'known-video'
    const imported = applyModelCatalog({ ...provider, modelOverrides: {
      [id]: { capabilities: { videoInput: false } },
    } }, { models: [id], capabilities: { [id]: { videoInput: true } } })
    expect(resolveModelInfo(id, imported.modelOverrides, provider).capabilities?.videoInput).toBe(false)
  })

  it('uses advertised capabilities for unknown IDs and honors advertised false over catalog defaults', () => {
    const imported = applyModelCatalog(provider, { models: ['private-model', 'known-video'],
      capabilities: { 'private-model': { videoInput: true }, 'known-video': { videoInput: false } },
    })
    expect(resolveModelInfo('private-model', imported.modelOverrides, provider).capabilities?.videoInput).toBe(true)
    expect(resolveModelInfo('known-video', imported.modelOverrides, provider).capabilities?.videoInput).toBe(false)
  })

  it('refreshes advertised names without changing explicit labels or model IDs', () => {
    const result = applyModelCatalog({ ...provider, modelOverrides: {
      preferred: { displayName: 'My label' }, renamed: { advertisedDisplayName: 'Old name' },
    } }, { models: ['preferred', 'renamed'], capabilities: {}, displayNames: { renamed: 'New name', preferred: 'Upstream name' } })
    expect(result.availableModels).toEqual(['preferred', 'renamed'])
    expect(resolveModelInfo('preferred', result.modelOverrides).displayName).toBe('My label')
    expect(resolveModelInfo('renamed', result.modelOverrides).displayName).toBe('New name')
  })

  it('does not enable video merely because a model accepts images', () => {
    const imported = applyModelCatalog(provider, { models: ['known-image'], capabilities: {} })
    expect(resolveModelInfo('known-image', imported.modelOverrides, provider).capabilities)
      .toMatchObject({ vision: true, videoInput: false })
  })

  it('merges per-key discovery without masking inherited options or explicit false values', () => {
    const id = 'private-chat'
    const source: ModelProvider = {
      ...provider, modelOverrides: { [id]: { contextWindow: 44444, extraBody: { flag: true }, pricingModel: 'parent',
        temperature: 0.25, capabilities: { vision: true, functionCalling: true } } },
      connections: [{ id: 'key', apiKey: 'fixture', label: '', enabled: true, apiFormat: 'auto',
        availableModels: [], enabledModels: [id], modelOverrides: { [id]: {
          capabilities: { vision: false }, omitTemperature: true, pricing: { input: 5, output: 20 },
        } } }],
    }
    const catalog = applyModelCatalog(source, { models: [id], capabilities: { [id]: { videoInput: true } },
      modelInfo: { [id]: { supportsChat: true } } }, 'key')
    const [candidate] = providerModelCandidates({ ...source, ...catalog }, 'chat')
    expect(candidate.info).toMatchObject({ contextWindow: 44444, extraBody: { flag: true },
      capabilities: { vision: false, functionCalling: true, videoInput: true } })
    expect(candidate.info.temperature).toBeUndefined()
    expect(candidate.info.pricingModel).toBeUndefined()
    expect(catalog.connections?.[0].modelOverrides?.[id].extraBody).toBeUndefined()
  })

  it('keeps a fetched catalog attached to its connection source', () => {
    const withConnections: ModelProvider = {
      ...provider,
      connections: [
        { id: 'a', label: '团队 A', apiKey: 'key-a', availableModels: [], enabledModels: [], enabled: true, apiFormat: 'openai_chat' },
        { id: 'b', label: '团队 B', apiKey: 'key-b', availableModels: [], enabledModels: [], enabled: true, apiFormat: 'gemini' },
      ],
    }
    const imported = applyModelCatalog(withConnections, { models: ['model-a'], capabilities: {} }, 'a')
    expect(imported.connections?.find(connection => connection.id === 'a')?.availableModels).toEqual(['model-a'])
    expect(imported.connections?.find(connection => connection.id === 'b')?.availableModels).toEqual([])
    expect(imported.availableModels).toEqual(['model-a'])
  })
})

describe('automatic protocol labels', () => {
  const row: ProviderConnection = {
    id: 'key', label: '', apiKey: 'fixture', enabled: true, apiFormat: 'auto', availableModels: ['o', 'a', 'e'],
    enabledModels: ['o'], modelInfo: {
      o: { supportsChat: true, protocolHint: 'openai_responses' },
      a: { supportsChat: true, protocolHint: 'anthropic_messages' },
      e: { supportsChat: false, purpose: 'embedding' },
    },
  }
  it('distinguishes multiple catalog routes, manual formats and pending models', () => {
    expect(providerProtocolLabel(provider, row, 'zh')).toBe('自动 · 多协议')
    expect(providerProtocolLabel(provider, row, 'zh', 'a')).toBe('Anthropic Messages')
    expect(providerProtocolLabel(provider, row, 'zh', 'o')).toBe('OpenAI Responses')
    expect(providerProtocolLabel(provider, { ...row, apiFormat: 'openai_chat' }, 'zh')).toBe('手动 · OpenAI Chat')
    expect(providerProtocolLabel(provider, { ...row, modelInfo: {} }, 'zh')).toBe('自动 · 待确认')
  })
  it('distinguishes migrated Chat that may switch based on the request from locked Chat', () => {
    const locked: ProviderConnection = { ...row, apiFormat: 'openai_chat', baseUrl: 'https://api.openai.com/v1' }
    const migrated = { ...locked, legacyChatRouting: true }
    expect(providerProtocolLabel(provider, migrated, 'zh')).toBe('兼容 · OpenAI Chat（可按模型或工具切换）')
    expect(providerProtocolLabel(provider, migrated, 'en', 'o')).toBe('OpenAI Chat (may switch by model or tools)')
    expect(providerProtocolLabel(provider, locked, 'zh')).toBe('手动 · OpenAI Chat')
    expect(providerProtocolLabel(provider, { ...migrated, baseUrl: null }, 'zh')).toBe('兼容 · OpenAI Chat')
  })

  it('preserves verified routes across a refresh, without transferring them to the same model on a sibling', () => {
    const source: ModelProvider = { ...provider, connections: [row, { ...row, id: 'b', modelInfo: {
      o: { supportsChat: true, verifiedProtocol: 'openai_chat' },
    } }] }
    const result = applyModelCatalog(source, { models: ['o'], modelInfo: { o: row.modelInfo!.o }, capabilities: {} }, 'b')
    expect(providerProtocolLabel(source, result.connections![1], 'zh')).toBe('自动 · OpenAI Chat')
    expect(providerProtocolLabel(source, result.connections![0], 'zh', 'o')).toBe('OpenAI Responses')
  })
})

describe('providerSupportsBuiltinWebSearch', () => {
  const model = 'test-chat'
  const chat: ProviderConnection = {
    id: 'chat', label: '', apiKey: 'fixture-a', enabled: true, apiFormat: 'openai_chat',
    availableModels: [model], enabledModels: [model],
  }
  const auto: ProviderConnection = {
    ...chat, id: 'auto', apiKey: 'fixture-b', apiFormat: 'auto',
    modelInfo: { [model]: { supportsChat: true, protocolHint: 'openai_chat', verifiedProtocol: 'openai_responses' } },
  }
  const source: ModelProvider = { ...provider, connections: [chat, auto] }

  it('uses the selected connection and does not fall back from an invalid or disabled source', () => {
    expect(providerSupportsBuiltinWebSearch(source, model, 'chat')).toBe(false)
    expect(providerSupportsBuiltinWebSearch(source, model, 'auto')).toBe(true)
    expect(providerSupportsBuiltinWebSearch(source, model, 'missing')).toBe(false)
    expect(providerSupportsBuiltinWebSearch(source, 'other-model', 'auto')).toBe(false)
    expect(providerSupportsBuiltinWebSearch({ ...source, enabled: false }, model, 'auto')).toBe(false)
    expect(providerSupportsBuiltinWebSearch({ ...source, connections: [chat, { ...auto, enabled: false }] }, model, 'auto')).toBe(false)
  })

  it('prefers the selected chat candidate for a legacy binding and rejects a disabled-only match', () => {
    expect(providerSupportsBuiltinWebSearch(source, model)).toBe(true)
    const selected = { ...auto, availableModels: ['other-model'], enabledModels: ['other-model'] }
    const disabled = { ...chat, enabled: false }
    expect(providerSupportsBuiltinWebSearch({ ...source, connections: [disabled, selected] }, model)).toBe(false)
  })

  it('prefers connection and provider overrides to verification, then falls back to the catalog hint', () => {
    const defaults = { ...source, modelOverrides: { [model]: { protocolHint: 'openai_chat' } } }
    expect(providerSupportsBuiltinWebSearch(defaults, model, 'auto')).toBe(false)
    const ownHint = { ...auto, modelOverrides: { [model]: { protocolHint: 'gemini' } } }
    expect(providerSupportsBuiltinWebSearch({ ...defaults, connections: [chat, ownHint] }, model, 'auto')).toBe(true)
    const catalogHint = { ...auto, modelInfo: { [model]: { protocolHint: 'anthropic_messages' } } }
    expect(providerSupportsBuiltinWebSearch({ ...source, connections: [chat, catalogHint] }, model, 'auto')).toBe(true)
  })

  it('honors independent endpoints and keeps automatic DeepSeek Responses and migrated Chat behavior', () => {
    const deepseek = 'deepseek-v4-pro'
    const official: ProviderConnection = {
      ...auto, baseUrl: 'https://api.deepseek.com/v1', availableModels: [deepseek], enabledModels: [deepseek],
      modelInfo: { [deepseek]: { protocolHint: 'openai_responses' } },
    }
    expect(providerProtocolLabel(provider, official, 'zh', deepseek)).toBe('OpenAI Responses')
    expect(providerSupportsBuiltinWebSearch({ ...provider, connections: [official] }, deepseek, 'auto')).toBe(true)
    const migrated: ProviderConnection = { ...official, apiFormat: 'openai_chat', legacyChatRouting: true }
    expect(providerSupportsBuiltinWebSearch({ ...provider, connections: [migrated] }, deepseek, 'auto')).toBe(true)
    const relay = { ...migrated, baseUrl: 'https://api.deepseek.com.relay.example/v1' }
    expect(providerSupportsBuiltinWebSearch({ ...provider, connections: [relay] }, deepseek, 'auto')).toBe(false)
    const locked = { ...migrated, legacyChatRouting: false }
    expect(providerSupportsBuiltinWebSearch({ ...provider, connections: [locked] }, deepseek, 'auto')).toBe(false)
  })

  it('uses explicit endpoint paths when an auto route has no catalog hint', () => {
    const undecided = { ...auto, modelInfo: undefined }
    const responses = { ...provider, baseUrl: 'https://relay.example/v1/responses' }
    expect(providerSupportsBuiltinWebSearch({ ...responses, connections: [undecided] }, model, 'auto')).toBe(true)
    const chatOnly = { ...undecided, baseUrl: 'https://relay.example/v1/chat/completions' }
    expect(providerSupportsBuiltinWebSearch({ ...responses, connections: [chatOnly] }, model, 'auto')).toBe(false)
  })

  it('keeps the official Chat search API available for its dedicated model on a locked connection', () => {
    const searchModel = 'gpt-5-search-api-2025-10-14'
    const openai = { ...provider, baseUrl: 'https://api.openai.com/v1', connections: [{
      ...chat, availableModels: [model, searchModel],
    }] }
    expect(providerSupportsBuiltinWebSearch(openai, model, 'chat')).toBe(false)
    expect(providerSupportsBuiltinWebSearch(openai, searchModel, 'chat')).toBe(true)
  })

  it('uses only the account route for OAuth and excludes Antigravity native search', () => {
    const oauth: ModelProvider = { ...source, apiFormat: 'openai_responses', request: {
      ...source.request, oauth: { provider: 'chatgpt' },
    } }
    expect(providerSupportsBuiltinWebSearch(oauth, model)).toBe(true)
    expect(providerSupportsBuiltinWebSearch(oauth, model, 'auto')).toBe(false)
    expect(providerSupportsBuiltinWebSearch({ ...oauth, apiFormat: 'gemini', request: {
      ...oauth.request, oauth: { provider: 'antigravity' },
    } }, model)).toBe(false)
  })
})
