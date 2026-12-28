import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from 'react'
import { api, preferredApiKey, type ModelProvider, type ProviderOAuthUsage } from '../api/tauri'
import { environmentReadScope, environmentView } from '../api/environmentView'
import { providerConnectionLabel } from '../data/modelCatalog'

type AccountUsageKind = 'kimi' | 'codex' | 'antigravity' | 'glm' | 'opencode-go' | 'minimax' | 'balance' | 'sub2api' | 'gateway'

const USAGE_FRESHNESS_MS = 60_000
const USAGE_RETRY_MS = 30_000
const USAGE_UNSUPPORTED_MS = 30 * 60_000
const USAGE_CACHE_LIMIT = 32
const USAGE_IDENTITY_LIMIT = 64

const BALANCE_HOSTS = new Set([
  'api.deepseek.com', 'api.moonshot.cn', 'api.moonshot.ai', 'api.siliconflow.cn', 'api.siliconflow.com', 'openrouter.ai',
])
const MINIMAX_HOSTS = new Set(['api.minimaxi.com', 'api.minimax.cn', 'api.minimax.io'])

/** 与 Rust `api_key_vendor` 一致：按官方端点识别 API Key 的额度来源，不认供应商名称。 */
function apiKeyUsageKind(baseUrl: string, key: string): AccountUsageKind | null {
  let url: URL
  try {
    url = new URL(baseUrl.trim())
  } catch {
    return null
  }
  if (url.protocol !== 'https:' || url.port || url.username || url.password) return null
  const host = url.hostname
  const path = url.pathname
  if ((host === 'open.bigmodel.cn' || host === 'api.z.ai') && path.startsWith('/api/coding/paas')) return 'glm'
  if (host === 'opencode.ai' && ['/zen/go', '/inference/go'].some(prefix => path === prefix || path.startsWith(`${prefix}/`))) return 'opencode-go'
  if (host === 'api.kimi.com' && path.startsWith('/coding')) return 'kimi'
  // 按量付费的 MiniMax Key（sk-api-）与 Token Plan 同一 Base URL，但没有套餐窗口。
  if (MINIMAX_HOSTS.has(host)) return key.startsWith('sk-api-') ? null : 'minimax'
  return BALANCE_HOSTS.has(host) ? 'balance' : null
}

/** 与 Rust 的用量地址规则一致，网关租户的路径前缀仍参与比较。 */
function gatewayUsageEndpoint(baseUrl: string): string | null {
  let url: URL
  try {
    url = new URL(baseUrl)
  } catch {
    return null
  }
  if (!['http:', 'https:'].includes(url.protocol) || !url.hostname || url.username || url.password) return null
  const path = url.pathname.replace(/\/+$/, '')
  const segments = path.split('/')
  let prefix = path.replace(/\/backend-api\/codex$/, '')
  for (let index = segments.length - 1; index > 0; index--) {
    if (!['v1', 'v1beta', 'v1alpha'].includes(segments[index])) continue
    const tail = segments.slice(index + 1).join('/')
    if (tail === '' || tail === 'usage' || /^(?:messages|responses|chat\/completions|models|openai)(?:\/|$)/.test(tail)) {
      prefix = segments.slice(0, index).join('/')
      break
    }
  }
  url.pathname = prefix + '/v1/usage'
  url.search = ''
  url.hash = ''
  return url.href
}

type UsageTarget = { kind: AccountUsageKind | null; credential: string; baseUrl: string; apiFormat: string; gateway?: string }

function defaultConnectionId(provider: ModelProvider): string | undefined {
  if (provider.request.oauth) return undefined
  return provider.connections?.find(item => item.enabled && item.apiKey.trim())?.id
}

