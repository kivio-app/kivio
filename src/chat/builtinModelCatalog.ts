import { useCallback, useEffect, useMemo, useState, useSyncExternalStore, type RefObject } from 'react'
import { environmentReadScope, environmentView, subscribeReadScope } from '../api/environmentView'
import type { ModelProvider, Settings } from '../api/tauri'
import { getSettingsCached, peekSettings, subscribeSettings, updateSettingsCached } from '../api/settingsCache'
import { notifyError } from '../components/appNoticeStore'
import { providerConnectionLabel, providerModelCandidates } from '../data/modelCatalog'
import { isProviderEnabled } from '../settings/public/providers'

export type CatalogModel = {
  model: string
  connectionId?: string
  connectionLabel?: string
  connectionNumber?: number
  protocol?: string
}

/** 新收藏包含稳定连接 ID。旧版键按首个冒号切分，模型名本身可以带冒号。 */
export const favKey = (providerId: string, model: string, connectionId?: string) =>
  connectionId ? JSON.stringify([providerId, connectionId, model]) : `${providerId}:${model}`

const parseFavKey = (key: string): { providerId: string; connectionId?: string; model: string } | null => {
  if (key.startsWith('[')) {
    try {
      const parsed: unknown = JSON.parse(key)
      if (!Array.isArray(parsed) || parsed.length !== 3 || !parsed.every(value => typeof value === 'string' && value)) return null
      const [providerId, connectionId, model] = parsed as [string, string, string]
      return { providerId, connectionId, model }
    } catch {
      return null
    }
  }
  const separator = key.indexOf(':')
  if (separator <= 0 || separator === key.length - 1) return null
  return { providerId: key.slice(0, separator), model: key.slice(separator + 1) }
}

export type CatalogProvider = { provider: ModelProvider; models: CatalogModel[] }
export type FavoriteModelEntry = CatalogModel & { key: string; providerId: string; providerName: string }

export interface BuiltinModelCatalog {
  status: 'loading' | 'ready' | 'failed'
  retry: () => void
  providers: ModelProvider[]
  visibleProviders: CatalogProvider[]
  currentProvider: ModelProvider | undefined
  favorites: string[]
  favoriteEntries: FavoriteModelEntry[]
  favoriteProviderIds: string[]
  toggleFavorite: (providerId: string, model: string, connectionId: string | undefined, errorMessage: string) => void
  toggleProviderFavorite: (providerId: string, errorMessage: string) => void
}

/** 备注与序号只用于展示。重名时同时显示备注和当前序号，连接 ID 始终用于提交。 */
export function modelConnectionLabel(provider: ModelProvider | undefined, connectionId?: string | null) {
  const connections = provider?.connections ?? []
  const position = connections.findIndex(connection => connection.id === connectionId)
  if (position < 0) return undefined
  return { label: providerConnectionLabel(connections, position), number: position + 1 }
}

function buildCatalogProviders(providers: ModelProvider[]): CatalogProvider[] {
  return providers.filter(isProviderEnabled).flatMap(provider => {
    const connections = new Map(provider.connections?.map((connection, index) => [connection.id, {
      number: index + 1, format: connection.apiFormat,
    }]))
    const models = providerModelCandidates(provider, 'chat').map(candidate => {
      const source = candidate.connectionId ? connections.get(candidate.connectionId) : undefined
      const format = source?.format ?? provider.apiFormat
      return {
        model: candidate.model,
        connectionId: candidate.connectionId,
        connectionLabel: candidate.connectionLabel,
        connectionNumber: source?.number,
        protocol: format === 'auto' ? candidate.info.protocolHint ?? format : format,
      }
    })
    return models.length ? [{ provider, models }] : []
  })
}

function resolveFavoriteEntries(keys: string[], providers: CatalogProvider[]): FavoriteModelEntry[] {
  const seen = new Set<string>()
  return keys.flatMap(key => {
    const parsed = parseFavKey(key)
    if (!parsed) return []
    const entry = providers.find(item => item.provider.id === parsed.providerId)
    if (!entry) return []
    const connections = entry.provider.request?.oauth ? [] : entry.provider.connections ?? []
    // 旧收藏没有来源，只关联能唯一确认的连接。禁用其他连接不会改变归属。
    const explicitSources = connections.filter(connection => connection.enabledModels.includes(parsed.model)
      || connection.availableModels.includes(parsed.model))
    const legacyId = connections.length === 1 ? connections[0].id
      : explicitSources.length === 1 ? explicitSources[0].id : undefined
    const model = entry.models.find(choice => choice.model === parsed.model
      && choice.connectionId === (parsed.connectionId ?? legacyId))
    if (!model) return []
    const identity = favKey(entry.provider.id, model.model, model.connectionId)
    if (seen.has(identity)) return []
    seen.add(identity)
    return [{ ...model, key, providerId: entry.provider.id, providerName: entry.provider.name }]
  })
}

