import { describe, expect, it } from 'vitest'
import type { ModelInfo, Settings } from '../api/tauri'
import { applyProviderDraftIntent, type ProviderDraftIntent } from './providerDraftIntents'
import { applyModelCatalog, providerModelCandidates } from '../data/modelCatalog'

function settings(): Settings {
  return {
    providers: [
      { id: 'one', name: 'One', enabled: true, enabledModels: ['m1', 'm2'], availableModels: [] },
      { id: 'two', name: 'Two', enabled: true, enabledModels: ['m3'], availableModels: [] },
    ],
    providerIcons: { one: 'custom', two: 'other' },
    translatorProviderId: 'one',
    translatorModel: 'm1',
    chatProviderId: 'one',
    chatModel: 'm1',
    defaultModels: {
      chat: { providerId: 'one', model: 'm1' },
      vision: { providerId: 'one', model: 'm2' },
      videoAnalysis: { providerId: '', model: '' },
      titleSummary: { providerId: '', model: '' },
      compression: { providerId: '', model: '' },
      imageGeneration: { providerId: '', model: '' },
      promptOptimize: { providerId: '', model: '' },
      advisor: { providerId: '', model: '' },
    },
    screenshotTranslation: { providerId: 'one', model: 'm2' },
    lens: { providerId: 'one', model: 'm1' },
  } as unknown as Settings
}

describe('provider draft intents', () => {
  it('deleting a provider cascades model selection without leaving dangling references', () => {
    const next = applyProviderDraftIntent(settings(), { type: 'delete', id: 'one' })

    expect(next.providers.map((provider) => provider.id)).toEqual(['two'])
    expect(next.providerIcons).toEqual({ two: 'other' })
    expect(next.translatorProviderId).toBe('two')
    expect(next.translatorModel).toBe('m3')
    expect(next.defaultModels.chat).toEqual({ providerId: '', model: '' })
    expect(next.chatProviderId).toBe('')
    expect(next.screenshotTranslation.providerId).toBe('two')
    expect(next.lens.providerId).toBe('two')
  })

  it('removing a model chooses the next enabled model for every dependent selection', () => {
    const next = applyProviderDraftIntent(settings(), { type: 'remove-model', id: 'one', model: 'm1' })

    expect(next.providers[0].enabledModels).toEqual(['m2'])
    expect(next.translatorModel).toBe('m2')
    expect(next.defaultModels.chat).toEqual({ providerId: 'one', model: 'm2' })
    expect(next.chatModel).toBe('m2')
    expect(next.lens.model).toBe('m2')
    expect(next.screenshotTranslation.model).toBe('m2')
  })

  it('bulk model addition trims and deduplicates by case while keeping input order', () => {
    const next = applyProviderDraftIntent(settings(), {
      type: 'add-models', id: 'one', models: [' M2 ', 'm4', 'M4', '', ' m5 '],
    })

    expect(next.providers[0].enabledModels).toEqual(['m1', 'm2', 'm4', 'm5'])
  })

  it('ignores an edit to an unknown provider without creating a dirty draft', () => {
    const original = settings()
    expect(applyProviderDraftIntent(original, { type: 'update', id: 'missing', updates: { name: 'Absent' } })).toBe(original)
  })
})


