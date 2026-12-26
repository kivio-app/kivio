import { useSyncExternalStore } from 'react'
import { RefreshCw } from 'lucide-react'
import { peekSettings, subscribeSettings } from '../api/settingsCache'
import type { ModelProvider } from '../api/tauri'
import { Button } from '../components/Button'
import { i18n, type Lang } from '../components/i18n'
import { WalletBalance } from './WalletBalance'
import {
  accountAmountText, accountAvailabilityText, accountBalanceText, accountStatusText,
  accountUsageKey, accountUsageLabel, accountUsageScopeText, canDiscoverSavedWallet, isApiKeyPlanUsage, useAccountUsage, useSavedAccountUsage,
} from './providerAccountUsage'

type UsageCardProps = { provider: ModelProvider; lang: Lang; connectionId?: string | null }

export function ProviderUsageCard({ provider, lang, connectionId }: UsageCardProps) {
  const settings = useSyncExternalStore(subscribeSettings, peekSettings)
  const saved = settings?.providers.find(item => item.id === provider.id)
  const savedKey = saved && canDiscoverSavedWallet(provider, saved, connectionId) ? accountUsageKey(saved, connectionId, true) : null
  const usageKey = savedKey ?? accountUsageKey(provider, connectionId)
  if (!usageKey) return null
  return <AccountUsageCard key={usageKey} usageKey={usageKey} provider={savedKey && saved ? saved : provider}
    saved={!!savedKey} lang={lang} connectionId={connectionId} />
}