type FavoriteField = 'favoriteModels' | 'favoriteProviders'
type FavoriteChange = {
  revision: number
  field: FavoriteField
  key: string
  remove: readonly string[]
  active: boolean
}

let pendingFavorites: FavoriteChange[] = []
const favoriteListeners = new Set<() => void>()
const favoriteWrites = new Map<number, Promise<void>>()

const subscribeFavorites = (notify: () => void) => {
  favoriteListeners.add(notify)
  return () => { favoriteListeners.delete(notify) }
}
const getPendingFavorites = () => pendingFavorites

function applyFavoriteChange(keys: string[], change: FavoriteChange) {
  const next = keys.filter(key => !change.remove.includes(key))
  if (change.active) next.push(change.key)
  return next
}

function displayedFavorites(keys: string[] | undefined, field: FavoriteField, revision: number, pending: FavoriteChange[]) {
  return pending.reduce((current, change) => change.field === field && change.revision === revision
    ? applyFavoriteChange(current, change) : current, keys ?? [])
}

/** 多个选择器共用待保存修改。同一环境按点击顺序写回，失败只撤销对应操作。 */
function saveFavoriteChange(change: FavoriteChange, errorMessage: string) {
  pendingFavorites = [...pendingFavorites, change]
  favoriteListeners.forEach(notify => notify())
  const previous = favoriteWrites.get(change.revision) ?? Promise.resolve()
  const write = previous.then(async () => {
    if (change.revision !== environmentView().revision) return
    await updateSettingsCached(current => ({
      ...current,
      [change.field]: applyFavoriteChange(current[change.field] ?? [], change),
    }))
  }).catch(() => {
    if (change.revision === environmentView().revision) notifyError(errorMessage)
  }).finally(() => {
    pendingFavorites = pendingFavorites.filter(item => item !== change)
    if (favoriteWrites.get(change.revision) === write) favoriteWrites.delete(change.revision)
    favoriteListeners.forEach(notify => notify())
  })
  favoriteWrites.set(change.revision, write)
}

/** 订阅宿主设置，目录与收藏共享同一份已确认数据。 */
export function useBuiltinModelCatalog(currentProviderId: string): BuiltinModelCatalog {
  const session = useSyncExternalStore(subscribeReadScope, environmentReadScope)
  const pending = useSyncExternalStore(subscribeFavorites, getPendingFavorites)
  const revision = environmentView().revision
  const [loadedSession, setLoadedSession] = useState(session)
  const cached = peekSettings()
  const [settings, setSettings] = useState<Settings | null>(cached ?? null)
  const [status, setStatus] = useState<BuiltinModelCatalog['status']>(cached ? 'ready' : 'loading')
  if (loadedSession !== session) {
    setLoadedSession(session)
    setSettings(cached ?? null)
    setStatus(cached ? 'ready' : 'loading')
  }
  const loadSettings = useCallback(async () => {
    if (session !== environmentReadScope() || revision !== environmentView().revision) return
    const existing = peekSettings()
    if (!existing) setStatus('loading')
    try {
      const next = existing ?? await getSettingsCached()
      if (session !== environmentReadScope() || revision !== environmentView().revision) return
      setSettings(peekSettings() ?? next)
      setStatus('ready')
    } catch (err) {
      if (session !== environmentReadScope() || revision !== environmentView().revision) return
      console.error('Failed to load providers:', err)
      setSettings(null)
      setStatus('failed')
    }
  }, [revision, session])

  useEffect(() => {
    void loadSettings()
    return subscribeSettings(next => {
      if (session !== environmentReadScope() || revision !== environmentView().revision) return
      setSettings(next)
      setStatus('ready')
    })
  }, [loadSettings, revision, session])

  const providers = settings?.providers
  const visibleProviders = useMemo(() => buildCatalogProviders(providers ?? []), [providers])
  const currentProvider = providers?.find(provider => provider.id === currentProviderId)
  const favorites = useMemo(() => displayedFavorites(settings?.favoriteModels, 'favoriteModels', revision, pending), [settings?.favoriteModels, revision, pending])
  const favoriteProviderIds = useMemo(() => displayedFavorites(settings?.favoriteProviders, 'favoriteProviders', revision, pending), [settings?.favoriteProviders, revision, pending])
  const favoriteEntries = useMemo(() => resolveFavoriteEntries(favorites, visibleProviders), [favorites, visibleProviders])

  function toggleFavorite(providerId: string, model: string, connectionId: string | undefined, errorMessage: string) {
    if (revision !== environmentView().revision) return
    const current = displayedFavorites((peekSettings() ?? settings)?.favoriteModels, 'favoriteModels', revision, pendingFavorites)
    const key = favKey(providerId, model, connectionId)
    const legacyKey = favKey(providerId, model)
    const includesLegacy = Boolean(connectionId) && current.includes(legacyKey)
      && resolveFavoriteEntries([legacyKey], visibleProviders)[0]?.connectionId === connectionId
    saveFavoriteChange({
      revision, field: 'favoriteModels', key, remove: includesLegacy ? [key, legacyKey] : [key],
      active: !current.includes(key) && !includesLegacy,
    }, errorMessage)
  }

  function toggleProviderFavorite(providerId: string, errorMessage: string) {
    if (revision !== environmentView().revision) return
    const current = displayedFavorites((peekSettings() ?? settings)?.favoriteProviders, 'favoriteProviders', revision, pendingFavorites)
    saveFavoriteChange({
      revision, field: 'favoriteProviders', key: providerId, remove: [providerId], active: !current.includes(providerId),
    }, errorMessage)
  }

  return {
    status, retry: loadSettings, providers: providers ?? [], visibleProviders, currentProvider,
    favorites, favoriteEntries, favoriteProviderIds, toggleFavorite, toggleProviderFavorite,
  }
}

