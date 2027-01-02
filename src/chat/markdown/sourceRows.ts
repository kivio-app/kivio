import type { Nodes, Paragraph, Root } from 'mdast'
import { toString } from 'mdast-util-to-string'
import remarkParse from 'remark-parse'
import { unified } from 'unified'
import { parseInlineFileReference } from '../composer/slashCommands'
import { canonicalToolName, toolCallPathList, type TimelineGroupItem } from '../segments'
import { normalizeToolCallStatus } from '../toolStatus'
import type { ToolCallRecord } from '../types'
import { citationKey, hostOf, isWebCitation, remarkCitations, type CitationKey, type CitationView, type WebCitationRef } from './citationModel'
import { decodeKivioInternalUrl, localLinkTarget, withAnswerPath, type LocalTarget } from './localLink'

export type SourceInput = {
  citations?: ReadonlyMap<CitationKey, CitationView>
  items?: TimelineGroupItem[]
  text?: string
  toolCalls: ToolCallRecord[]
}

type DocumentRow = { kind: 'citation'; key: string; hit: CitationView; numbers: number[] }
type FileRow = { kind: 'file'; key: string; target: LocalTarget; href: string; read: boolean }
export type SourceRow = DocumentRow | FileRow
const parser = unified().use(remarkParse)
const fileReads = new Set(['read', 'read_file', 'view_file', 'read_text_file', 'read_many_files', 'read_multiple_files'])
const fileWrites = new Set(['write', 'write_file', 'write_to_file', 'edit', 'edit_file'])

