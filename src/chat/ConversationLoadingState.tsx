import { memo, useEffect, useState } from 'react'
import { Button } from '../components/Button'
import type { Lang } from '../components/i18n'
import { StreamDotLogo } from './StreamDotLogo'

/** 目标会话数据迟迟未到时，多久后才盖上 Logo。须明显长于常见读取耗时（实测 4–40ms）。 */
const DELAYED_LOGO_MS = 400
/** 命中缓存预览时，后台同步超过该时长才浮出顶部小胶囊，避免本机毫秒级核对闪现。 */
const SYNC_PILL_DELAY_MS = 160

/**
 * 会话切换的加载反馈：
 * - 命中缓存（`retained`）时立刻展示旧快照，仅在顶部居中浮出轻量小胶囊提示后台同步；
 * - 冷打开无缓存时先保留上一会话，超过 400ms 才铺底色和 Logo，避免每次切换闪烁。
 */
export const ConversationLoadingState = memo(function ConversationLoadingState({
  lang = 'zh', retained = false, onRetry,
}: { lang?: Lang; retained?: boolean; onRetry?: () => void }) {
  const [visible, setVisible] = useState(false)
  const [slow, setSlow] = useState(false)
  useEffect(() => {
    const delay = retained ? SYNC_PILL_DELAY_MS : DELAYED_LOGO_MS
    const timer = window.setTimeout(() => setVisible(true), delay)
    const waiting = !retained ? window.setTimeout(() => setSlow(true), 2000) : undefined
    return () => {
      window.clearTimeout(timer)
      window.clearTimeout(waiting)
    }
  }, [retained])
  if (!visible && !onRetry) return null
  const zh = lang === 'zh'
  const loading = zh ? '正在加载对话' : 'Loading conversation'
  if (retained) {
    return (
      <div className="chat-content-inset chat-sync-pill-anchor" role="status" aria-live="polite">
        <div className={`chat-sync-pill${onRetry ? ' chat-sync-pill--paused' : ''}`}>
          {onRetry ? (
            <svg className="chat-sync-pill__error-icon" viewBox="0 0 16 16" fill="none" aria-hidden="true">
              <circle cx="8" cy="8" r="6" stroke="currentColor" strokeWidth="1.6" />
              <path d="M8 5v3.5M8 11h.01" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
            </svg>
          ) : (
            <svg className="chat-sync-pill__arc" viewBox="0 0 16 16" fill="none" aria-hidden="true">
              <circle cx="8" cy="8" r="6" stroke="currentColor" strokeOpacity="0.2" strokeWidth="1.8" />
              <path d="M14 8a6 6 0 0 0-6-6" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
            </svg>
          )}
          <span className="chat-sync-pill__label">{onRetry ? 'Sync paused' : 'Syncing…'}</span>
          {onRetry && (
            <button type="button" className="chat-sync-pill__retry" onClick={onRetry}>
              Retry
            </button>
          )}
        </div>
      </div>
    )
  }
  const retry = onRetry && <Button size="sm" onClick={onRetry}>{zh ? '重试' : 'Retry'}</Button>
  return (
    <div
      className="chat-content-inset chat-conversation-loading absolute inset-0 z-30 flex flex-col items-center justify-center"
      role="status"
      aria-label={onRetry ? undefined : loading}
    >
      {onRetry ? (
        <div className="flex flex-col items-center gap-3 px-4 text-sm">
          <span>{zh ? '暂时无法从设备加载对话' : 'Could not load this conversation from the device.'}</span>
          {retry}
        </div>
      ) : (
        <div className="relative flex items-center justify-center">
          <StreamDotLogo size={104} />
          {slow ? (
            <span className="chat-conversation-loading__hint absolute left-1/2 top-full mt-2 -translate-x-1/2 whitespace-nowrap text-xs text-muted-foreground">
              {zh ? '正在等待设备响应…' : 'Waiting for the device…'}
            </span>
          ) : (
            <span className="sr-only">{loading}…</span>
          )}
        </div>
      )}
    </div>
  )
})