function usageTarget(provider: ModelProvider, connectionId?: string | null, saved = false): UsageTarget | null {
  if (!provider.enabled) return null
  const connections = provider.connections ?? []
  const connection = connectionId != null
    ? connections.find(item => item.id === connectionId && item.enabled)
    : connections.find(item => item.enabled && item.apiKey.trim())
  if (connectionId != null && !connection) return null
  const baseUrl = connection?.baseUrl?.trim() || provider.baseUrl.trim()
  const apiFormat = connection?.apiFormat ?? provider.apiFormat
  const auth = provider.request.oauth
  if (auth) {
    if (!auth.credentialId || auth.requiresReauthorization) return null
    const kind = auth.provider === 'chatgpt' ? null : auth.provider
    return { kind, credential: auth.credentialId, baseUrl, apiFormat }
  }
  const credential = connection ? connection.apiKey.trim() : connections.length ? null : preferredApiKey(provider)
  if (!credential) return null
  const official = apiKeyUsageKind(baseUrl, credential)
  const legacy = connection?.usageProvider === 'sub2api'
  const gateway = saved && (legacy || !official) ? gatewayUsageEndpoint(baseUrl) : null
  const kind = gateway ? legacy ? 'sub2api' : 'gateway' : official
  return { kind, credential, baseUrl, apiFormat, gateway: gateway ?? undefined }
}

export function accountUsageKind(provider: ModelProvider, connectionId?: string | null): AccountUsageKind | null {
  return usageTarget(provider, connectionId)?.kind ?? null
}

/** Sub2API 的主界面明细按来源展示，已有的套餐列表只收录原有模型套餐。 */
export function isApiKeyPlanUsage(provider: ModelProvider): boolean {
  const kind = accountUsageKind(provider)
  return !provider.request.oauth && kind !== null && kind !== 'balance'
}

type UsageIdentity = {
  scope: string
  connectionId?: string | null
  provider: ModelProvider
}

const identities = new Map<string, UsageIdentity>()
let identitySerial = 0
let currentEnvironment = ''

/** 只把序号用作缓存标识。通过设置对象比较配置，凭据和服务地址不会写入标识。 */
export function accountUsageKey(provider: ModelProvider, connectionId?: string | null, saved = false): string | null {
  const target = usageTarget(provider, connectionId, saved)
  if (!target?.kind) return null
  const environment = JSON.stringify([environmentView().revision, environmentReadScope()])
  if (environment !== currentEnvironment) {
    currentEnvironment = environment
    identities.clear()
  }
  const scope = JSON.stringify([saved, provider.id, connectionId ?? defaultConnectionId(provider) ?? null])
  const { proxyMode, customHeaders } = provider.request
  for (const [key, previous] of identities) {
    if (previous.scope !== scope) continue
    const settings = previous.provider.request
    const previousTarget = usageTarget(previous.provider, previous.connectionId, saved)
    const sameHeaders = settings.customHeaders.length === customHeaders.length
      && settings.customHeaders.every((header, index) => header.key === customHeaders[index]?.key && header.value === customHeaders[index]?.value)
    if (previousTarget?.kind === target.kind && previousTarget.credential === target.credential
      && previousTarget.baseUrl === target.baseUrl && previousTarget.apiFormat === target.apiFormat
      && settings.proxyMode === proxyMode && sameHeaders) return key
    // 已保存的来源发生配置变化时，只保留新一代。设置页的 OAuth 预览保留原有独立快照行为。
    if (saved || !provider.request.oauth) identities.delete(key)
  }
  const key = String(++identitySerial)
  identities.set(key, { scope, connectionId, provider })
  return key
}

type WalletAmount = {
  balances: NonNullable<ProviderOAuthUsage['balances']>
  fetchedAt: number
}

type UsageSnapshot = {
  version?: number
  supported?: boolean
  data?: ProviderOAuthUsage
  walletAmount?: WalletAmount
  status: 'idle' | 'loading' | 'error'
  refreshAt: number
  failures: number
}
const missingUsage: UsageSnapshot = { status: 'idle', refreshAt: 0, failures: 0 }
const usageByAccount = new Map<string, UsageSnapshot>()
const pendingUsage = new Set<string>()
const subscribers = new Map<string, Set<() => void>>()
let snapshotVersion = 0
let cacheTrimScheduled = false

function trimUnusedEntries(cache: Map<string, unknown>, limit: number) {
  for (const key of cache.keys()) {
    if (cache.size <= limit) break
    if (!subscribers.has(key) && !pendingUsage.has(key)) cache.delete(key)
  }
}