function webKey(url: string) {
  if (!/^https?:\/\//i.test(url)) return null
  try {
    const parsed = new URL(url)
    if (!parsed.hostname || parsed.username || parsed.password) return null
    return parsed.href
  } catch {
    return null
  }
}

function fileKey(path: string) {
  const normalized = path.replace(/\\/g, '/').replace(/^(?:\.\/)+/, '')
  return /^[a-z]:\//i.test(normalized) ? normalized.toLowerCase() : normalized
}

const sourceHeading = /^(?:参考(?:资料|来源|文献|链接)?|引用(?:来源)?|来源|references?|sources?)\s*[:：]?$/i

function isSourceHeading(node: Root['children'][number] | undefined) {
  return (node?.type === 'heading' || node?.type === 'paragraph')
    && sourceHeading.test(toString(node).trim()) && node.children.every(n => n.type === 'text' || n.type === 'strong')
}

// In a trailing "[1] [Title](url)" list the number names the adjacent URL,
// not the first hit of the last search. Read those pairs before remark turns
// the numbers into chips. Only consume complete, link-only Markdown blocks.
function numberedLinks(block: Paragraph) {
  const pairs: [number, string][] = []
  let prefix = ''
  let labelled = false
  for (const node of block.children) {
    if (node.type === 'text' || node.type === 'break'
      || (node.type === 'strong' && node.children.every(child => child.type === 'text'))) {
      prefix += node.type === 'break' ? '\n' : toString(node)
      continue
    }
    if (node.type !== 'link' || node.children.some(child => child.type === 'image')) return
    const match = /\[([1-9]\d{0,2})\]\s*$/.exec(prefix)
    const key = webKey(decodeKivioInternalUrl(node.url))
    if (!match || !key) return
    const before = prefix.slice(0, match.index).trim()
    if (!pairs.length && sourceHeading.test(before)) labelled = true
    else if (!/^[,，、;；·|]*$/.test(before)) return
    pairs.push([Number(match[1]), key])
    prefix = ''
  }
  if (pairs.length && /^[.。]?$/.test(prefix.trim())) return { pairs, labelled }
}

function numberedFooter(tree: Root) {
  const targets = new Map<number, string>()
  let start = tree.children.length
  while (start > 0) {
    const block = tree.children[start - 1]
    const lines = block.type === 'list'
      ? block.children.map(item => item.children.length === 1 ? item.children[0] : null)
      : [block]
    const groups = lines.map(line => line?.type === 'paragraph' ? numberedLinks(line) : undefined)
    if (!groups.every(group => group !== undefined)) break
    for (const group of groups) {
      for (const [number, key] of group.pairs) {
        if (targets.has(number) && targets.get(number) !== key) return
        targets.set(number, key)
      }
    }
    start--
    if (block.type === 'list' || groups[0].labelled) break
  }
  if (!targets.size) return
  if (isSourceHeading(tree.children[start - 1])) start--
  const offset = tree.children[start].position?.start.offset
  if (offset != null) return { start, offset, targets }
}

// Examine only the last Markdown block, after collecting its original links.
// A code example, unknown marker or another sentence must stay in the answer.
function sourceFooterOffset(tree: Root, citations: SourceInput['citations'], used: Set<CitationKey>) {
  const last = tree.children.at(-1)
  const heading = tree.children.at(-2)
  if (!last || !heading || (last.type !== 'paragraph' && last.type !== 'list')) return
  const headed = isSourceHeading(heading)

  function isSourceLine(p: Paragraph, needsLabel: boolean) {
    // First part is the label, followed by the text after each link.
    const parts = ['']
    let singleTitle: string | undefined
    let hasWebLink = false
    for (const node of p.children) {
      if (node.type === 'text' || (node.type === 'strong' && parts.length === 1 && !parts[0])) {
        parts[parts.length - 1] += toString(node)
        continue
      }
      if (node.type !== 'link') return false
      if (node.url.startsWith('#kb-cite-')) {
        const key = citationKey(node.url.slice('#kb-cite-'.length))
        const hit = citations?.get(key)
        if (!hit || !used.has(key) || (isWebCitation(hit) && !webKey(hit.url))) return false
        singleTitle = isWebCitation(hit) ? hit.title : hit.docName
      } else {
        if (!webKey(node.url)) return false
        hasWebLink = true
      }
      parts.push('')
    }
    const label = parts.shift()?.trim() ?? ''
    if (!parts.length || (needsLabel ? !sourceHeading.test(label) || !/[:：]$/.test(label) : label !== '')) return false
    parts[parts.length - 1] = parts[parts.length - 1].trim().replace(/[。.]$/, '')
    if (hasWebLink) return parts.every(part => /^[\s,，、;；·|]*$/.test(part))
    if (parts.length === 1) return !parts[0] || parts[0] === singleTitle
    return parts.every(title => title.length <= 180 && !/[\u005b\u005d。！？!?\n]|\.\s+\p{L}/u.test(title.trim()))
  }

  if (last.type === 'list' && headed) {
    if (!last.children.every(item => item.children.length === 1 && item.children[0].type === 'paragraph'
      && isSourceLine(item.children[0], false))) return
  } else if (last.type !== 'paragraph' || !isSourceLine(last, !headed)) return
  return (headed ? heading : last).position?.start.offset
}

// The visible timeline can be virtualized. Work from this turn's answer segments only.
// A successful read is evidence of access. A link alone is only a reference.
export function answerSources({ citations, items, text, toolCalls }: SourceInput) {
  const files = new Map<string, FileRow>()
  // Build the name index once for this reply. Writes can resolve a mention,
  // but only reads contribute a source on their own.
  const filePaths = new Map<string, string[]>()
  const reads: string[] = []
  for (const call of toolCalls) {
    if (call.sensitive || normalizeToolCallStatus(call.status) !== 'completed') continue
    const name = canonicalToolName(call)
    const read = fileReads.has(name)
    if (!read && !fileWrites.has(name)) continue
    for (const path of toolCallPathList(call)) {
      const target = localLinkTarget(path, { rawPath: true })
      if (!target || target.folder || !target.name) continue
      if (read) reads.push(path)
      const matches = filePaths.get(target.name) ?? []
      if (!matches.some(item => fileKey(item) === fileKey(target.path))) matches.push(target.path)
      filePaths.set(target.name, matches)
    }
  }
  const links = new Map<string, WebCitationRef>()
  const used = new Set<CitationKey>()
  const collectMarkers = remarkCitations(undefined, key => used.add(key))()
  let targets: Map<number, string> | undefined

  function addFile(href: string, read: boolean, rawPath = false) {
    const parsed = localLinkTarget(href, rawPath ? { rawPath: true } : undefined)
    if (!parsed || parsed.folder || !parsed.name) return
    const target = withAnswerPath(parsed, filePaths)
    const key = fileKey(target.path)
    const previous = files.get(key)
    if (previous) {
      previous.read ||= read
      if (target.line && !previous.target.line) previous.target = target
    } else files.set(key, { kind: 'file', key, target, href, read })
  }

  function addLink(raw: string, label: string) {
    const href = decodeKivioInternalUrl(raw).trim()
    const key = webKey(href)
    if (!key) {
      if (href && !href.startsWith('#')) addFile(href, false)
      return
    }
    if (!links.has(key)) {
      const host = hostOf(key)
      const title = label.trim()
      links.set(key, { kind: 'web', n: 0, title: title && !/^\d+$/.test(title) ? title : host, host, url: href })
    }
  }

  function collect(markdown: string, final: boolean, hasEarlierText = false) {
    if (!/[\u005b\u0060<]/.test(markdown)) return markdown
    const tree = parser.parse(markdown)
    const definitions = new Map<string, string>()
    for (const child of tree.children) {
      if (child.type === 'definition') definitions.set(child.identifier, child.url)
    }
    function visit(node: Nodes) {
      if (node.type === 'link' || node.type === 'linkReference') {
        const url = node.type === 'link' ? node.url : definitions.get(node.identifier)
        if (url) addLink(url, toString(node))
      } else if (node.type === 'inlineCode') {
        const raw = node.value.trim()
        const file = parseInlineFileReference(raw.startsWith('@') ? raw.slice(1) : raw)
        if (file) addFile(file.path + (file.line ? '#L' + file.line : ''), false, true)
      } else if ('children' in node) node.children.forEach(visit)
    }
    visit(tree)
    const footer = final && links.size && numberedFooter(tree)
    if (footer && (footer.start > 0 || hasEarlierText)) {
      targets = footer.targets
      tree.children.length = footer.start
      collectMarkers(tree)
      return markdown.slice(0, footer.offset).trimEnd()
    }
    collectMarkers(tree)
    const offset = final && sourceFooterOffset(tree, citations, used)
    return offset ? markdown.slice(0, offset).trimEnd() : markdown
  }
  if (text) text = collect(text, true)
  const last = items?.reduce((last, item, i) => item.type === 'text' && item.segment.text?.trim() ? i : last, -1)
  let hasEarlierText = false
  for (const [index, item] of (items ?? []).entries()) {
    if (item.type !== 'text' || !item.segment.text) continue
    const body = collect(item.segment.text, index === last, hasEarlierText)
    if (body.trim()) hasEarlierText = true
    if (items && body !== item.segment.text) {
      items = items.slice()
      if (body) items[index] = { ...item, segment: { ...item.segment, text: body } }
      else items.splice(index, 1)
    }
  }
  for (const path of reads) addFile(path, true, true)

  const indexed = new Map<string, DocumentRow>()
  const display = new Map<CitationKey, CitationView>()
  for (const marker of used) {
    const toolHit = citations?.get(marker)
    const target = typeof marker === 'number' && targets?.get(marker)
    const hit = target && (!toolHit || (isWebCitation(toolHit) && webKey(toolHit.url) !== target))
      ? links.get(target) : toolHit
    if (!hit) continue
    const key = isWebCitation(hit) ? webKey(hit.url) : JSON.stringify([hit.kbId, hit.docId, hit.docName, hit.page, hit.headingPath, hit.text])
    if (!key) continue
    let row = indexed.get(key)
    if (!row) {
      const n = indexed.size + 1
      row = { kind: 'citation', key, hit: hit.n === n ? hit : { ...hit, n }, numbers: [] }
      indexed.set(key, row)
    }
    row.numbers.push(typeof marker === 'number' ? marker : hit.n)
    display.set(marker, row.hit)
  }
  for (const [key, hit] of links) {
    if (!indexed.has(key)) indexed.set(key, { kind: 'citation', key, hit, numbers: [] })
  }
  return { rows: [...indexed.values(), ...files.values()], citations: display, items, text, filePaths }
}

export function sourceRows(input: SourceInput) {
  return answerSources(input).rows
}
