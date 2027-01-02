import { createContext, useContext, useRef, type ProfilerOnRenderCallback, type ReactNode } from 'react'
import type { ChatHookPayload } from '../api/tauri'
import type { Lang } from '../components/i18n'
import type { QueuedMessage } from './hooks/useMessageQueue'
import type { ChatImageViewerItem } from './imageViewer'
import type { InputBarProps } from './InputBar'
import type { MessageListProps } from './MessageList'
import { shallowEqualRecord } from './sidebarProjectionStore'
import type { Conversation } from './types'

export interface WorkbenchPaneSlice {
  skipPaneEnter?: boolean
  titlebarControls: ReactNode
  usesNativeTitlebar: boolean
  sidebarCollapsed: boolean
  titlebarRowClass: string
  titlebarMacInsetClass: string
  onToggleSidebar: () => void
  onNewConversation: () => void
  protocolVersionMismatch: boolean
  showEmptyHero: boolean
  externalAgentId?: string | null
  currentAssistantName: string | null
  selectedProjectName: string | null
  selectedSetName: string | null
  draftOnlyComposer: boolean
  usesExternalRuntime: boolean
  onOpenConversation?: (id: string, focusMessageId?: string) => void
  hookWarning: ChatHookPayload | null
  currentConversationId: string | null
  currentConversation: Pick<Conversation, 'id' | 'title' | 'moved_to' | 'movedTo' | 'link_origin' | 'linkOrigin'> | null
  onRetryConversation?: (requestId: number) => void
  onReloadConversation?: (conversationId: string) => void
  onDismissHookWarning: () => void
  importedHistoryStale: boolean
  pendingSlot: ReactNode
  lang: Lang
  imageViewerItem: ChatImageViewerItem | null
  imageViewerToolbarInTitlebar: boolean
  imageViewerToolbarHost: HTMLDivElement | null
  onCloseImageViewer: () => void
  onRender: ProfilerOnRenderCallback
}

export interface WorkbenchTimelineSlice {
  messageListProps: MessageListProps
  queuedMessages: QueuedMessage[]
  canInsertQueuedMessage: boolean
  onInsertQueuedMessage: (id: string) => void
  onRemoveQueuedMessage: (id: string) => void
  onRestoreQueuedMessage: (messageId: string) => void
}

export interface WorkbenchComposerSlice {
  inputBarProps: InputBarProps
  isMovedReadOnly: boolean
}

export interface ConversationWorkbenchSlices {
  pane: WorkbenchPaneSlice
  timeline: WorkbenchTimelineSlice
  composer: WorkbenchComposerSlice
}

export const WorkbenchPaneContext = createContext<WorkbenchPaneSlice | null>(null)
export const WorkbenchTimelineContext = createContext<WorkbenchTimelineSlice | null>(null)
export const WorkbenchComposerContext = createContext<WorkbenchComposerSlice | null>(null)

function sameTimelineSlice(a: WorkbenchTimelineSlice, b: WorkbenchTimelineSlice): boolean {
  if (Object.is(a, b)) return true
  return a.queuedMessages === b.queuedMessages
    && a.canInsertQueuedMessage === b.canInsertQueuedMessage
    && a.onInsertQueuedMessage === b.onInsertQueuedMessage
    && a.onRemoveQueuedMessage === b.onRemoveQueuedMessage
    && a.onRestoreQueuedMessage === b.onRestoreQueuedMessage
    && shallowEqualRecord(a.messageListProps, b.messageListProps)
}

function sameComposerSlice(a: WorkbenchComposerSlice, b: WorkbenchComposerSlice): boolean {
  if (Object.is(a, b)) return true
  return a.isMovedReadOnly === b.isMovedReadOnly
    && shallowEqualRecord(a.inputBarProps, b.inputBarProps)
}

/**
 * 在同一轮 React 渲染提交内按浅比较稳定三个独立切片引用：
 * - 与 `streamingStore` 同帧原子提交，杜绝跨会话切换时的 1 帧撕裂；
 * - 三个独立 Context 确保输入栏状态变化不触发 `MessageList` 或 `ChatConversationPane` 重渲，反之亦然。
 */
export function useStabilizedWorkbenchSlices(next: ConversationWorkbenchSlices): ConversationWorkbenchSlices {
  const paneRef = useRef(next.pane)
  if (!shallowEqualRecord(paneRef.current, next.pane)) {
    paneRef.current = next.pane
  }

  const timelineRef = useRef(next.timeline)
  if (!sameTimelineSlice(timelineRef.current, next.timeline)) {
    timelineRef.current = next.timeline
  }

  const composerRef = useRef(next.composer)
  if (!sameComposerSlice(composerRef.current, next.composer)) {
    composerRef.current = next.composer
  }

  return {
    pane: paneRef.current,
    timeline: timelineRef.current,
    composer: composerRef.current,
  }
}

export function useWorkbenchPaneSlice(): WorkbenchPaneSlice {
  const slice = useContext(WorkbenchPaneContext)
  if (!slice) throw new Error('WorkbenchPaneContext is required when rendering ChatConversationPane')
  return slice
}

export function useWorkbenchTimelineSlice(): WorkbenchTimelineSlice {
  const slice = useContext(WorkbenchTimelineContext)
  if (!slice) throw new Error('WorkbenchTimelineContext is required when rendering ChatConversationPane')
  return slice
}

export function useWorkbenchComposerSlice(): WorkbenchComposerSlice {
  const slice = useContext(WorkbenchComposerContext)
  if (!slice) throw new Error('WorkbenchComposerContext is required when rendering ChatConversationPane')
  return slice
}