function scheduleUsageCacheTrim() {
  if (cacheTrimScheduled || (identities.size <= USAGE_IDENTITY_LIMIT && usageByAccount.size <= USAGE_CACHE_LIMIT)) return
  cacheTrimScheduled = true
  // 等本轮订阅交接完成再回收。当前 Key 在渲染时先领身份，切换来源时也会与钱包候选交换订阅。
  queueMicrotask(() => {
    cacheTrimScheduled = false
    trimUnusedEntries(identities, USAGE_IDENTITY_LIMIT)
    trimUnusedEntries(usageByAccount, USAGE_CACHE_LIMIT)
  })
}

function publishUsage(key: string, value: UsageSnapshot) {
  usageByAccount.delete(key)
  usageByAccount.set(key, { ...value, version: ++snapshotVersion })
  subscribers.get(key)?.forEach(notify => notify())
  scheduleUsageCacheTrim()
}

function subscribeUsage(key: string | null, listener: () => void) {
  if (!key) return () => {}
  const listeners = subscribers.get(key) ?? new Set<() => void>()
  listeners.add(listener)
  subscribers.set(key, listeners)
  scheduleUsageCacheTrim()
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0) subscribers.delete(key)
    scheduleUsageCacheTrim()
  }
}

function activeWalletResponse(data: ProviderOAuthUsage | undefined) {
  return data?.scope === 'wallet' && !data.status && !data.accountStatus ? data : undefined
}

async function fetchUsage(key: string, load: () => Promise<ProviderOAuthUsage>, force = false) {
  if (pendingUsage.has(key)) return
  const previous = usageByAccount.get(key) ?? missingUsage
  if (!force && previous.refreshAt > Date.now()) return
  pendingUsage.add(key)
  publishUsage(key, { ...previous, status: 'loading' })
  let data: ProviderOAuthUsage | undefined
  try {
    data = await load()
  } catch {
    // 后台查询失败保留当前来源的上次读数，界面只显示已翻译的状态。
  } finally {
    pendingUsage.delete(key)
  }
  const wallet = activeWalletResponse(data)
  const emptyWallet = !!wallet && !wallet.balances?.length
  // 用量响应可更新 Key 费用。只有同一来源且账户标识一致的空钱包才沿用旧金额及其时间。
  let walletAmount = previous.walletAmount
  if (wallet?.balances?.length) {
    walletAmount = { balances: wallet.balances, fetchedAt: wallet.fetchedAt }
  } else if (data && (!emptyWallet || data.accountId !== previous.data?.accountId)) {
    walletAmount = undefined
  }
  const backoff = !data || data.status === 'unauthorized' || emptyWallet
  const failures = backoff ? Math.min(previous.failures + 1, 5) : 0
  const retryIn = backoff ? Math.min(USAGE_RETRY_MS * 2 ** (failures - 1), 300_000)
    : data?.status === 'unsupported' ? USAGE_UNSUPPORTED_MS : USAGE_FRESHNESS_MS
  publishUsage(key, {
    data: data ?? previous.data,
    walletAmount,
    supported: previous.supported || (!!data && !data.status),
    status: data ? 'idle' : 'error',
    refreshAt: Date.now() + retryIn,
    failures,
  })
}

/** 摘要与明细订阅同一个来源。前台过期时自动刷新，失败保留本连接旧读数并退避。 */
export function useAccountUsage(
  usageKey: string | null,
  provider: ModelProvider | null,
  refreshSignal = 0,
  { connectionId, saved = false }: { connectionId?: string | null; saved?: boolean } = {},
) {
  const subscribe = useCallback((listener: () => void) => subscribeUsage(usageKey, listener), [usageKey])
  const snapshot = useCallback(() => usageKey ? usageByAccount.get(usageKey) ?? missingUsage : missingUsage, [usageKey])
  const result = useSyncExternalStore(subscribe, snapshot, snapshot)
  const refreshVisible = useCallback((force: boolean) => {
    if (usageKey === null || !provider || document.visibilityState === 'hidden') return
    const load = saved
      ? () => api.providerConnectionUsage(provider.id, connectionId ?? null)
      : () => api.providerOAuthUsage(provider, connectionId)
    void fetchUsage(usageKey, load, force)
  }, [usageKey, provider, saved, connectionId])
  const refresh = useCallback(() => refreshVisible(true), [refreshVisible])
  const consumedRefresh = useRef(refreshSignal)

  useEffect(() => {
    if (!usageKey || result.status === 'loading') return
    let timer: number | undefined
    const schedule = () => {
      window.clearTimeout(timer)
      if (document.visibilityState === 'hidden') return
      const delay = result.refreshAt - Date.now()
      if (delay > 0) timer = window.setTimeout(() => refreshVisible(false), delay)
      else refreshVisible(false)
    }
    schedule()
    window.addEventListener('focus', schedule)
    document.addEventListener('visibilitychange', schedule)
    return () => {
      window.clearTimeout(timer)
      window.removeEventListener('focus', schedule)
      document.removeEventListener('visibilitychange', schedule)
    }
  }, [usageKey, refreshVisible, result.refreshAt, result.status])

  useEffect(() => {
    if (consumedRefresh.current === refreshSignal) return
    consumedRefresh.current = refreshSignal
    refresh()
  }, [refresh, refreshSignal])
  return { data: result.data, status: result.status, refresh }
}

