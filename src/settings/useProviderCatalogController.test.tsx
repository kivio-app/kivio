import { act, renderHook } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ModelProvider } from '../api/tauri'
import { useProviderCatalogController } from './useProviderCatalogController'

function provider(overrides: Partial<ModelProvider> = {}): ModelProvider {
  return {
    id: 'one', name: 'One', enabled: true, baseUrl: 'https://one.test',
    apiFormat: 'openai_chat', apiKeys: ['secret'], availableModels: [], enabledModels: [],
    modelOverrides: { m1: { maxOutput: 100 } },
    ...overrides,
  } as ModelProvider
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail })
  return { promise, resolve, reject }
}

describe('useProviderCatalogController', () => {
  it('merges a late catalog into the current provider without undoing newer model overrides', async () => {
    const pending = deferred<{ models: string[]; capabilities: Record<string, { videoInput: boolean }> }>()
    let current = provider()
    const applied = vi.fn((updates: Partial<ModelProvider>) => { current = { ...current, ...updates } })
    const fetch = vi.fn(() => pending.promise)
    const { result } = renderHook(() => useProviderCatalogController({
      fetch,
      getProvider: () => current,
      apply: (_id, derive) => applied(derive(current)),
    }))
    let request!: Promise<boolean>
    act(() => { request = result.current.fetchModels('one') })
    current = provider({ modelOverrides: { m1: { maxOutput: 200 } } })
    await act(async () => {
      pending.resolve({ models: ['m1'], capabilities: { m1: { videoInput: true } } })
      await request
    })

    expect(current.modelOverrides?.m1).toMatchObject({ maxOutput: 200, advertisedVideoInput: true })
    expect(current.availableModels).toEqual(['m1'])
    expect(result.current.fetchingProviderIds.size).toBe(0)
  })

  it('discards a late catalog when the provider connection changed or was removed', async () => {
    const pending = deferred<{ models: string[]; capabilities: Record<string, never> }>()
    let current: ModelProvider | null = provider()
    const applied = vi.fn()
    const { result } = renderHook(() => useProviderCatalogController({
      fetch: () => pending.promise,
      getProvider: () => current,
      apply: applied,
    }))
    let request!: Promise<boolean>
    act(() => { request = result.current.fetchModels('one') })
    current = provider({ baseUrl: 'https://changed.test' })
    await act(async () => { pending.resolve({ models: ['stale'], capabilities: {} }); await request })
    expect(applied).not.toHaveBeenCalled()
    expect(result.current.error).toBe('')
  })

  it('does not surface a late fetch error for a deleted provider', async () => {
    const pending = deferred<{ models: string[]; capabilities: Record<string, never> }>()
    let current: ModelProvider | null = provider()
    const fetch = vi.fn(() => pending.promise)
    const { result } = renderHook(() => useProviderCatalogController({
      fetch,
      getProvider: () => current,
      apply: vi.fn(),
    }))
    let request!: Promise<boolean>
    await act(async () => { request = result.current.fetchModels('one') })
    expect(fetch).toHaveBeenCalledOnce()
    current = null
    await act(async () => { pending.reject(new Error('network failed')); await request })
    expect(result.current.error).toBe('')
  })
})


it('bounds concurrent refreshes and retains a failed connection’s cached catalog', async () => {
  const connections = Array.from({ length: 6 }, (_, index) => ({
    id: 'key-' + index, label: '', apiKey: 'fixture-' + index, baseUrl: 'https://key-' + index + '.test',
    apiFormat: 'openai_chat' as const, enabled: index !== 5, availableModels: ['cached-' + index], enabledModels: [],
  }))
  let current = provider({ connections })
  let active = 0
  let peak = 0
  const fetch = vi.fn(async (_id: string, input?: { apiKeys: string[]; connectionId?: string }) => {
    active++
    peak = Math.max(peak, active)
    await new Promise(resolve => setTimeout(resolve, 5))
    active--
    if (input?.connectionId === 'key-1') throw new Error('Rejected ' + input.apiKeys[0])
    return { models: ['new-' + input?.connectionId], capabilities: {} }
  })
  const { result } = renderHook(() => useProviderCatalogController({
    fetch, getProvider: () => current, apply: (_id, derive) => { current = { ...current, ...derive(current) } },
  }))
  await act(async () => { expect(await result.current.fetchModels('one')).toBe(true) })
  expect(peak).toBe(4)
  expect(fetch.mock.calls.map(([, input]) => input?.connectionId)).toEqual(['key-0', 'key-1', 'key-2', 'key-3', 'key-4'])
  expect(current.connections?.[1].availableModels).toEqual(['cached-1'])
  expect(result.current.getStatus(current, 'key-1')).toEqual({ kind: 'failed', message: 'Rejected [redacted]' })
  expect(result.current.getStatus(current, 'key-4')).toEqual({ kind: 'ready', count: 1 })
  expect(result.current.error).toBe('')
  await act(async () => { expect(await result.current.fetchModels('one', 'key-4')).toBe(true) })
  expect(fetch.mock.lastCall?.[1]).toMatchObject({ connectionId: 'key-4', baseUrl: 'https://key-4.test' })
  expect(fetch).toHaveBeenCalledTimes(6)
})

it('merges concurrent results at commit time and ignores drafts changed before commit', async () => {
  const source = provider({ connections: ['a', 'b', 'c'].map(id => ({
    id, label: '', apiKey: 'fixture-' + id, availableModels: [], enabledModels: [], enabled: true, apiFormat: 'auto',
  })) })
  const pending: ((current: ModelProvider) => Partial<ModelProvider>)[] = []
  const { result } = renderHook(() => useProviderCatalogController({
    getProvider: () => source,
    fetch: async (_, input) => ({ models: ['model-' + input?.connectionId], capabilities: {} }),
    apply: (_, derive) => pending.push(derive),
  }))
  await act(async () => { await result.current.fetchModels('one') })
  const edited = { ...source, connections: source.connections?.map(c => c.id === 'b' ? { ...c, apiKey: 'changed' } : c) }
  const saved = pending.reduce<ModelProvider>((current, derive) => ({ ...current, ...derive(current) }), edited)
  expect(saved.connections?.map(c => c.availableModels)).toEqual([['model-a'], [], ['model-c']])
})