describe('source-scoped model selection', () => {
  it('keeps legacy purpose bindings on the next model after removing a model from the only migrated connection', () => {
    const state = settings()
    const provider = state.providers[0]
    provider.enabledModels = ['gpt-4o', 'gpt-4.1']
    provider.availableModels = [...provider.enabledModels]
    provider.connections = [{ id: 'conn_migrated', label: '', apiKey: 'fixture-key', apiFormat: 'openai_chat',
      enabled: true, availableModels: provider.availableModels, enabledModels: provider.enabledModels, legacyChatRouting: true,
    }]
    const legacy = { providerId: 'one', model: 'gpt-4o' }
    state.defaultModels.chat = legacy
    state.defaultModels.titleSummary = legacy
    state.defaultModels.vision = { ...legacy, connectionId: 'conn_migrated' }
    state.chatModel = legacy.model
    state.lens = { ...state.lens, ...legacy }
    state.screenshotTranslation = { ...state.screenshotTranslation, ...legacy }
    state.translatorModel = legacy.model

    const remove = (current: Settings, model: string) => applyProviderDraftIntent(current, {
      type: 'remove-model', id: 'one', model, connectionId: 'conn_migrated',
    })
    const next = remove(state, legacy.model)
    const fallback = { providerId: 'one', model: 'gpt-4.1' }
    expect(next.providers[0].connections?.[0].enabledModels).toEqual(['gpt-4.1'])
    expect(next.defaultModels.chat).toEqual(fallback)
    expect(next.defaultModels.titleSummary).toEqual(fallback)
    expect(next.defaultModels.vision).toEqual({ providerId: '', model: '' })
    expect([next.chatProviderId, next.chatModel]).toEqual(['one', 'gpt-4.1'])
    expect([next.translatorProviderId, next.translatorModel, next.translatorConnectionId]).toEqual(['one', 'gpt-4.1', undefined])
    expect(next.lens).toMatchObject({ ...fallback, connectionId: undefined })
    expect(next.screenshotTranslation).toMatchObject({ ...fallback, connectionId: undefined })

    const emptied = remove(next, fallback.model)
    expect(emptied.providers[0].connections?.[0].enabledModels).toEqual([])
    expect(emptied.defaultModels.titleSummary).toEqual({ providerId: 'one', model: '' })
    expect(emptied.defaultModels.vision).toEqual({ providerId: '', model: '' })
  })

  it('keeps a legacy model on another enabled source and skips disabled sources when choosing its replacement', () => {
    const state = settings()
    const provider = state.providers[0]
    provider.enabledModels = ['m1', 'm2', 'disabled-only']
    provider.connections = [
      { id: 'off', enabled: false, enabledModels: ['disabled-only', 'm1'] },
      { id: 'a', enabled: true, enabledModels: ['m1', 'm2'] },
      { id: 'b', enabled: true, enabledModels: ['m1'] },
    ].map(row => ({ ...row, label: '', apiKey: 'fixture-' + row.id, apiFormat: 'openai_chat',
      availableModels: [...row.enabledModels, 'unchecked'],
    }))
    const legacy = { providerId: 'one', model: 'm1' }
    state.defaultModels.titleSummary = legacy
    state.defaultModels.compression = { ...legacy, connectionId: 'b' }

    const next = applyProviderDraftIntent(state, { type: 'remove-model', id: 'one', model: 'm1', connectionId: 'a' })
    expect(next.defaultModels.titleSummary).toEqual(legacy)
    expect(next.defaultModels.compression).toEqual(state.defaultModels.compression)

    const last = applyProviderDraftIntent(next, { type: 'remove-model', id: 'one', model: 'm1', connectionId: 'b' })
    expect(last.defaultModels.titleSummary).toEqual({ providerId: 'one', model: 'm2' })
    expect(last.defaultModels.compression).toEqual({ providerId: '', model: '' })
    expect(last.providers[0].connections?.[0].enabledModels).toEqual(['disabled-only', 'm1'])
    expect(last.providers[0].enabledModels).toEqual(['m2'])

    const emptied = applyProviderDraftIntent(last, { type: 'remove-model', id: 'one', model: 'm2', connectionId: 'a' })
    expect(emptied.defaultModels.titleSummary).toEqual({ providerId: 'one', model: '' })
    expect(emptied.providers[0].enabledModels).toEqual([])
  })

  it('keeps chat candidates at 4 → 5 → 4 → 0 across refresh and saved snapshots', () => {
    const modelIds = ['chat-a', 'chat-b', 'chat-c', 'chat-d', 'sonnet', 'image', 'unknown']
    const modelInfo: Record<string, ModelInfo> = Object.fromEntries(modelIds.map(model => [model, {
      supportsChat: model !== 'image' && model !== 'unknown',
      purpose: model === 'image' ? 'image' : model === 'unknown' ? 'unknown' : 'chat',
    }]))
    let state = settings()
    state.providers[0] = {
      ...state.providers[0],
      enabledModels: modelIds.slice(0, 4),
      availableModels: modelIds,
      connections: [{ id: 'key-1', label: '', apiKey: 'fixture-a', apiFormat: 'openai_chat', enabled: true,
        availableModels: modelIds, enabledModels: [], modelInfo }],
    }
    const edit = (intent: ProviderDraftIntent) => { state = applyProviderDraftIntent(state, intent) }
    const getChat = () => providerModelCandidates(state.providers[0], 'chat').map(item => item.model)
    expect(getChat()).toEqual(modelIds.slice(0, 4))
    expect(getChat().filter(model => model.includes('sonnet'))).toEqual([])

    edit({ type: 'add-models', id: 'one', models: ['sonnet', 'image', 'unknown'], connectionId: 'key-1' })
    expect(getChat()).toEqual(modelIds.slice(0, 5))
    expect(providerModelCandidates(state.providers[0]).map(item => item.model)).toEqual(modelIds)
    edit({ type: 'remove-model', id: 'one', model: 'sonnet', connectionId: 'key-1' })
    expect(getChat()).toEqual(modelIds.slice(0, 4))
    for (const model of modelIds) edit({ type: 'remove-model', id: 'one', model, connectionId: 'key-1' })
    expect(getChat()).toEqual([])
    const provider = state.providers[0]
    edit({ type: 'update', id: 'one', updates: applyModelCatalog(provider, { models: modelIds, modelInfo, capabilities: {} }, 'key-1') })
    state = JSON.parse(JSON.stringify(state)) as Settings
    expect(getChat()).toEqual([])
    expect(state.providers[0].connections?.[0]).toMatchObject({ enabledModels: [], enabledModelsConfigured: true, availableModels: modelIds })
  })

  it('preserves same-name source bindings and requires explicit confirmation for unknown models', () => {
    let state = settings()
    state.providers[0] = { ...state.providers[0], enabledModels: ['shared'], connections: ['a', 'b'].map(id => ({
      id, label: 'Work', apiKey: 'fixture-' + id, apiFormat: 'openai_chat', enabled: true,
      availableModels: ['shared'], enabledModels: ['shared'], modelInfo: { shared: { supportsChat: true } },
    })) }
    state.defaultModels.chat = { providerId: 'one', model: 'shared', connectionId: 'b' }
    const edit = (intent: ProviderDraftIntent) => { state = applyProviderDraftIntent(state, intent) }
    const getChat = () => providerModelCandidates(state.providers[0], 'chat')
    expect(getChat().map(item => item.connectionLabel)).toEqual(['Work (Key 1)', 'Work (Key 2)'])
    edit({ type: 'remove-model', id: 'one', model: 'shared', connectionId: 'a' })
    expect(getChat().map(item => item.connectionId)).toEqual(['b'])
    expect(state.defaultModels.chat).toEqual({ providerId: 'one', model: 'shared', connectionId: 'b' })
    edit({ type: 'add-model', id: 'one', model: 'private-model', connectionId: 'b' })
    expect(getChat().map(item => item.model)).toEqual(['shared'])
    edit({ type: 'add-model', id: 'one', model: 'private-model', connectionId: 'b', confirmChat: true })
    expect(getChat().map(({ connectionId, model }) => [connectionId, model])).toEqual([['b', 'shared'], ['b', 'private-model']])
    const provider = state.providers[0]
    edit({ type: 'update', id: 'one', updates: applyModelCatalog(provider, { models: ['shared'],
      modelInfo: { shared: { supportsChat: true } }, capabilities: {}, }, 'b') })
    expect(getChat().map(item => item.model)).toEqual(['shared', 'private-model'])
    edit({ type: 'update', id: 'one', updates: { connections: state.providers[0].connections?.slice().reverse().map(connection => ({
      ...connection, enabled: connection.id !== 'b',
    })) } })
    expect(getChat()).toEqual([])
  })
  it('keeps edits and directory protocols scoped to the selected model source', () => {
    let state = settings()
    state.providers[0] = { ...state.providers[0], connections: ['a', 'b'].map(id => ({
      id, label: id, apiKey: 'fixture-' + id, apiFormat: 'auto', enabled: true,
      availableModels: ['m1'], enabledModels: ['m1'],
      modelOverrides: { m1: { supportsChat: true, maxOutput: 500 } },
    })) }
    const modelInfo = { m1: { supportsChat: false, purpose: 'unknown', advertisedProtocols: ['openai_chat', 'openai_responses'] } }
    const updates = applyModelCatalog(state.providers[0], { models: ['m1'], modelInfo, capabilities: {} }, 'b')
    state = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates })
    state = applyProviderDraftIntent(state, { type: 'save-override', id: 'one', model: 'm1', connectionId: 'b', info: { maxOutput: 800 } })
    expect(providerModelCandidates(state.providers[0], 'chat').map(({ info }) => info.maxOutput)).toEqual([500, 800])
    state = applyProviderDraftIntent(state, { type: 'reset-override', id: 'one', model: 'm1', connectionId: 'b' })
    const sources = state.providers[0].connections
    expect(sources?.[0].modelOverrides?.m1).toMatchObject({ maxOutput: 500 })
    expect(sources?.[1].modelOverrides?.m1).toMatchObject({ supportsChat: true })
    expect(sources?.[1].modelOverrides?.m1.maxOutput).toBeUndefined()
    expect(sources?.[1].modelInfo?.m1.advertisedProtocols).toEqual(['openai_chat', 'openai_responses'])
  })

})