/** 设置详情只在展示的网关配置与已保存设置一致时启用自动读数。 */
export function canDiscoverSavedWallet(provider: ModelProvider, saved: ModelProvider, connectionId?: string | null): boolean {
  if (!usageTarget(provider, connectionId, true)?.gateway || !saved.enabled) return false
  const draft = provider.connections ?? []
  const current = saved.connections ?? []
  const sameTarget = (id?: string | null) => {
    const left = usageTarget(provider, id, true)
    const right = usageTarget(saved, id, true)
    return left?.kind === right?.kind && left?.credential === right?.credential && left?.baseUrl === right?.baseUrl
  }
  return provider.request.proxyMode === saved.request.proxyMode && sameTarget(connectionId)
    && draft.length === current.length && draft.every(item => sameTarget(item.id)
      && current.some(savedItem => savedItem.id === item.id && savedItem.enabled === item.enabled))
}

export type WalletReading = WalletAmount & {
  stale: boolean
  source?: string
}

export type WalletDisplay = WalletReading | 'loading' | 'unavailable'

type WalletCandidate = { key: string; connectionId: string; label: string; preferred: boolean }

function needsWalletRetry(result: UsageSnapshot): boolean {
  const wallet = activeWalletResponse(result.data)
  return (result.status === 'error' && !result.data) || (!!wallet && !wallet.balances?.length)
}

function readWallet(result: UsageSnapshot | undefined): WalletReading | undefined {
  if (!result?.walletAmount) return
  // 查询期间仍使用上次有效金额；收到有效金额后才清除过期标记。
  return { ...result.walletAmount, stale: result.failures > 0 }
}

function sharedWallet(result: UsageSnapshot, candidates: WalletCandidate[], source?: string) {
  const ownWallet = readWallet(result)
  const data = result.data
  if (ownWallet && !data?.accountId) return { wallet: { ...ownWallet, source } }
  // 网络失败时 data 仍是同一连接的上次读数，可按原规则关联钱包。首次失败或明确拒绝不能借用。
  if (!data || data.accountStatus || data.status === 'unauthorized' || data.status === 'unconfigured') return {}
  const visible = candidates.flatMap(candidate => {
    const snapshot = usageByAccount.get(candidate.key)
    const wallet = readWallet(snapshot)
    return wallet ? [{ candidate, wallet, accountId: snapshot?.data?.accountId }] : []
  })
  if (data.accountId) {
    const matched = visible.filter(item => item.accountId === data.accountId)
      .sort((a, b) => Number(a.wallet.stale) - Number(b.wallet.stale) || b.wallet.fetchedAt - a.wallet.fetchedAt)[0]
    if (matched && (!ownWallet || (ownWallet.stale === matched.wallet.stale
      ? matched.wallet.fetchedAt > ownWallet.fetchedAt : ownWallet.stale))) {
      return { wallet: matched.wallet, candidate: matched.candidate }
    }
    return { wallet: ownWallet }
  }
  // 没有账户标识时，只有唯一可读钱包才展示为带来源的独立读数，绝不归给当前 Key。
  if (visible.length !== 1 || candidates.some(item => !usageByAccount.get(item.key)?.refreshAt)) return {}
  const [{ candidate, wallet }] = visible
  return { wallet: { ...wallet, source: candidate.label }, candidate }
}

