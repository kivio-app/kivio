// 工作区面板的「用量」与「上下文窗口」两段，参照 T3 Code 的 ThreadDetailsUsage / ThreadDetailsContext：
// 主界面摘要和工作区明细共用钱包读数，费用与配额按当前连接显示。
import { useEffect, useState, useSyncExternalStore } from 'react'
import { RefreshCw } from 'lucide-react'
import { i18n, type Lang } from '../../components/i18n'
import { api, CHATGPT_USAGE_URL, type ProviderOAuthUsage } from '../../api/tauri'
import { Button, IconButton } from '../../components/Button'
import { notifyError } from '../../components/appNoticeStore'
import { getSettingsCached, peekSettings, subscribeSettings } from '../../api/settingsCache'
import { environmentReadScope, subscribeReadScope } from '../../api/environmentView'
import {
  accountAmountText, accountAvailabilityText, accountBalanceText, accountStatusText,
  accountUsageKey, accountUsageLabel, accountUsageScopeText, useSavedAccountUsage, WalletBalance,
} from '../../settings/public/providerAccountUsage'
import { cliRemaining, cliResetTime, cliWindowLabel } from '../../api/cliAccountFormat'
import { useCliAccount } from '../../api/useCliAccount'
import { useChatCliAccountScope, type CliAccountConversation } from '../useChatCliAccountScope'
import {
  contextUsageTone,
  measuredContextWindowTokens,
  reportedContextTokens,
  type ContextUsageTone,
} from '../contextPanel'
import { providerConnectionLabel } from '../../data/modelCatalog'
import { formatTokens } from '../../utils/tokens'
import type { ConversationContextState } from '../types'
import { PanelSection } from './WorkspacePanelParts'

export type WorkspaceUsageSource = {
  providerId: string
  /** 当前模型引用中的稳定连接 ID。 */
  connectionId?: string | null
  externalAgentId: string | null
  /** 外部 CLI 支持读取账号额度。 */
  externalAccount: boolean
  conversation: CliAccountConversation | null
  draftProjectId?: string | null
}

type UsageWindow = { label: string; remaining: number | null; detail: string }

function MeterRow({ label, value, percent, tone, detail }: {
  label: string
  value: string
  percent: number | null
  tone: ContextUsageTone
  detail?: string
}) {
  const bar = tone === 'critical' ? 'bg-danger' : tone === 'warning' ? 'bg-warning' : 'bg-[var(--accent)]'
  return (
    <div className="flex h-8 items-center gap-2.5 px-2.5 text-[12px]" title={detail ? `${label} · ${detail}` : label}>
      <span className="w-20 shrink-0 truncate text-neutral-500">{label}</span>
      <span
        role={percent === null ? undefined : 'progressbar'}
        aria-label={percent === null ? undefined : label}
        aria-valuemin={percent === null ? undefined : 0}
        aria-valuemax={percent === null ? undefined : 100}
        aria-valuenow={percent ?? undefined}
        className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-[color-mix(in_srgb,var(--text)_8%,transparent)]"
      >
        {percent !== null && (
          <span className={`block h-full rounded-full transition-[width,background-color] duration-500 ease-kv-out ${bar}`} style={{ width: `${Math.max(0, Math.min(100, percent))}%` }} />
        )}
      </span>
      <span className="shrink-0 tabular-nums text-foreground">{value}</span>
    </div>
  )
}

function Heading({ children }: { children: string }) {
  return <div className="px-2.5 pb-0.5 pt-1 text-[11px] font-medium text-neutral-400">{children}</div>
}

export function WorkspaceContextSection({ contextState, lang }: {
  contextState: ConversationContextState | null
  lang: Lang
}) {
  const t = i18n[lang]
  const used = reportedContextTokens(contextState)
  const max = measuredContextWindowTokens(contextState)
  if (used === null) return null
  const ratio = max ? used / max : null
  const percent = ratio !== null ? ratio * 100 : null
  const tone = contextUsageTone(contextState?.status, ratio)
  return (
    <PanelSection>
      <Heading>{t.workspaceItemContext}</Heading>
      <MeterRow
        label={t.workspaceContextUsed}
        value={max ? `${formatTokens(used)} / ${formatTokens(max)}` : formatTokens(used)}
        percent={percent}
        tone={tone}
        detail={percent === null ? undefined : t.workspaceContextPercent.replace('{n}', percent.toFixed(1))}
      />
    </PanelSection>
  )
}

