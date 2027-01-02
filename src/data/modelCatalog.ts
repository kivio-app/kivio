import type { ModelProvider, api } from '../api/tauri'

/** Import advertised capabilities while preserving explicit per-model settings. */
export function applyModelCatalog(provider: ModelProvider, catalog: Awaited<ReturnType<typeof api.fetchModelCatalog>>): Pick<ModelProvider, 'availableModels' | 'modelOverrides'> {
  const modelOverrides = { ...provider.modelOverrides }
  // Missing field means an older host. An empty map from an updated host
  // invalidates stale declarations without touching manual choices.
  if (catalog.reasoningEfforts) {
    for (const [id, info] of Object.entries(modelOverrides)) {
      if (info.advertisedReasoningEfforts === undefined) continue
      const next = { ...info }
      delete next.advertisedReasoningEfforts
      if (Object.values(next).some(v => v != null)) modelOverrides[id] = next
      else delete modelOverrides[id]
    }
    for (const id of catalog.models) {
      const levels = catalog.reasoningEfforts[id]
      if (Array.isArray(levels)) modelOverrides[id] = { ...modelOverrides[id], advertisedReasoningEfforts: levels }
    }
  }
  for (const [id, capabilities] of Object.entries(catalog.capabilities)) {
    const existing = modelOverrides[id]
    modelOverrides[id] = { ...existing, advertisedVideoInput: capabilities.videoInput, advertisedVideoGeneration: capabilities.videoGeneration }
  }
  for (const [id, displayName] of Object.entries(catalog.displayNames ?? {})) {
    modelOverrides[id] = { ...modelOverrides[id], advertisedDisplayName: displayName }
  }
  return { availableModels: catalog.models, modelOverrides }
}

/** Plan model IDs are used for requests; OpenAI supplies names for people. */
export function providerModelLabel(model: string, provider?: ModelProvider): string {
  if (provider?.request?.oauth?.provider !== 'chatgpt') return model
  const info = provider.modelOverrides?.[model]
  return info?.displayName || info?.advertisedDisplayName || model
}
