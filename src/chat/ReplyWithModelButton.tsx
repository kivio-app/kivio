import { useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { AtSign } from 'lucide-react'
import { IconButton } from '../components/Button'
import { useT } from '../components/i18n'
import { ReplyModelList } from './MultiModelSelector'
import { useBuiltinModelCatalog } from './builtinModelCatalog'
import { MAX_REPLY_MODELS } from './messageGroups'
import { useModelPickerPosition } from './modelPickerPosition'
import type { ModelRef } from './types'
import { usePopoverMenu } from './usePopoverMenu'

interface ReplyWithModelButtonProps {
  occupied: ModelRef[]
  onSelect: (providerId: string, model: string, connectionId?: string) => void
}

// 仅在弹层打开时订阅设置，不让消息列表随收藏变化而刷新。
function ReplyModelMenu({ occupied, onSelect }: ReplyWithModelButtonProps) {
  const t = useT()
  const catalog = useBuiltinModelCatalog(occupied.at(-1)?.provider_id ?? '')
  const hint = occupied.length >= MAX_REPLY_MODELS ? t.chatReplyWithModelLimit : t.chatReplyWithModelHint
  return (
    <>
      <div className="shrink-0 px-2.5 py-1 text-[11px] text-[var(--text-muted)]">
        {hint.replace('{max}', String(MAX_REPLY_MODELS))}
      </div>
      <ReplyModelList catalog={catalog} value={occupied} onSelect={onSelect} />
    </>
  )
}

export function ReplyWithModelButton({ occupied, onSelect }: ReplyWithModelButtonProps) {
  const t = useT()
  const [open, setOpen] = useState(false)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const popoverRef = useRef<HTMLDivElement>(null)
  const closeMenu = () => setOpen(false)
  usePopoverMenu(open, closeMenu, popoverRef)
  const position = useModelPickerPosition(open, triggerRef, popoverRef, 'up', true)

  return (
    <div className="relative">
      <IconButton
        ref={triggerRef}
        size="xs"
        onClick={() => setOpen(value => !value)}
        aria-expanded={open}
        aria-haspopup="dialog"
        label={t.chatReplyWithModelAria}
        title={t.chatReplyWithModel}
      >
        <AtSign size={13} strokeWidth={2} />
      </IconButton>
      {open && createPortal(
        <>
          <div className="fixed inset-0 z-[1000]" onClick={closeMenu} aria-hidden />
          <div
            ref={popoverRef}
            className="chat-motion-popover kv-menu fixed z-[1001] flex flex-col overflow-hidden"
            style={position}
            data-tauri-drag-region="false"
            role="dialog"
            aria-label={t.chatReplyWithModel}
          >
            <ReplyModelMenu occupied={occupied} onSelect={(providerId, model, connectionId) => {
              closeMenu()
              triggerRef.current?.focus({ preventScroll: true })
              onSelect(providerId, model, connectionId)
            }} />
          </div>
        </>,
        triggerRef.current?.closest('dialog[open]') ?? document.body,
      )}
    </div>
  )
}
