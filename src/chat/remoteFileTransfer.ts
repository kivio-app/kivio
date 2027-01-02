import { invokeEntity } from '../api/environmentIpc'
import { isRemoteWebSession } from '../api/remoteBridge'
import {
  fileBasename,
  isDesktopViewingRemote,
  isViewingRemoteEnvironment,
  parseBase64DataUrl,
  uploadLocalPathsToActiveHost,
} from '../api/remoteFileUpload'
import { api } from '../api/tauri'
import { openChatImageViewer } from './imageViewer'
import { isTauriRuntime } from './utils'

export {
  isDesktopViewingRemote,
  isViewingRemoteEnvironment,
  uploadLocalPathsToActiveHost,
}

function isAbsolutePath(path: string): boolean {
  return /^(?:[a-z]:[\\/]|\/|\\\\)/i.test(path.trim())
}

function openDataUrlInBrowser(name: string, dataUrl: string): void {
  const parsed = parseBase64DataUrl(dataUrl)
  if (!parsed) throw new Error(`无法解析文件内容：${name}`)
  const binary = atob(parsed.dataBase64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i)
  const blob = new Blob([bytes], { type: parsed.mimeType })
  const url = URL.createObjectURL(blob)
  const previewableInTab =
    parsed.mimeType === 'application/pdf' ||
    parsed.mimeType.startsWith('text/') ||
    parsed.mimeType.startsWith('image/')
  if (previewableInTab) {
    window.open(url, '_blank', 'noopener,noreferrer')
  } else {
    const a = document.createElement('a')
    a.href = url
    a.download = name
    document.body.appendChild(a)
    a.click()
    a.remove()
  }
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

/**
 * 查看远端设备时点击非文本文件 / 图片 / 附件 / 生成产物：
 * 从远端宿主拉取字节，图片直接进应用内看图器，其它文件在当前查看端本机打开或下载，
 * 避免把 `open_local_file` / `chat_open_attachment` 发给远端撞 403 `local_only`。
 */
export async function openRemoteFileOnViewer(params: {
  path: string
  name?: string
  conversationId?: string | null
  workspaceRelative?: boolean
}): Promise<void> {
  let rawPath = params.path.trim()
  if (/^file:\/\//i.test(rawPath)) {
    try {
      const parsedUrl = new URL(rawPath)
      rawPath = decodeURIComponent(parsedUrl.pathname).replace(/^\/(?=[a-z]:[\\/])/i, '')
    } catch {
      // Keep original path when URL parsing fails.
    }
  }
  if (!rawPath) throw new Error('文件路径为空')
  const name = params.name?.trim() || fileBasename(rawPath)
  const abs = isAbsolutePath(rawPath)
  const hasSlash = rawPath.includes('/') || rawPath.includes('\\')

  const readOnce = (workspaceRelative: boolean) =>
    invokeEntity<{ success: boolean; data?: string; error?: string }>('chat_read_attachment', {
      conversationId: params.conversationId ?? null,
      path: rawPath,
      ...(workspaceRelative ? { workspaceRelative: true } : {}),
    })

  let result: { success: boolean; data?: string; error?: string }
  if (params.workspaceRelative === true) {
    result = await readOnce(true)
  } else if (params.workspaceRelative === false || abs) {
    result = await readOnce(false)
  } else if (hasSlash && params.conversationId) {
    result = await readOnce(true)
  } else {
    try {
      result = await readOnce(false)
    } catch (err) {
      if (params.conversationId) {
        result = await readOnce(true)
      } else {
        throw err
      }
    }
  }

  if (!result.success || !result.data) {
    throw new Error(result.error || `无法读取远端文件：${name}`)
  }

  const parsed = parseBase64DataUrl(result.data)
  if (parsed?.mimeType.startsWith('image/')) {
    // result.data 已经是完整原图，不传 path 以避免 ChatImageViewer 再发一次不带 workspaceRelative 的冗余读图请求。
    openChatImageViewer({
      src: result.data,
      alt: name,
      name,
    })
    return
  }

  if (isTauriRuntime() && !isRemoteWebSession()) {
    await api.openDataUrlFile(name, result.data)
    return
  }
  openDataUrlInBrowser(name, result.data)
}
