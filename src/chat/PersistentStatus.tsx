import { useEffect, useState } from 'react'
import { PersistentMark } from './PersistentMark'
import { useLang, useT } from '../components/i18n'

type Props = { startedAt?: number | null; cancelling?: boolean }

/** Only this small readout ticks. Returning to a chat resumes its run clock. */
export function PersistentStatus({ startedAt, cancelling }: Props) {
  const t = useT()
  const lang = useLang()
  const [now, tick] = useState(Date.now)
  useEffect(() => {
    if (startedAt == null) return
    const timer = window.setInterval(() => tick(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [startedAt])

  const seconds = startedAt == null ? 0 : Math.max(0, Math.floor((now - startedAt) / 1000))
  const hint = startedAt == null ? t.chatPersistentMode : t.chatPersistentStarted.replace(
    '{time}', new Date(startedAt).toLocaleTimeString(lang === 'zh' ? 'zh-CN' : 'en-US'),
  )
  return (
    <div className="chat-persistent-run" title={hint} aria-label={t.chatPersistentMode} role="group">
      <PersistentMark running={!cancelling} />
      <span className="chat-persistent-label">{cancelling ? t.chatStopping : t.chatPersistentProcessing}</span>
      {startedAt != null && <span role="timer" className="chat-persistent-clock">
        {seconds >= 3600 && <span><b>{Math.floor(seconds / 3600)}</b>{t.chatPersistentHours}</span>}
        {seconds >= 60 && <span><b>{Math.floor(seconds / 60) % 60}</b>{t.chatPersistentMinutes}</span>}
        <span><b>{seconds % 60}</b>{t.chatPersistentSeconds}</span>
      </span>}
    </div>
  )
}