/** 按已保存连接复用读数。每个网关最多同时预取一个相邻连接，当前 Key 的查询优先。 */
export function useSavedAccountUsage(usageKey: string | null, provider: ModelProvider | null, connectionId?: string | null) {
  const selected = useAccountUsage(usageKey, provider, 0, { connectionId, saved: true })
  const target = provider && usageKey ? usageTarget(provider, connectionId, true) : null
  const gateway = target?.gateway
  const candidates = useMemo(() => {
    if (!provider || !usageKey || !gateway) return []
    const activeId = connectionId ?? defaultConnectionId(provider)
    const all = provider.connections ?? []
    return all.flatMap((item, index): WalletCandidate[] => {
      if (item.id === activeId || usageTarget(provider, item.id, true)?.gateway !== gateway) return []
      const key = accountUsageKey(provider, item.id, true)
      return key ? [{ key, connectionId: item.id, label: providerConnectionLabel(all, index), preferred: item.usageProvider === 'sub2api' }] : []
    }).sort((a, b) => Number(b.preferred) - Number(a.preferred))
  }, [provider, connectionId, gateway, usageKey])
  const subscribe = useCallback((listener: () => void) => {
    const cleanups = candidates.map(candidate => subscribeUsage(candidate.key, listener))
    return () => cleanups.forEach(cleanup => cleanup())
  }, [candidates])
  const snapshot = useCallback(() => candidates.map(item => usageByAccount.get(item.key)?.version ?? 0).join(','), [candidates])
  const revision = useSyncExternalStore(subscribe, snapshot, snapshot)

  useEffect(() => {
    if (!provider || !candidates.length) return
    let timer: number | undefined
    const schedule = () => {
      window.clearTimeout(timer)
      if (document.visibilityState === 'hidden' || candidates.some(item => pendingUsage.has(item.key))) return
      let nextRefresh = Infinity
      for (const candidate of candidates) {
        const result = usageByAccount.get(candidate.key)
        // 钱包、暂缺金额和首次探测失败都沿用各自的到期时间，其他 Key 的配额等选中才刷新。
        if (result && !needsWalletRetry(result) && !result.walletAmount) continue
        const delay = (result?.refreshAt ?? 0) - Date.now()
        if (delay <= 0) {
          void fetchUsage(candidate.key, () => api.providerConnectionUsage(provider.id, candidate.connectionId))
          return
        }
        nextRefresh = Math.min(nextRefresh, delay)
      }
      if (Number.isFinite(nextRefresh)) timer = window.setTimeout(schedule, nextRefresh)
    }
    schedule()
    document.addEventListener('visibilitychange', schedule)
    return () => {
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', schedule)
    }
  }, [candidates, provider, revision])

  const result = usageKey ? usageByAccount.get(usageKey) ?? missingUsage : missingUsage
  const connections = provider?.connections ?? []
  const activeId = connectionId ?? (provider && defaultConnectionId(provider))
  const activeIndex = connections.findIndex(item => item.id === activeId)
  const source = candidates.length > 0 && activeIndex >= 0 ? providerConnectionLabel(connections, activeIndex) : undefined
  const { wallet, candidate } = sharedWallet(result, candidates, source)
  const refresh = () => {
    selected.refresh()
    if (document.visibilityState === 'hidden') return
    // 手动刷新提前关联钱包的到期时间。尚未找到钱包时，由同一调度器逐个重试暂缺的读数。
    for (const item of candidates) {
      const snapshot = usageByAccount.get(item.key)
      if (!snapshot || snapshot.status === 'loading') continue
      if (wallet ? candidate?.key === item.key : needsWalletRetry(snapshot)) {
        publishUsage(item.key, { ...snapshot, refreshAt: Date.now() })
      }
    }
  }
  // 自动探测不支持查询时只省略告警，钱包位置和刷新入口保留。非网关套餐不加占位。
  const supported = result.supported || candidates.some(item => usageByAccount.get(item.key)?.supported)
  const quietProbe = target?.kind === 'gateway' && (!result.data || result.data.status === 'unsupported'
    || (result.data.status === 'unauthorized' && !supported))
  let walletDisplay: WalletDisplay | undefined = wallet
  if (gateway && !wallet) {
    const checking = (item?: UsageSnapshot) => !item?.refreshAt || item.status === 'loading'
    const pending = checking(result) || candidates.some(item => checking(usageByAccount.get(item.key)))
    walletDisplay = pending ? 'loading' : 'unavailable'
  }
  return { ...selected, wallet, walletDisplay, refresh, quietProbe }
}