type WorkspaceUsageProps = { source: WorkspaceUsageSource; active: boolean; lang: Lang }

function useWorkspaceProviderUsage({ source, active }: WorkspaceUsageProps) {
  const scope = useSyncExternalStore(subscribeReadScope, environmentReadScope)
  const settings = useSyncExternalStore(subscribeSettings, peekSettings)
  const [, setLoaded] = useState(0)
  const enabled = active && !source.externalAgentId && !!source.providerId
  useEffect(() => {
    if (!enabled || settings) return
    let cancelled = false
    void getSettingsCached().then(() => {
      // 首次读取不会广播设置事件，通知当前读者重读缓存。
      if (!cancelled) setLoaded(count => count + 1)
    }, () => {})
    return () => { cancelled = true }
  }, [enabled, settings, scope])

  const provider = enabled ? settings?.providers.find(item => item.id === source.providerId) ?? null : null
  const connections = provider?.request.oauth ? [] : provider?.connections ?? []
  const enabledConnections = connections.filter(item => item.enabled)
  const explicitId = source.connectionId
  const connection = explicitId != null
    ? enabledConnections.find(item => item.id === explicitId)
    : !provider?.request.oauth && enabledConnections.length === 1 ? enabledConnections[0] : undefined
  const hasSource = provider?.enabled && (explicitId != null
    ? !!connection
    : Boolean(provider.request.oauth) || connections.length === 0 || !!connection)
  // 多连接配置缺少明确来源时，不能拿首个 Key 的余额当作当前模型余额。
  const connectionId = explicitId ?? connection?.id ?? null
  const key = provider && hasSource ? accountUsageKey(provider, connectionId, true) : null
  const usage = useSavedAccountUsage(key, provider, connectionId)
  const connectionName = connection ? providerConnectionLabel(connections, connections.indexOf(connection)) : null
  const label = [provider?.name, connectionName].filter(Boolean).join(' · ')
  return { ...usage, key, label, provider, hasSource }
}

function readingTone(remaining: number | null): ContextUsageTone {
  if (remaining !== null && remaining <= 10) return 'critical'
  return remaining !== null && remaining <= 30 ? 'warning' : 'normal'
}

function resetText(value: string | number | null, lang: Lang): string | undefined {
  const timestamp = cliResetTime(value)
  return timestamp === null ? undefined : i18n[lang].cliLimitsResetAt.replace('{time}', new Date(timestamp).toLocaleString(lang))
}

function WindowRow({ window, lang }: { window: ProviderOAuthUsage['windows'][number]; lang: Lang }) {
  const zh = lang === 'zh'
  const remaining = window.usedPercent === null ? null : cliRemaining(window.usedPercent)
  const label = accountUsageLabel(window.label, zh, false)
  const format = (count: number) => window.unit ? accountAmountText(count, window.unit, lang) : count.toLocaleString(lang)
  const used = window.used !== null ? format(window.used) : null
  const limit = window.limit !== null ? format(window.limit) : null
  const counts = used !== null && limit !== null ? used + ' / ' + limit
    : used !== null ? (zh ? '已用 ' : 'Used ') + used
    : limit !== null ? (zh ? '上限 ' : 'Limit ') + limit : null
  const reset = resetText(window.resetsAt, lang) ?? window.resetHint
  const percentage = remaining === null ? null : i18n[lang].workspaceUsageLeft.replace('{n}', String(Math.round(remaining)))
  const hasCaption = Boolean((counts && percentage) || reset)
  return <div>
    <MeterRow label={label} value={percentage ?? counts ?? '—'} percent={remaining} tone={readingTone(remaining)}
      detail={[counts, reset].filter(Boolean).join(' · ')} />
    {hasCaption && <div className="flex flex-wrap justify-between gap-x-2 px-2.5 pb-1 text-[11px] text-neutral-500 tabular-nums">
      {counts && percentage && <span>{counts}</span>}
      {reset && <span>{reset}</span>}
    </div>}
  </div>
}

