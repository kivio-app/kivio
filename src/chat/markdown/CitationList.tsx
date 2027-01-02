import { memo, useId, useState } from 'react'
import { ArrowUpRight, BookOpen, ChevronDown, FileText } from 'lucide-react'
import { useLang, useT } from '../../components/i18n'
import { ChatDisclosureBody } from '../ChatDisclosureBody'
import { SiteIcon } from '../linkSiteIcon'
import { CitationSource } from './CitationChip'
import { isWebCitation } from './citationModel'
import { LocalFileLink } from './LocalFileLink'
import { sourceDate, sourceText } from './sourcePresentation'
import type { SourceRow } from './sourceRows'

function origin(row: SourceRow) {
  if (row.kind === 'file') return 'file'
  return isWebCitation(row.hit) ? 'web:' + row.hit.host : 'library'
}

// Keep the cluster small and reserve a place for local material in mixed replies.
function previewOrigins(rows: SourceRow[]) {
  const websites = new Map<string, SourceRow>()
  const documents = new Map<string, SourceRow>()
  for (const row of rows) {
    const key = origin(row)
    const group = key.startsWith('web:') ? websites : documents
    if (group.size < 3 && !group.has(key)) group.set(key, row)
  }
  return [...Array.from(websites.values()).slice(0, 3 - documents.size), ...documents.values()]
}

function SourceMark({ row }: { row: SourceRow }) {
  const hit = row.kind === 'citation' ? row.hit : null
  const web = isWebCitation(hit) ? hit : null
  return (
    <span className="kv-source-mark" aria-hidden data-kind={web ? 'web' : hit ? 'library' : 'file'}>
      {web ? (
        <SiteIcon url={web.url} badgeFallback={web.host.slice(0, 1).toUpperCase()} />
      ) : hit ? <BookOpen size={13} /> : <FileText size={13} />}
    </span>
  )
}

function SourceItem({ row, number, conversationId }: {
  row: SourceRow; number: number; conversationId?: string | null
}) {
  const t = useT()
  const lang = useLang()
  const hit = row.kind === 'citation' ? row.hit : null
  const web = isWebCitation(hit) ? hit : null
  const kb = isWebCitation(hit) ? null : hit
  const canOpen = !kb || Boolean(kb.kbId && kb.docId)
  const title = row.kind === 'file' ? row.target.name : sourceText(web?.title) || web?.host || kb?.docName
  const detail = row.kind === 'file'
    ? [row.target.name.match(/\.([a-z0-9]{1,8})$/i)?.[1].toUpperCase() || t.chatMdFile, row.read ? t.chatMdFileRead : t.chatMdFileMention]
    : web ? [web.host, sourceDate(web.publishedDate, lang)] : [t.chatMdLibrary, kb?.page && t.chatMdPage.replace('{n}', String(kb.page)), kb?.headingPath]

  const content = (
    <>
      <span className="kv-source-number">{number}</span>
      <span dir="auto" className="kv-source-title truncate">{title}</span>
      <SourceMark row={row} />
      <span className="kv-source-detail truncate" dir="auto">{detail.filter(Boolean).join(' · ')}</span>
      {canOpen && <ArrowUpRight size={14} className="kv-source-open" aria-hidden />}
    </>
  )
  return row.kind === 'citation' ? <CitationSource hit={row.hit}>{content}</CitationSource> : (
    <LocalFileLink variant="source" target={row.target} href={row.href} conversationId={conversationId}>
      {content}
    </LocalFileLink>
  )
}

export const CitationList = memo(function CitationList({
  sources: rows, conversationId,
}: { sources: SourceRow[]; conversationId?: string | null }) {
  const t = useT()
  const [open, setOpen] = useState(false)
  const id = useId()
  if (!rows.length) return null
  return (
    <div className="kv-sources not-prose min-w-0 pt-1 text-xs">
      <button
        type="button"
        className="kv-citation-toggle"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        data-chat-disclosure
        onClick={() => setOpen(value => !value)}
      >
        <span className="kv-source-stack" aria-hidden>
          {previewOrigins(rows).map(row => <SourceMark key={origin(row)} row={row} />)}
        </span>
        {(rows.length === 1 ? t.chatMdSingleSource : t.chatMdSourceCount).replace('{n}', String(rows.length))}
        <ChevronDown size={14} aria-hidden className="kv-sources-chevron" />
      </button>
      <ChatDisclosureBody open={open}>
        {() => (
          <ol id={id} aria-label={t.chatMdSources} className="kv-sources-list">
            {rows.map((row, index) => (
              <li key={row.kind + row.key}>
                <SourceItem row={row} number={index + 1} conversationId={conversationId} />
              </li>
            ))}
          </ol>
        )}
      </ChatDisclosureBody>
    </div>
  )
})