it('invalidates only the replaced catalog and clears auxiliary bindings only on the selected source', () => {
  let state = settings()
  const sources = ['a', 'b'].map(id => ({ id, enabled: true, label: '', apiKey: 'fixture-' + id,
    enabledModels: ['m1'], availableModels: ['m1'], apiFormat: 'auto' as const,
    modelInfo: { m1: { advertisedProtocols: ['gemini'] } },
  }))
  state.providers[0].connections = sources
  state.translatorConnectionId = 'b'
  state.lens.connectionId = 'b'
  state.screenshotTranslation = { ...state.screenshotTranslation, model: 'm1', connectionId: 'b' }
  state = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates: { connections: [
    { ...sources[0], apiKey: 'fixture-replaced' }, sources[1],
  ] } })
  expect(state.providers[0].connections?.map(row => row.modelInfo)).toEqual([undefined, sources[1].modelInfo])
  state = applyProviderDraftIntent(state, { type: 'remove-model', id: 'one', model: 'm1', connectionId: 'a' })
  expect([state.lens.connectionId, state.translatorConnectionId, state.screenshotTranslation.connectionId]).toEqual(['b', 'b', 'b'])
  const deleted = applyProviderDraftIntent(state, { type: 'delete', id: 'one' })
  expect([deleted.lens.providerId, deleted.translatorProviderId, deleted.screenshotTranslation.providerId]).toEqual(['one', 'one', 'one'])
  state = applyProviderDraftIntent(state, { type: 'remove-model', id: 'one', model: 'm1', connectionId: 'b' })
  expect([state.lens.connectionId, state.translatorConnectionId, state.screenshotTranslation.connectionId]).toEqual([undefined, undefined, undefined])
  expect([state.lens.model, state.translatorModel, state.screenshotTranslation.model]).toEqual(['', '', ''])
})