function AccountUsageCard({ usageKey, provider, lang, connectionId, saved }: UsageCardProps & { usageKey: string; saved: boolean }) {
  const officialUsage = useAccountUsage(saved ? null : usageKey, provider, 0, { connectionId })
  const savedUsage = useSavedAccountUsage(saved ? usageKey : null, provider, connectionId)
  const { data, status, refresh } = saved ? savedUsage : officialUsage
  const { wallet, walletDisplay, quietProbe } = savedUsage
  const zh = lang === 'zh'
  const busy = status === 'loading'
  const label = (value: string) => accountUsageLabel(value, zh)
  const availability = accountAvailabilityText(data?.status, zh)
  const note = data ? accountStatusText(data, zh) : undefined
  const balanceOnly = !!data && data.windows.length === 0 && (!!data.balances?.length || !!wallet)
  const updatedAt = (seconds: number) => (zh ? ' · 更新于 ' : ' · Updated ') + new Date(seconds * 1000).toLocaleTimeString()
  // 钱包可能来自另一连接，当前 Key 的响应时间不能作为钱包更新时间。
  const usageLabel = wallet && (!data?.scope || data.scope === 'wallet')
    ? data?.keyUsage && (zh ? '此 Key 费用' : 'This key’s costs')
    : accountUsageScopeText(data?.scope, zh) ?? (balanceOnly
      ? (zh ? '账户余额' : 'Account balance') : (zh ? '账户共享额度' : 'Shared account limits'))
  const title = balanceOnly ? (zh ? '账户余额' : 'Account balance') : (zh ? '账户用量' : 'Account usage')
  return <section aria-label={title} className="kv-provider-usage">
    <div className="flex items-center justify-between gap-3">
      <div className="flex items-center gap-2">
        <h3 className="text-sm font-medium">{title}</h3>
        {data?.plan && <span className="rounded-full border border-[var(--border)] px-2 py-0.5 text-xs opacity-70">{data.plan}</span>}
      </div>
      <Button size="sm" disabled={busy} onClick={refresh}>
        <RefreshCw size={12} className={busy ? 'animate-spin' : ''} />{zh ? '刷新' : 'Refresh'}
      </Button>
    </div>
    {busy && !walletDisplay && <p className="mt-3 text-xs opacity-60" role="status">{zh ? '正在获取账户额度…' : 'Fetching account limits…'}</p>}
    {status === 'error' && !quietProbe && !wallet?.stale && <p className="mt-3 text-xs text-[var(--danger)]" role="alert">{zh ? '暂时无法获取用量，请检查网络或授权后重试。' : 'Could not fetch usage. Check your connection or authorization and retry.'}</p>}
    {availability && !quietProbe && <p className="mt-3 text-xs opacity-60" role="status">{availability}</p>}
    {note && <p className="mt-3 text-xs font-medium">{note}</p>}
    {data && !wallet && !availability && data.windows.length === 0 && !data.balances?.length && !data.keyUsage && <p className="mt-3 text-xs opacity-60">{zh ? '供应商暂未返回额度数据' : 'No quota data returned by the provider'}</p>}
    {provider.request.oauth?.provider === 'antigravity' && data && data.windows.length > 0 && <p className="mt-2 text-xs opacity-60">{zh ? '显示接口返回的额度组；部分账号可能不提供完整周额度。' : 'Reported quota groups; full weekly limits may not be available for every account.'}</p>}
    {data?.windows.map((window, i) => {
      const count = (amount: number) => window.unit ? accountAmountText(amount, window.unit, lang) : amount.toLocaleString(lang)
      const remaining = window.usedPercent === null ? null : Math.max(0, Math.min(100, 100 - window.usedPercent))
      return <div key={`${window.label}-${i}`} className="mt-3">
        <div className="mb-1.5 flex items-center justify-between gap-3 text-xs">
          <span>{label(window.label)}</span>
          <span className="tabular-nums">{remaining === null ? (zh ? '暂无比例' : 'Unavailable') : `${zh ? '剩余 ' : ''}${remaining.toFixed(0)}%${zh ? '' : ' remaining'}`}</span>
        </div>
        {remaining !== null && <div role="progressbar" aria-label={label(window.label)} aria-valuemin={0} aria-valuemax={100} aria-valuenow={remaining} className="h-1.5 overflow-hidden rounded-full bg-[var(--bg-active)]">
          <div className={`h-full rounded-full ${remaining <= 10 ? 'bg-[var(--warn)]' : 'bg-[var(--accent)]'}`} style={{ width: `${remaining}%` }} />
        </div>}
        <div className="mt-1 flex flex-wrap justify-between gap-x-3 text-[11px] opacity-60">
          {window.used !== null && <span>{zh ? '已用 ' : 'Used '}{count(window.used)}{window.limit !== null && ' / ' + count(window.limit)}</span>}
          {window.used === null && window.limit !== null && <span>{zh ? '上限 ' : 'Limit '}{count(window.limit)}</span>}
          {window.resetsAt === null && window.resetHint && <span>{window.resetHint}</span>}
          {window.resetsAt !== null && <span>{zh ? '重置于 ' : 'Resets '}{new Date(window.resetsAt * 1000).toLocaleString(zh ? 'zh-CN' : 'en-US', { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}</span>}
        </div>
      </div>
    })}
    {walletDisplay && <p className="mt-3 text-sm tabular-nums"><WalletBalance value={walletDisplay} lang={lang} /></p>}
    {wallet?.source && <p className="mt-1 text-[11px] opacity-60">{zh ? '钱包来源 ' : 'Wallet source '}{wallet.source}</p>}
    {wallet && <p className="mt-1 text-[11px] opacity-60">
      {accountUsageScopeText('wallet', zh)}{updatedAt(wallet.fetchedAt)}
      {wallet.stale && <> · {i18n[lang].cliLimitsStale}</>}
    </p>}
    {data?.scope !== 'wallet' && data?.balances?.map((balance, i) => <p key={i} className="mt-3 text-sm tabular-nums">{accountBalanceText(balance, zh, lang)}</p>)}
    {data?.keyUsage && <div className="mt-3 text-xs tabular-nums">
      {data.keyUsage.todayCost != null && <p>{zh ? '此 Key 今日费用 ' : 'This key today '}{accountAmountText(data.keyUsage.todayCost, data.keyUsage.unit, lang)}</p>}
      {data.keyUsage.totalCost != null && <p>{zh ? '此 Key 累计费用 ' : 'This key total '}{accountAmountText(data.keyUsage.totalCost, data.keyUsage.unit, lang)}</p>}
    </div>}
    {data && !availability && usageLabel && <p className="mt-3 text-[11px] opacity-50">{usageLabel}{updatedAt(data.fetchedAt)}</p>}
  </section>
}

/** 供应商列表行内的额度摘要：只显示最紧的模型额度窗口，完整读数在供应商详情。 */
export function ProviderUsageSummary({ provider, lang }: UsageCardProps) {
  const usageKey = isApiKeyPlanUsage(provider) ? accountUsageKey(provider) : null
  if (!usageKey) return null
  return <UsageSummary key={usageKey} usageKey={usageKey} provider={provider} lang={lang} />
}

function UsageSummary({ usageKey, provider, lang }: UsageCardProps & { usageKey: string }) {
  const { data, status } = useAccountUsage(usageKey, provider)
  const zh = lang === 'zh'
  const readings = data?.windows.flatMap(window => window.usedPercent === null ? [] : [{
    label: accountUsageLabel(window.label, zh),
    remaining: Math.max(0, Math.min(100, 100 - window.usedPercent)),
    // 分组窗口（MCP、MiniMax 视频等）单独计量，不代表模型额度。
    model: !window.label.includes(' · '),
  }]) ?? []
  const tightest = readings.filter(item => item.model).sort((a, b) => a.remaining - b.remaining)[0]
  const detail = readings.map(item => `${item.label} ${zh ? '剩余 ' : ''}${Math.round(item.remaining)}%${zh ? '' : ' left'}`).join(' · ')
  if (!tightest) {
    if (status !== 'error' && data?.status !== 'unauthorized') return null
    return <span className="kv-provider-card-usage" data-state="error" title={zh ? '暂时无法获取额度' : 'Could not fetch usage'}>
      {zh ? '额度未知' : 'Usage unavailable'}
    </span>
  }
  const remaining = Math.round(tightest.remaining)
  const level = remaining <= 10 ? 'critical' : remaining <= 30 ? 'warning' : 'normal'
  return <span className="kv-provider-card-usage" data-level={level} title={[data?.plan, detail].filter(Boolean).join(' · ')}>
    <span className="kv-provider-card-usage-label">{tightest.label}</span>
    <span className="kv-provider-card-usage-track" role="progressbar" aria-label={tightest.label}
      aria-valuemin={0} aria-valuemax={100} aria-valuenow={remaining}>
      <span style={{ width: `${remaining}%` }} />
    </span>
    <span className="tabular-nums">{zh ? `剩余 ${remaining}%` : `${remaining}% left`}</span>
  </span>
}
