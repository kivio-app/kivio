import { useCallback, useEffect, useRef, useState } from 'react'
import { type api, type ModelProvider } from '../api/tauri'
import { runPool } from '../components/providerModelTestPool'
import { applyModelCatalog, providerCatalogConnections, providerConnectionInput, redactProviderKey } from '../data/modelCatalog'
import { stableStringify } from './utils'

export interface ProviderCatalogPort {
  fetch: typeof api.fetchModelCatalog
  getProvider(id: string): ModelProvider | null | undefined
  apply(id: string, derive: (current: ModelProvider) => Partial<ModelProvider>): void
}

export type ProviderCatalogStatus =
  | { kind: 'fetching' }
  | { kind: 'ready'; count: number }
  | { kind: 'failed'; message: string }

type SourceId = string | undefined
const sourceKey = (providerId: string, id?: string) => JSON.stringify([providerId, id])

function catalogInput(provider: ModelProvider, id: SourceId) {
  if (!id) return !provider.request?.oauth && provider.connections?.length ? undefined : providerConnectionInput(provider)
  const connection = providerCatalogConnections(provider).find(item => item.id === id)
  return connection ? providerConnectionInput(provider, connection) : undefined
}

/** 独立合并成功目录，忽略已删除、停用或换了连接配置的迟到结果。 */
export function useProviderCatalogController(port: ProviderCatalogPort) {
  const portRef = useRef(port)
  portRef.current = port
  const live = useRef(true)
  const inFlight = useRef(new Map<string, { identity: string; request: Promise<boolean> }>())
  const [fetchingProviderIds, setFetchingProviderIds] = useState<ReadonlySet<string>>(new Set())
  const [statuses, setStatuses] = useState(new Map<string, { identity: string; status: ProviderCatalogStatus }>())
  const [error, setError] = useState('')

  const fetchModels = useCallback((providerId: string, connectionId?: string): Promise<boolean> => {
    const provider = portRef.current.getProvider(providerId)
    if (!provider) return Promise.resolve(false)
    const ids: SourceId[] = connectionId ? [connectionId]
      : !provider.request?.oauth && provider.connections?.length ? providerCatalogConnections(provider).map(connection => connection.id) : [undefined]
    const targets = ids.flatMap(id => {
      const input = catalogInput(provider, id)
      return input ? [{ id, input, identity: stableStringify(input) }] : []
    })
    if (!targets.length) return Promise.resolve(false)
    const identity = stableStringify(targets.map(target => target.identity).sort())
    const pending = inFlight.current.get(providerId)
    if (pending?.identity === identity) return pending.request

    setError('')
    // 同供应商下一轮等待当前轮结束，避免在修改连接或重试时突破并发上限。
    const request = (pending?.request ?? Promise.resolve(false)).then(async () => {
      if (!live.current) return false
      let succeeded = 0
      let firstError = ''
      const latestTarget = (id: SourceId, expected: string) => {
        const latest = portRef.current.getProvider(providerId)
        return live.current && latest && stableStringify(catalogInput(latest, id)) === expected ? latest : undefined
      }
      const statusesFor = targets.filter(target => latestTarget(target.id, target.identity))
      setStatuses(previous => {
        const next = new Map(previous)
        for (const target of statusesFor) {
          next.set(sourceKey(providerId, target.id), { identity: target.identity, status: { kind: 'fetching' } })
        }
        return next
      })
      const setStatus = (id: SourceId, targetIdentity: string, status: ProviderCatalogStatus) => {
        setStatuses(previous => new Map(previous).set(sourceKey(providerId, id), { identity: targetIdentity, status }))
      }
      await runPool(statusesFor, 4, async ({ id, input, identity: targetIdentity }) => {
        if (!latestTarget(id, targetIdentity)) return
        try {
          const catalog = await portRef.current.fetch(providerId, input)
          const latest = latestTarget(id, targetIdentity)
          if (!latest) return
          // 同批 React 更新可能共用旧快照，必须在实际写入时合并最新的各来源目录。
          portRef.current.apply(providerId, current => stableStringify(catalogInput(current, id)) === targetIdentity
            ? applyModelCatalog(current, catalog, id) : {})
          setStatus(id, targetIdentity, { kind: 'ready', count: catalog.models.length })
          succeeded += 1
        } catch (failure) {
          if (!latestTarget(id, targetIdentity)) return
          const message = redactProviderKey(failure instanceof Error ? failure.message : String(failure), input.apiKeys)
          setStatus(id, targetIdentity, { kind: 'failed', message })
          firstError ||= message
        }
      })
      if (live.current && firstError && !succeeded && inFlight.current.get(providerId)?.request === request) setError(firstError)
      return succeeded > 0
    }).finally(() => {
      if (inFlight.current.get(providerId)?.request !== request) return
      inFlight.current.delete(providerId)
      if (live.current) setFetchingProviderIds(new Set(inFlight.current.keys()))
    })
    inFlight.current.set(providerId, { identity, request })
    setFetchingProviderIds(new Set(inFlight.current.keys()))
    return request
  }, [])

  useEffect(() => {
    live.current = true
    return () => { live.current = false }
  }, [])

  const getStatus = (provider: ModelProvider, connectionId?: string): ProviderCatalogStatus | undefined => {
    const entry = statuses.get(sourceKey(provider.id, connectionId))
    return entry && entry.identity === stableStringify(catalogInput(provider, connectionId)) ? entry.status : undefined
  }
  return { fetchingProviderIds, error, fetchModels, getStatus }
}