it('keeps API Key catalogs out of OAuth and drops only the previous account discovery on reauthorization', () => {
  let state = settings()
  const connections = ['a', 'b'].map(id => ({ id, label: id, apiKey: 'fixture-' + id, enabled: true,
    apiFormat: 'auto' as const, enabledModels: ['m1'], availableModels: ['m1'], modelInfo: { m1: { supportsChat: true } },
  }))
  const provider = state.providers[0]
  provider.connections = connections
  provider.request = { ...provider.request, oauth: { provider: 'kimi', credentialId: 'account-1' } }
  provider.availableModels = ['m2']
  provider.enabledModels = ['m2']
  provider.modelInfo = { m2: { supportsChat: true } }
  expect(providerModelCandidates(provider, 'chat').map(row => [row.model, row.connectionId])).toEqual([['m2', undefined]])
  state = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates: {
    request: { ...provider.request, oauth: { provider: 'kimi', credentialId: 'account-2' } },
  } })
  expect(state.providers[0].availableModels).toEqual([])
  expect(state.providers[0].modelInfo).toBeUndefined()
  expect(state.providers[0].connections).toEqual(connections)
  expect(providerModelCandidates(state.providers[0], 'chat')).toEqual([])
  state = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates: {
    request: { ...provider.request, oauth: null }, enabledModels: ['m1'], availableModels: ['m1'],
  } })
  expect(providerModelCandidates(state.providers[0], 'chat').map(row => row.connectionId)).toEqual(['a', 'b'])
})