function UsageReading({ data, lang }: { data: ProviderOAuthUsage; lang: Lang }) {
  const zh = lang === 'zh'
  const scope = accountUsageScopeText(data.scope, zh)
  const state = accountStatusText(data, zh)
  const costs = data.keyUsage
  const updated = new Date(data.fetchedAt * 1000)
  const expiry = data.expiresAt != null ? new Date(data.expiresAt * 1000) : null
  const availability = accountAvailabilityText(data.status, zh)
  return <>
    {availability ? <p className="px-2.5 pb-1.5 text-[12px] text-neutral-500" role="status">{availability}</p> : <>
      {(scope || data.plan || state) && <p className="px-2.5 pb-1 text-[11px] text-neutral-500">
        {[scope, data.plan, state].filter(Boolean).join(' · ')}
      </p>}
      {data.scope !== 'wallet' && data.balances?.map((line, index) => <div className="px-2.5 py-0.5 text-[12px] tabular-nums" key={index}>
        {accountBalanceText(line, zh, lang)}
      </div>)}
      {data.windows.map((window, index) => <WindowRow key={index} window={window} lang={lang} />)}
      {costs && <div className="flex flex-col gap-0.5 px-2.5 py-1 text-[12px] tabular-nums">
        {costs.todayCost != null && <span>{zh ? '此 Key 今日费用 ' : 'This key today '}{accountAmountText(costs.todayCost, costs.unit, lang)}</span>}
        {costs.totalCost != null && <span>{zh ? '此 Key 累计费用 ' : 'This key total '}{accountAmountText(costs.totalCost, costs.unit, lang)}</span>}
      </div>}
      {!data.balances?.length && !data.windows.length && !costs && <p className="px-2.5 pb-1.5 text-[12px] text-neutral-500">
        {zh ? '供应商暂未返回额度数据' : 'No quota data returned by the provider'}
      </p>}
      {expiry && <p className="px-2.5 pt-1 text-[11px] text-neutral-500">
        {data.accountStatus === 'expired' ? (zh ? '过期于 ' : 'Expired ') : (zh ? '到期于 ' : 'Expires ')}
        <time dateTime={expiry.toISOString()}>{expiry.toLocaleString(lang)}</time>
      </p>}
      <p className="px-2.5 pb-1.5 pt-1 text-[11px] text-neutral-500">
        {zh ? '更新于 ' : 'Updated '}<time dateTime={updated.toISOString()}>{updated.toLocaleString(lang)}</time>
      </p>
    </>}
  </>
}

function WorkspaceProviderUsageSection(props: WorkspaceUsageProps) {
  const { active, lang } = props
  const t = i18n[lang]
  const zh = lang === 'zh'
  const { data, status, refresh, key, label, provider, hasSource, wallet, walletDisplay, quietProbe } = useWorkspaceProviderUsage(props)
  if (!active) return null
  if (provider?.request.oauth?.provider === 'chatgpt') {
    return <PanelSection>
      <Heading>{t.workspaceItemUsage}</Heading>
      <Button size="sm" variant="ghost" onClick={() => void api.openExternal(CHATGPT_USAGE_URL).catch(err => notifyError(String(err)))}>
        {zh ? '管理 ChatGPT 用量 ↗' : 'Manage ChatGPT usage ↗'}
      </Button>
    </PanelSection>
  }
  const loading = status === 'loading'
  return <PanelSection>
    <div className="flex min-w-0 items-center justify-between gap-1 pr-2">
      <Heading>{t.workspaceItemUsage}</Heading>
      {key && <IconButton size="xs" variant="ghost" label={zh ? '刷新用量' : 'Refresh usage'} disabled={loading} onClick={refresh}>
        <RefreshCw size={12} className={loading ? 'animate-spin' : undefined} aria-hidden="true" />
      </IconButton>}
    </div>
    {label && <p className="break-words px-2.5 pb-1 text-[12px] text-neutral-500">{label}</p>}
    {!key && <p className="px-2.5 pb-1.5 text-[12px] text-neutral-500">
      {accountAvailabilityText(hasSource ? 'unsupported' : 'unconfigured', zh)}
    </p>}
    {walletDisplay && <div className="px-2.5 py-0.5 text-[12px] tabular-nums">
      <WalletBalance value={walletDisplay} lang={lang} />
      {wallet?.source && <div className="text-[11px] text-neutral-500">{zh ? '钱包来源 ' : 'Wallet source '}{wallet.source}</div>}
      {wallet?.stale && <div className="text-[11px] text-neutral-500">{t.cliLimitsStale}</div>}
    </div>}
    {key && !data && !walletDisplay && status !== 'error' && <p className="px-2.5 pb-1.5 text-[12px] text-neutral-500" role="status">{t.cliLimitsChecking}</p>}
    {status === 'error' && !quietProbe && !wallet?.stale && <p className="px-2.5 pb-1.5 text-[12px] text-neutral-500" role="status">
      {data && !data.status ? t.cliLimitsStale : (zh ? '暂时无法获取用量' : 'Could not fetch usage')}
    </p>}
    {data && !quietProbe && <UsageReading data={data} lang={lang} />}
  </PanelSection>
}

