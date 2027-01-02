import { createContext } from 'react'
import { api } from '../../api/tauri'
import { notifyError } from '../../components/appNoticeStore'
import { isSourceCodeFile } from '../../components/fileIconVisual'
import { requestDockPreview } from '../dock/dockPreview'
import { isViewingRemoteEnvironment, openRemoteFileOnViewer } from '../remoteFileTransfer'
import { ROOT_FILE_LINE_RE, stripAsciiControlChars } from './markdownUtils'

export function localLinkTarget(href: string, options?: { rawPath?: boolean }) {
  // 先剥离 ASCII 控制字符并 trim；对字面 file:// 先解析 URL 再对 pathname 解码一次，
  // 避免 %3F/%23 截断路径或 %2520 二次解码；对非 rawPath 的普通 href 先解码一次以防
  // `java\tscript:` 或 `file%3A//evil.example/...` 绕过协议与主机校验。
  const raw = stripAsciiControlChars(href).trim()
  if (!raw) return null
  let path: string
  let line: number | undefined
  if (/^file:\/\//i.test(raw)) {
    const colonLine = !raw.includes('#') ? /:(\d+)(?:[:-]\d+)?$/.exec(raw) : null
    const urlInput = colonLine ? raw.slice(0, colonLine.index) : raw
    try {
      const url = new URL(urlInput)
      if (url.hostname && url.hostname !== 'localhost') return null
      const hashLine = /^#L(\d+)(?:C\d+)?(?:-L?\d+(?:C\d+)?)?$/i.exec(url.hash)
      line = hashLine ? Number(hashLine[1]) : colonLine ? Number(colonLine[1]) : undefined
      path = stripAsciiControlChars(safeDecodeURIComponent(url.pathname))
    } catch {
      return null
    }
  } else {
    const normalized = options?.rawPath ? raw : stripAsciiControlChars(safeDecodeURIComponent(raw)).trim()
    if (!normalized) return null
    if (
      /^[a-z][\w+.-]*:/i.test(normalized)
      && !/^(?:sandbox:\/\/|sandbox:\/|file:\/\/|[a-z]:[\\/])/i.test(normalized)
      && !ROOT_FILE_LINE_RE.test(normalized)
    ) {
      return null
    }
    const position = /(?:#L(\d+)(?:C\d+)?(?:-L?\d+(?:C\d+)?)?|:(\d+)(?:[:-]\d+)?)$/i.exec(normalized)
    path = position ? normalized.slice(0, position.index) : normalized.replace(/(\.(?:md|markdown))#[^/\\]*$/i, '$1')
    path = path.trim()
    if (!path) return null
    if (/^sandbox:\/\//i.test(path)) {
      path = `/${path.slice('sandbox://'.length).replace(/^\/+/, '')}`
    } else if (/^sandbox:\//i.test(path)) {
      path = path.slice('sandbox:'.length)
    } else if (/^file:\/\//i.test(path)) {
      try {
        const url = new URL(path)
        if (url.hostname && url.hostname !== 'localhost') return null
        path = stripAsciiControlChars(url.pathname)
      } catch {
        return null
      }
    } else if (/^[a-z][\w+.-]*:/i.test(path) && !/^[a-z]:[\\/]/i.test(path)) {
      return null
    }
    line = position ? Number(position[1] ?? position[2]) : undefined
  }
  path = path.replace(/^\/(?=[a-z]:[\\/])/i, '')
  if (!path || /^[\\/]{2}/.test(path)) return null
  const folder = /[\\/]$/.test(path)
  const trimmed = path.replace(/[\\/]+$/, '')
  const name = trimmed.slice(Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\')) + 1)
  const extensionless = EXTENSIONLESS_FILES.has(name.toLowerCase())
  const looksLikeFile = /\.[^.]+$/.test(name) || extensionless
  return { path, name, folder: folder || !looksLikeFile, preview: !folder && canPreviewFile(name, line), line }
}

// HTML defaults to the system browser unless the link explicitly requests a source line.
export function canPreviewFile(name: string, line?: number) {
  return (line !== undefined || !BROWSER_DOCUMENT_SUFFIX.test(name))
    && (EXTENSIONLESS_FILES.has(name.toLowerCase()) || isSourceCodeFile(name) || TEXT_FILE_SUFFIX.test(name))
}

export const BROWSER_DOCUMENT_SUFFIX = /\.(?:html?|xhtml)$/i
export const TEXT_FILE_SUFFIX = /\.(?:md|markdown|mdx|rst|txt|log|tex|bib|jsonc?|jsonl|ya?ml|toml|ini|cfg|conf|env|properties|xml|csv|tsv|lock|diff|patch|gitignore|gitattributes|editorconfig|cs|fs|dart|lua|pl|r|scala|gradle|clj|exs?|erl|hs|ml|mm?|s|asm|zig|proto|graphql|sass|styl|sol|tf|cmake|ipynb|fish|psm1|cmd|astro)$/i
export const EXTENSIONLESS_FILES = new Set(['makefile', 'dockerfile', 'license', 'readme', 'changelog', 'procfile', 'gemfile', 'rakefile', 'justfile'])

export function safeDecodeURIComponent(value: string): string {
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

export function decodeKivioInternalUrl(value: string): string {
  const internalLink = /^https:\/\/kivio\.local\/__kivio-(file|local)\?target=(.*)$/i.exec(value)
  return internalLink ? safeDecodeURIComponent(internalLink[2]) : value
}

export type LocalTarget = NonNullable<ReturnType<typeof localLinkTarget>>

export type FilePaths = ReadonlyMap<string, readonly string[]>
export const AnswerFilePaths = createContext<FilePaths | undefined>(undefined)

// Only bare names lack a location. Even "./name" is an explicit path.
export function isBareFile(target: LocalTarget) {
  return !target.folder && target.path === target.name && !/[/\\:]/.test(target.path)
}

export function withAnswerPath(target: LocalTarget, paths?: FilePaths) {
  const matches = isBareFile(target) && paths?.get(target.name)
  return matches && matches.length === 1 ? { ...target, path: matches[0] } : target
}

export function openLocalTarget(
  localTarget: LocalTarget,
  cleanedHref: string,
  conversationId: string | null | undefined,
  errorLabel: string,
) {
  if (localTarget.preview && requestDockPreview(localTarget.path, { line: localTarget.line, conversationId })) return
  if (isViewingRemoteEnvironment() && !localTarget.folder) {
    void openRemoteFileOnViewer({
      path: localTarget.path,
      name: localTarget.name,
      conversationId,
    }).catch((err) => notifyError(errorLabel + String(err)))
    return
  }
  const path = localTarget.line !== undefined || !/^file:\/\//i.test(cleanedHref)
    ? localTarget.path : cleanedHref
  void api
    .openLocalFile(path, conversationId)
    .catch((err) => notifyError(errorLabel + String(err)))
}
