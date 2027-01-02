import { canUseHostDialogs } from './environmentIpc'
import { isRemoteWebSession } from './remoteBridge'
import { api, isTauriRuntime } from './tauri'

const SUPPORTED_PASTED_IMAGE_MIMES = new Set([
  'image/png',
  'image/jpeg',
  'image/jpg',
  'image/gif',
  'image/webp',
  'image/bmp',
  'image/tiff',
  'image/heic',
  'image/heif',
])

const IMAGE_EXTENSIONS = new Set([
  'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'tif', 'tiff', 'heic', 'heif', 'svg', 'avif',
])

const VIDEO_EXTENSIONS = new Set(['mp4', 'mov', 'webm', 'm4v', 'avi', 'mkv'])

export interface UploadedRemoteAttachment {
  id: string
  type: 'image' | 'video' | 'file'
  name: string
  path: string
  sizeBytes: number
}

/** 当前是否正在查看远端宿主机（包含桌面端连远程设备与 Remote Web 浏览器）。 */
export function isViewingRemoteEnvironment(): boolean {
  return isRemoteWebSession() || !canUseHostDialogs()
}

/** 当前是否是本机桌面端窗口正在查看另一台远端设备。 */
export function isDesktopViewingRemote(): boolean {
  return isTauriRuntime() && !isRemoteWebSession() && !canUseHostDialogs()
}

export function fileBasename(path: string): string {
  const normalized = path.replace(/\\/g, '/')
  return normalized.split('/').filter(Boolean).pop() || 'attachment'
}

export function parseBase64DataUrl(dataUrl: string): { mimeType: string; dataBase64: string } | null {
  const match = /^data:([^;,]+);base64,([\s\S]+)$/i.exec(dataUrl.trim())
  if (!match) return null
  return { mimeType: match[1].trim().toLowerCase(), dataBase64: match[2].trim() }
}

function decodedByteLength(base64: string): number {
  const clean = base64.replace(/\s+/g, '')
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0
  return Math.max(0, Math.floor((clean.length * 3) / 4) - padding)
}

/**
 * 桌面端查看远端设备时，把选定/拖入/剪贴板复制的本机文件路径在本机读出字节，
 * 自动上传至当前活跃远端宿主的临时附件区，返回远端可直接使用的附件信息。
 */
export async function uploadLocalPathsToActiveHost(paths: string[]): Promise<UploadedRemoteAttachment[]> {
  const uploaded: UploadedRemoteAttachment[] = []
  for (const rawPath of paths) {
    const path = rawPath.trim()
    if (!path) continue
    const local = await api.chatReadLocalAttachment(path)
    if (!local.success || !local.data) {
      throw new Error(local.error || `无法读取本机文件：${fileBasename(path)}`)
    }
    const parsed = parseBase64DataUrl(local.data)
    if (!parsed) {
      throw new Error(`无法解析本机文件内容：${fileBasename(path)}`)
    }
    const name = fileBasename(path)
    const ext = name.split('.').pop()?.toLowerCase() ?? ''
    const sizeBytes = decodedByteLength(parsed.dataBase64)
    if (SUPPORTED_PASTED_IMAGE_MIMES.has(parsed.mimeType)) {
      const saved = await api.chatSavePastedImage(name, parsed.mimeType, parsed.dataBase64)
      if (!saved.success || !saved.path || !saved.name) {
        throw new Error(saved.error || `上传图片失败：${name}`)
      }
      uploaded.push({
        id: `pending-att-${crypto.randomUUID()}`,
        type: 'image',
        name: saved.name,
        path: saved.path,
        sizeBytes,
      })
      continue
    }
    const saved = await api.chatSavePastedAttachment(name, parsed.dataBase64)
    if (!saved.success || !saved.path || !saved.name) {
      throw new Error(saved.error || `上传文件失败：${name}`)
    }
    const savedExt = saved.name.split('.').pop()?.toLowerCase() ?? ext
    uploaded.push({
      id: `pending-att-${crypto.randomUUID()}`,
      type: IMAGE_EXTENSIONS.has(savedExt) ? 'image' : VIDEO_EXTENSIONS.has(savedExt) ? 'video' : 'file',
      name: saved.name,
      path: saved.path,
      sizeBytes,
    })
  }
  return uploaded
}
