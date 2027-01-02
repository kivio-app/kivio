import { invokeEntity as invoke } from '../api/environmentIpc'
import { isViewingRemoteEnvironment } from './remoteFileTransfer'

/** Persisted attachments use a bare filename; generated files use absolute paths. */
export function fileLocationAction(path?: string | null, conversationId?: string | null): (() => Promise<void>) | undefined {
  if (!path || isViewingRemoteEnvironment()) return undefined
  if (/^(?:[a-z]:[\\/]|\/|\\\\)/i.test(path)) {
    return () => invoke('chat_reveal_generated_artifact', { path })
  }
  if (conversationId && !/[\\/:]/.test(path) && path !== '.' && path !== '..') {
    return () => invoke('chat_reveal_attachment', { path, conversationId })
  }
  return undefined
}
