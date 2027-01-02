import { useContext, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { environmentView } from '../../api/environmentView'
import { api } from '../../api/tauri'
import { notifyError } from '../../components/appNoticeStore'
import { Button } from '../../components/Button'
import { FileIcon } from '../../components/FileIcon'
import { Modal } from '../../components/Modal'
import { useT } from '../../components/i18n'
import type { ParsedInlineFileRef } from '../composer/slashCommands'
import { dockApi } from '../dock/api'
import { useFileLocationMenu } from '../useFileLocationMenu'
import { isViewingRemoteEnvironment } from '../remoteFileTransfer'
import { FilePreview } from './SourcePreview'
import { AnswerFilePaths, canPreviewFile, isBareFile, openLocalTarget, withAnswerPath, type LocalTarget } from './localLink'

type Matches = { paths: readonly string[]; truncated: boolean }

// Reuse the dock's workspace index only on activation. A search hit is a
// substring match and may be a folder, an incomplete result or a near miss.
async function workspaceFiles(conversationId: string, name: string): Promise<Matches | undefined> {
  const owner = environmentView()
  const root = await dockApi.resolveCwd(conversationId)
  if (owner !== environmentView() || !root || /^(?:[a-z]:)?[/\\]+$|^[/\\]{2}/i.test(root)) return
  const equals = /^[a-z]:[/\\]/i.test(root)
    ? (s: string) => s.toLowerCase() === name.toLowerCase()
    : (s: string) => s === name
  const list = await dockApi.fsList(root)
  if (owner !== environmentView() || list.entries.some(entry => equals(entry.path))) return
  const { entries, truncated } = await dockApi.fsSearch(root, name)
  const paths = entries.flatMap(({ kind, path, hidden }) => {
    if (kind !== 'file' || hidden || /[\\:]/.test(path)) return []
    const parts = path.split('/')
    if (parts.some(part => !part || part === '.' || part === '..')) return []
    return equals(parts[parts.length - 1]) ? [path] : []
  })
  if (paths.some(equals) || !paths.length) return
  return { paths, truncated }
}

type FileLinkProps = {
  target: LocalTarget
  href: string
  conversationId?: string | null
  variant: 'inline' | 'link' | 'source'
  children: ReactNode
}

export function LocalFileLink({ target, href, conversationId, variant, children }: FileLinkProps) {
  const t = useT()
  const hints = useContext(AnswerFilePaths)
  const file = withAnswerPath(target, hints)
  const [choice, setChoice] = useState<(Matches & { select: (path: string) => void }) | null>(null)
  const request = useRef(0)
  useLayoutEffect(() => () => { request.current++ }, [conversationId, file.path, file.line, hints])

  async function activate(reveal = false) {
    const owner = environmentView()
    const id = ++request.current
    const current = () => id === request.current && environmentView() === owner
    const select = (path: string) => {
      if (!current()) return Promise.resolve()
      if (reveal) return api.revealLocalFile(path, conversationId)
      openLocalTarget({ ...file, path }, href, conversationId, t.chatMsgOpenLinkFailed)
      return Promise.resolve()
    }
    if (isBareFile(file)) {
      const known = hints?.get(file.name)
      const matches = known?.length ? { paths: known, truncated: false }
        : conversationId && owner.primaryLocal
          ? await workspaceFiles(conversationId, file.name).catch(() => undefined)
          : undefined
      if (!current()) return
      if (matches) {
        if (matches.paths.length === 1 && !matches.truncated) return select(matches.paths[0])
        setChoice({ ...matches, select: path => {
          setChoice(null)
          void select(path).catch(() => notifyError(t.chatMsgRevealLocationFailed))
        } })
        return
      }
    }
    return select(file.path)
  }
  const { onContextMenu, menu } = useFileLocationMenu(
    !isViewingRemoteEnvironment() && !file.folder && (conversationId || /^(?:[a-z]:[\\/]|\/)/i.test(file.path)) ? () => activate(true) : undefined,
  )
  const onClick = () => { void activate() }
  return (
    <>
      <FilePreview file={file}>
        {variant === 'link' ? (
          <a role="link" tabIndex={0} onContextMenu={onContextMenu}
            className="cursor-pointer font-medium text-[var(--accent)] no-underline hover:underline hover:decoration-1 hover:underline-offset-[3px]"
            onKeyDown={event => {
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault()
                onClick()
              }
            }}
            onClick={event => { event.preventDefault(); onClick() }}>
            {children}
          </a>
        ) : (
          <button type="button" onClick={onClick} onContextMenu={onContextMenu}
            className={variant === 'source' ? 'kv-citation-row' : 'chat-inline-entity'}
            data-entity-kind={variant === 'inline' ? 'file' : undefined}
            data-file-mention={variant === 'inline' ? file.path : undefined}>
            {children}
          </button>
        )}
      </FilePreview>
      {menu}
      {choice && (
        <Modal ariaLabel={t.chatMsgChooseFile} onClose={() => setChoice(null)} className="!max-w-[min(440px,90vw)]">
          <h3 className="mb-2 text-sm font-semibold">{t.chatMsgChooseFile}</h3>
          {choice.truncated && <p className="mb-2 text-xs text-neutral-500">{t.chatMsgFileSearchIncomplete}</p>}
          <div className="max-h-[50vh] space-y-0.5 overflow-auto">
            {choice.paths.map(path => (
              <button key={path} type="button" className="kv-menu-item !h-auto min-h-9 !py-2" onClick={() => choice.select(path)}>
                <FileIcon name={file.name} size={16} />
                <span dir="ltr" className="min-w-0 break-all">{path}</span>
              </button>
            ))}
          </div>
          <div className="mt-3 flex justify-end">
            <Button onClick={() => setChoice(null)}>{t.cancel}</Button>
          </div>
        </Modal>
      )}
    </>
  )
}

export function InlineFileEntity({ file, conversationId }: { file: ParsedInlineFileRef; conversationId?: string | null }) {
  const target = { ...file, line: file.line, preview: !file.folder && canPreviewFile(file.name, file.line) }
  return (
    <LocalFileLink variant="inline" target={target} href={file.path} conversationId={conversationId}>
      <FileIcon name={file.name} folder={file.folder} size="1em" className="inline-block" />
      {'\u2060'}
      <span>{file.displayName}</span>
    </LocalFileLink>
  )
}