/** 主界面优先显示共享钱包，当前 Key 的独有用量保留在明细中。 */
export function WorkspaceUsageSummary(props: WorkspaceUsageProps) {
  const { lang } = props
  const { data, key, label, status, wallet, walletDisplay, quietProbe } = useWorkspaceProviderUsage(props)
  if (!key) return null
  const zh = lang === 'zh'
  const t = i18n[lang]
  const availability = accountAvailabilityText(data?.status, zh)
  let summary = data ? accountStatusText(data, zh) : undefined
  const walletLine = walletDisplay && <WalletBalance value={walletDisplay} lang={lang} compact label={label} />
  if (wallet) return <span className="min-w-0 max-w-40 truncate text-[11px] tabular-nums">{walletLine}</span>
  if (!summary && data?.scope !== 'wallet' && data?.balances?.length) {
    summary = data.balances.map(balance => accountBalanceText(balance, zh, lang)).join(' · ')
  }
  if (!summary && data) {
    const window = data.windows.filter(item => item.usedPercent !== null)
      .sort((a, b) => (b.usedPercent ?? 0) - (a.usedPercent ?? 0))[0]
    if (window?.usedPercent != null) {
      const remaining = String(Math.round(cliRemaining(window.usedPercent)))
      summary = accountUsageLabel(window.label, zh, false) + ' ' + t.workspaceUsageLeft.replace('{n}', remaining)
    } else if (data.keyUsage?.todayCost != null) {
      summary = (zh ? '此 Key 今日费用 ' : 'This key today ') + accountAmountText(data.keyUsage.todayCost, data.keyUsage.unit, lang)
    }
  }
  if (summary && status === 'error') summary += zh ? '（上次）' : ' (last known)'
  const fallback = status === 'error' ? (zh ? '额度查询失败' : 'Usage check failed')
    : data ? (zh ? '额度未知' : 'Usage unknown') : t.cliLimitsChecking
  const text = summary ?? (quietProbe ? undefined : availability) ?? (walletLine ? null : fallback)
  const scope = accountUsageScopeText(data?.scope, zh)
  const updatedAt = data && !data.status ? new Date(data.fetchedAt * 1000).toLocaleString(lang) : null
  return <span className="min-w-0 max-w-40 truncate text-[11px] text-neutral-500" title={[label, scope, text, updatedAt].filter(Boolean).join(' · ')}>
    {walletLine}{walletLine && text && ' · '}{text && <span>{text}</span>}
  </span>
}

function WorkspaceExternalUsageSection({ source, active, lang }: WorkspaceUsageProps) {
  const t = i18n[lang]
  const target = useChatCliAccountScope(source.conversation, source.draftProjectId)
  const { account, error, loading } = useCliAccount(active && source.externalAccount ? source.externalAgentId : null, target)
  if (!active || (loading && !account)) return null
  const windows: UsageWindow[] = account?.windows.map(window => ({
    label: cliWindowLabel(window, lang === 'zh'),
    remaining: cliRemaining(window.usedPercent),
    detail: resetText(window.resetsAt, lang) ?? '',
  })) ?? []
  const problem = error ?? account?.unavailable
  return <PanelSection>
    <Heading>{t.workspaceItemUsage}</Heading>
    {windows.length === 0 ? (
      <div className="px-2.5 pb-1.5 text-[12px] text-neutral-400">{problem ?? t.workspaceUsageUnavailable}</div>
    ) : windows.map((window, index) => (
      <MeterRow key={index} label={window.label} value={window.remaining === null ? '—' : t.workspaceUsageLeft.replace('{n}', String(Math.round(window.remaining)))}
        percent={window.remaining} tone={readingTone(window.remaining)} detail={window.detail} />
    ))}
    {windows.length > 0 && problem && (
      <div className="px-2.5 pb-1.5 text-[12px] text-neutral-500" title={problem}>{t.cliLimitsStale}</div>
    )}
  </PanelSection>
}

export function WorkspaceUsageSection(props: WorkspaceUsageProps) {
  return props.source.externalAgentId ? <WorkspaceExternalUsageSection {...props} /> : <WorkspaceProviderUsageSection {...props} />
}
