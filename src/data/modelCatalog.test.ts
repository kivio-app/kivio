import { describe, expect, it } from 'vitest'
import type { ModelProvider } from '../api/tauri'
import { applyModelCatalog } from './modelCatalog'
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

  it('uses an advertised video generator the catalog does not know, unless the user turned it off', () => {
    const catalog = { models: ['private-model'], capabilities: { 'private-model': { videoGeneration: true } } }
    const imported = applyModelCatalog(provider, catalog)
    expect(resolveModelInfo('private-model', imported.modelOverrides, provider).capabilities?.videoGeneration).toBe(true)
    const off = applyModelCatalog({ ...provider, modelOverrides: {
      'private-model': { capabilities: { videoGeneration: false } },
    } }, catalog)
    expect(resolveModelInfo('private-model', off.modelOverrides, provider).capabilities?.videoGeneration).toBe(false)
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
})

it('refreshes advertised levels separately from manual selections and old host responses', () => {
  const previous = {
    ...provider,
    modelOverrides: {
      'known-video': { reasoningEfforts: ['high'], advertisedReasoningEfforts: ['low'] },
      old: { advertisedReasoningEfforts: ['max'] },
      off: { reasoningEfforts: [] },
    },
  }
  const models = ['known-video', 'new', 'off', 'none']
  const levels = ['low', 'medium', 'high', 'xhigh', 'max']
  const catalog = { models, capabilities: {} }
  const imported = applyModelCatalog(previous, {
    ...catalog, reasoningEfforts: { 'known-video': levels, new: levels, off: levels, none: [], hidden: levels },
  })
  const overrides = imported.modelOverrides
  expect(overrides).not.toHaveProperty('hidden')
  expect(overrides).not.toHaveProperty('old')
  expect(overrides?.['known-video']?.advertisedReasoningEfforts).toEqual(levels)
  expect(resolveModelInfo('known-video', overrides).reasoningEfforts).toEqual(['high'])
  expect(resolveModelInfo('new', overrides)).toMatchObject({ reasoningEfforts: levels, capabilities: { reasoning: true } })
  expect(resolveModelInfo('off', overrides).reasoningEfforts).toEqual([])
  expect(resolveModelInfo('none', overrides).reasoningEfforts).toEqual([])
  expect(applyModelCatalog({ ...previous, ...imported }, catalog).modelOverrides).toEqual(overrides)
  expect(applyModelCatalog({ ...previous, ...imported }, { ...catalog, reasoningEfforts: {} }).modelOverrides)
    .toEqual({ 'known-video': { reasoningEfforts: ['high'] }, off: { reasoningEfforts: [] } })
  expect(previous.modelOverrides['known-video'].advertisedReasoningEfforts).toEqual(['low'])
})
