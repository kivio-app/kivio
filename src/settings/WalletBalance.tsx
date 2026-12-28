import { i18n, type Lang } from '../components/i18n'
import { accountBalanceText, accountUsageScopeText, compactWalletAmount, type WalletDisplay } from './providerAccountUsage'

/** 摘要和明细共用读数标记。星号紧跟金额，避免被长来源备注挤到省略号后面。 */
export function WalletBalance({ value, lang, compact = false, label }: {
  value: WalletDisplay
  lang: Lang
  compact?: boolean
  label?: string
}) {
  const zh = lang === 'zh'
  const name = compact ? (zh ? '钱包' : 'Wallet') : (zh ? '共享钱包余额' : 'Shared wallet balance')
  if (typeof value === 'string') {
    const loading = value === 'loading'
    const hint = loading ? (zh ? '正在查询余额' : 'Checking balance') : (zh ? '暂未获取余额' : 'Balance unavailable')
    return <span className="text-muted-foreground" role="status" aria-label={`${name} · ${hint}`} title={hint}>
      {name} {loading ? '···' : '--'}
    </span>
  }
  const amounts = value.balances.map(line => compact ? compactWalletAmount(line, lang) : accountBalanceText(line, zh, lang))
  const text = (compact ? name + ' ' : '') + amounts.join(' · ')
  const source = compact && value.source ? ' · ' + value.source : ''
  const updated = new Date(value.fetchedAt * 1000).toLocaleString(lang)
  const hint = [label, accountUsageScopeText('wallet', zh), text + source, value.stale && i18n[lang].cliLimitsStale, updated]
    .filter(Boolean).join(' · ')
  return <span className={value.stale ? 'text-muted-foreground' : 'text-foreground'} title={hint}>
    {text}{value.stale && <sup className="ml-px font-semibold" role="img" aria-label={`${i18n[lang].cliLimitsStale} · ${updated}`}>*</sup>}{source}
  </span>
}