/**
 * 菜单里的模型行：外层管悬停与选中洗色，里层按钮管尺寸。内置与外部 CLI 列表共用。
 * `enterTarget`：搜索时回车会选中的那一行，预先铺上悬停色作提示。
 */
export function modelRowClass(enterTarget = false, selected = false): string {
  // 类名写全：Tailwind 只识别源码里完整出现的字符串，不能拼接。
  if (selected && !enterTarget) {
    return 'group flex w-full items-center rounded-lg pr-1 transition-colors bg-[color-mix(in_srgb,var(--accent)_8%,transparent)] hover:bg-[color-mix(in_srgb,var(--accent)_11%,transparent)] has-[:focus-visible]:bg-[color-mix(in_srgb,var(--accent)_11%,transparent)]'
  }
  return enterTarget
    ? 'group flex w-full items-center rounded-lg pr-1 transition-colors bg-[color-mix(in_srgb,var(--text)_6%,transparent)]'
    : 'group flex w-full items-center rounded-lg pr-1 transition-colors hover:bg-[color-mix(in_srgb,var(--text)_5%,transparent)] has-[:focus-visible]:bg-[color-mix(in_srgb,var(--text)_5%,transparent)]'
}

export function modelRowButtonClass(selected: boolean): string {
  return `kv-menu-row kv-menu-row--lg min-w-0 flex-1 outline-none ${selected ? 'font-medium text-[var(--text)]' : 'text-neutral-700'}`
}

/** 打开时（鼠标触发）把焦点放进搜索框；键盘打开由 usePopoverMenu 落到当前项。 */
export function useAutoFocusSearch(enabled: boolean, ref: RefObject<HTMLInputElement>) {
  useEffect(() => {
    if (!enabled) return
    const frame = requestAnimationFrame(() => ref.current?.focus({ preventScroll: true }))
    return () => cancelAnimationFrame(frame)
  }, [enabled, ref])
}

/** 打开列表时把当前模型滚到视野中间（当前项在第三组时，一打开就能看到它）。当前项随目录加载后也应可见。 */
export function useRevealCurrentRow(ref: RefObject<HTMLElement>, rowIdentity?: unknown) {
  useEffect(() => {
    const list = ref.current
    const current = list?.querySelector<HTMLElement>('[aria-current="true"]')
    if (!list || !current) return
    // 只移动模型列表。scrollIntoView 也会滚动承载弹层的聊天主区。
    const row = current.getBoundingClientRect()
    const bounds = list.getBoundingClientRect()
    list.scrollTop += row.top - bounds.top + (row.height - bounds.height) / 2
  }, [ref, rowIdentity])
}