it('keeps explicit API Key selections when removing the same model from the OAuth account', () => {
  const state = settings()
  const provider = state.providers[0]
  provider.request = { ...provider.request, oauth: { provider: 'kimi', credentialId: 'account' } }
  provider.connections = [{ id: 'key-a', apiKey: 'fixture-key', label: '', enabled: true,
    apiFormat: 'auto', enabledModels: ['m1', 'm2'], availableModels: ['m1', 'm2'],
  }]
  const selection = { providerId: 'one', model: 'm1', connectionId: 'key-a' }
  state.defaultModels.chat = selection
  state.defaultModels.vision = { providerId: 'one', model: 'M1' }
  state.translatorConnectionId = selection.connectionId
  state.screenshotTranslation = { ...state.screenshotTranslation, ...selection }
  state.lens = { ...state.lens, ...selection }

  const accountEdited = applyProviderDraftIntent(state, { type: 'remove-model', id: 'one', model: 'm1' })
  expect(accountEdited.providers[0].enabledModels).toEqual(['m2'])
  expect(accountEdited.providers[0].connections).toEqual(provider.connections)
  expect(accountEdited.defaultModels.chat).toEqual(selection)
  expect(accountEdited.defaultModels.vision).toEqual({ providerId: 'one', model: 'm2' })
  expect(accountEdited.lens).toMatchObject(selection)
  expect(accountEdited.screenshotTranslation).toMatchObject(selection)
  expect([accountEdited.translatorProviderId, accountEdited.translatorModel, accountEdited.translatorConnectionId]).toEqual(['one', 'm1', 'key-a'])

  expect(applyProviderDraftIntent(accountEdited, { type: 'remove-model', id: 'one', model: 'm2', connectionId: 'key-a' })).toBe(accountEdited)
  const accountEmptied = applyProviderDraftIntent(accountEdited, { type: 'remove-model', id: 'one', model: 'm2' })
  expect(accountEmptied.defaultModels.vision).toEqual({ providerId: 'one', model: '' })
  expect(accountEmptied.providers[0].connections).toEqual(provider.connections)

  const keyMode = applyProviderDraftIntent(accountEmptied, { type: 'update', id: 'one', updates: {
    request: { ...provider.request, oauth: null },
  } })
  const keyEdited = applyProviderDraftIntent(keyMode, { type: 'remove-model', id: 'one', model: 'm1', connectionId: 'key-a' })
  expect(keyEdited.providers[0].connections?.[0].enabledModels).toEqual(['m2'])
  expect(keyEdited.defaultModels.chat).toEqual({ providerId: '', model: '' })
  expect([keyEdited.lens.connectionId, keyEdited.screenshotTranslation.connectionId, keyEdited.translatorConnectionId])
    .toEqual([undefined, undefined, undefined])
})

it('invalidates protocol info when the last legacy key is removed', () => {
  const state = settings()
  state.providers[0].apiKeys = ['fixture-key']
  state.providers[0].modelInfo = { m1: { advertisedProtocols: ['gemini'] } }
  const next = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates: { apiKeys: [] } })
  expect(next.providers[0].modelInfo).toBeUndefined()
})

it('merges concurrent protocol test results into the same draft and ignores replaced credentials', () => {
  const state = settings()
  const provider = state.providers[0]
  provider.baseUrl = 'https://example.test/v1'
  provider.connections = ['a', 'b'].map(id => ({
    id, label: id, apiFormat: 'auto', apiKey: 'fixture-' + id, enabled: true, availableModels: ['m1'], enabledModels: ['m1'],
  }))
  const result = { type: 'verified-model', provider, connectionId: 'b', model: 'm1', protocol: 'openai_responses' } as const
  let next = applyProviderDraftIntent(state, result)
  next = applyProviderDraftIntent(next, { ...result, connectionId: 'a', protocol: 'anthropic_messages' })
  expect(next.providers[0].connections?.map(c => c.modelInfo?.m1.verifiedProtocol)).toEqual(['anthropic_messages', 'openai_responses'])
  next = applyProviderDraftIntent(next, { type: 'update', id: 'one', updates: {
    connections: next.providers[0].connections?.map(row => row.id === 'b' ? { ...row, apiKey: 'replacement' } : row),
  } })
  expect(applyProviderDraftIntent(next, result)).toBe(next)
  expect(next.providers[0].connections?.[1].modelInfo).toBeUndefined()
})

it('does not restore legacy request adaptation when switching back to manual Chat in a draft', () => {
  let state = settings()
  state.providers[0].connections = [{ id: 'a', enabled: true, label: '', apiKey: 'fixture-a',
    enabledModels: [], availableModels: [], apiFormat: 'openai_chat', legacyChatRouting: true }]
  for (const apiFormat of ['auto', 'openai_chat'] as const) {
    state = applyProviderDraftIntent(state, { type: 'update', id: 'one', updates: {
      connections: state.providers[0].connections?.map(row => ({ ...row, apiFormat })),
    } })
    expect(state.providers[0].connections?.[0].legacyChatRouting).toBe(false)
  }
})