export function accountUsageScopeText(scope: ProviderOAuthUsage['scope'], zh: boolean): string | undefined {
  switch (scope) {
    case 'key': return zh ? '当前 Key 配额' : 'Current key quota'
    case 'subscription': return zh ? '共享订阅额度' : 'Shared subscription quota'
    case 'wallet': return zh ? '账户共享钱包' : 'Shared account wallet'
  }
}

export function accountStatusText(data: ProviderOAuthUsage, zh: boolean): string | undefined {
  switch (data.accountStatus) {
    case 'expired': return zh ? '已过期' : 'Expired'
    case 'exhausted': return zh ? '额度已耗尽' : 'Quota exhausted'
    case 'disabled': return zh ? '已停用' : 'Disabled'
  }
}

export function accountAvailabilityText(status: ProviderOAuthUsage['status'], zh: boolean): string | undefined {
  switch (status) {
    case 'unsupported': return zh ? '此来源不提供额度查询' : 'This source does not support usage queries'
    case 'unconfigured': return zh ? '当前连接不可用' : 'The selected connection is unavailable'
    case 'unauthorized': return zh ? '无权查询此来源的额度' : 'Usage access was denied for this source'
  }
}

export function accountAmountText(amount: number, currency: string, lang: string): string {
  try {
    return amount.toLocaleString(lang, { style: 'currency', currency, maximumFractionDigits: 8 })
  } catch {
    return amount.toLocaleString(lang) + ' ' + currency
  }
}

export function accountUsageLabel(label: string, zh: boolean, suffix = true): string {
  if (!zh) return label === '5h' ? '5 hours' : label
  const split = label.lastIndexOf(' · ')
  const group = split < 0 ? '' : label.slice(0, split)
  const span = split < 0 ? label : label.slice(split + ' · '.length)
  const hours = /^(\d+(?:\.\d+)?)h$/.exec(span)?.[1]
  const days = /^(\d+)d$/.exec(span)?.[1]
  if (span === 'Key quota') return suffix ? 'Key 总额度' : 'Key 总额'
  const name = ({ Weekly: '每周', Monthly: '每月', Daily: '每日', Session: '会话' } as Record<string, string>)[span]
    ?? (hours ? `${hours} 小时` : days ? `${days} 天` : null)
  const prefix = group === 'Code review' ? '代码审查 · ' : group === 'MCP' ? (suffix ? 'MCP ' : 'MCP · ') : group ? `${group} · ` : ''
  if (name) return `${prefix}${name}${suffix ? '额度' : ''}`
  return label.replace('Code review · ', '代码审查 · ')
}

/** 窗口标签对应的周期时长（分钟），用于使用限制里的周期刻度；每月按 30 天估算。 */
export function accountWindowMinutes(label: string): number | null {
  const span = label.split(' · ').pop() ?? label
  const fixed: Record<string, number> = { Daily: 1440, Weekly: 10_080, Monthly: 43_200 }
  if (fixed[span]) return fixed[span]
  const hours = /^(\d+(?:\.\d+)?)h$/.exec(span)?.[1]
  if (hours) return Number(hours) * 60
  const days = /^(\d+)d$/.exec(span)?.[1]
  return days ? Number(days) * 1440 : null
}

/** 余额行的文案：金额按币种格式化。 */
export function accountBalanceText(balance: { label: string; amount: number; currency: string }, zh: boolean, lang: string): string {
  const names: Record<string, [string, string]> = { Balance: ['余额', 'Balance'], 'Shared wallet': ['共享钱包余额', 'Shared wallet balance'], Remaining: ['剩余额度', 'Remaining'], Used: ['已用', 'Used'] }
  const name = names[balance.label]?.[zh ? 0 : 1] ?? balance.label
  return name + ' ' + accountAmountText(balance.amount, balance.currency, lang)
}

export function compactWalletAmount(balance: { amount: number; currency: string }, lang: string): string {
  const amount = balance.amount.toLocaleString(lang, {
    style: 'currency', currency: balance.currency, minimumFractionDigits: 1, maximumFractionDigits: 1,
  })
  return balance.currency === 'USD' ? amount.replace(/(?:US)?\$/, 'US$') : amount
}
