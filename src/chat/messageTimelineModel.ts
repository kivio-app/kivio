import { useEffect, useState } from 'react'
import type { Range as VirtualRange, Virtualizer } from '@tanstack/react-virtual'
import type { I18n } from '../components/i18n'
import { readingGroupRowKey } from './chatReadingPosition'
import type { CompactionBoundaryView } from './compactionBoundary'
import type { ContextClearBoundaryView } from './contextClearBoundary'
import type { ConversationStreamSnapshot } from './conversationRuns'
import type { foldMessageGroups } from './messageGroups'
import {
  chatMessageLayoutRevision,
  estimateMessageRenderCost,
  estimateMessageRenderHeight,
} from './messageListVirtualization'
import type { MessageNavigatorNode } from './messageNavigator'
import { isNativeTaskToolCall, isSubagentTimelineSegment, userFollowUpId, userSteerId } from './segments'
import type { ChatMessage, Conversation, DegradedAnswer } from './types'

export const MAX_RETAINED_HTML_FRAMES = 2

export type GroupModelLabel = { providerId: string | null; model: string | null; connectionId?: string | null }

export type HistoryRenderItem =
  | { kind: 'spacer'; key: 'padding-top' | 'padding-bottom'; size: number }
  | { kind: 'message'; key: string; message: ChatMessage; sentModels?: GroupModelLabel[]; estimatedWorkDurationMs?: number }
  | { kind: 'group'; key: string; groupId: string; messages: ChatMessage[] }
  | { kind: 'agent-handoff'; key: string; handoff: NonNullable<Conversation['agent_handoffs']>[number]; pending: boolean }
  | { kind: 'fork-origin'; key: string; sourceId: string; title: string }
  | { kind: 'interruption'; key: string; message: ChatMessage }
  | { kind: 'compaction-divider'; key: string; boundary: CompactionBoundaryView }
  | { kind: 'compaction-summary'; key: string; boundary: CompactionBoundaryView }
  | { kind: 'context-clear-divider'; key: string; boundary: ContextClearBoundaryView; animate: boolean }

export type LiveBubbleState = {
  messageStreaming: boolean
  markdownStreaming: boolean
  /** 冻结帧里关掉思考态；是否正在思考由气泡自己从快照读。 */
  reasoningLive: boolean
}

export type LiveRenderItem =
  | { kind: 'live-group'; key: string; groupId: string }
  | {
    kind: 'streaming'
    key: string
    /** 已知真实消息 id 时用它，右键菜单 / 导航能定位；行 key 仍是 liveRowKey。 */
    messageId: string
    live: LiveBubbleState
  }

export type RenderItem =
  | HistoryRenderItem
  | LiveRenderItem
  | { kind: 'error'; key: 'error'; degraded?: DegradedAnswer; retryMessageId: string | null }

export type CachedSettledTimelineProjection = {
  folded: ReturnType<typeof foldMessageGroups>
  historyItems: HistoryRenderItem[]
  hasGroupItems: boolean
  measurementKeys: string[]
  measurementRevision: string
  renderIndexByKey: Map<string, number>
  outlineRenderIndexByOwner: Map<string, number>
  loadedNavigatorNodes: MessageNavigatorNode[]
}

export type CachedMessageEstimate = { width: number; cost: number; height: number }
const estimatedMessageMetricsCache = new WeakMap<ChatMessage, CachedMessageEstimate>()

export function estimateSingleMessageMetrics(message: ChatMessage, width: number): CachedMessageEstimate {
  const cached = estimatedMessageMetricsCache.get(message)
  if (cached && cached.width === width) return cached
  const textSegments = (message.segments ?? []).filter((segment) => segment.kind === 'text')
  const texts = textSegments.length > 0
    ? textSegments.map((segment) => segment.text ?? '')
    : [message.content ?? '']
  const toolCalls = message.tool_calls ?? message.toolCalls ?? []
  const artifactCount = (message.artifacts ?? []).length
    + toolCalls.reduce((sum, toolCall) => sum + (toolCall.artifacts ?? []).length, 0)
  const cost = estimateMessageRenderCost({
    texts,
    toolCallCount: toolCalls.length,
    timelineSegmentCount: (message.segments ?? []).length,
    attachmentCount: (message.attachments ?? []).length,
    artifactCount,
  })
  const height = estimateMessageRenderHeight({
    texts,
    width,
    toolCallCount: toolCalls.length,
    attachmentCount: (message.attachments ?? []).length,
    artifactCount,
  })
  const computed = { width, cost, height }
  estimatedMessageMetricsCache.set(message, computed)
  return computed
}

export function syncVirtualizerDomPositions(
  instance: Virtualizer<HTMLDivElement, HTMLDivElement>,
  sizerEl: HTMLDivElement | null,
  tailWrapEl: HTMLDivElement | null,
): void {
  const totalPx = `${instance.getTotalSize()}px`
  if (sizerEl && sizerEl.style.height !== totalPx) {
    sizerEl.style.height = totalPx
  }
  const virtualItems = instance.getVirtualItems()
  let fallbackByIndex: Map<number, HTMLElement> | null = null
  for (const vItem of virtualItems) {
    let el: HTMLElement | undefined = instance.elementsCache.get(vItem.key)
    if (!(el instanceof HTMLElement) && tailWrapEl) {
      if (!fallbackByIndex) {
        fallbackByIndex = new Map()
        for (let i = 0; i < tailWrapEl.children.length; i++) {
          const child = tailWrapEl.children[i]
          if (!(child instanceof HTMLElement)) continue
          const rawIdx = child.dataset.chatRowIndex
          if (rawIdx !== undefined) fallbackByIndex.set(Number(rawIdx), child)
        }
      }
      el = fallbackByIndex.get(vItem.index)
    }
    if (el instanceof HTMLElement) {
      const topPx = `${vItem.start}px`
      if (el.style.top !== topPx) el.style.top = topPx
    }
  }
}

export function retainedHtmlIndexes(
  root: HTMLElement | null,
  retention: { layoutKey: string; lastSeen: WeakMap<Element, number> },
  indexByKey: ReadonlyMap<string, number>,
  range: VirtualRange,
): number[] {
  if (root?.dataset.chatLayoutKey !== retention.layoutKey) return []
  const frames = root.getElementsByClassName('chat-published-html-frame')
  const candidates: Array<{ index: number; count: number; seen: number }> = []
  const now = performance.now()
  for (let i = 0; i < frames.length;) {
    const row = frames[i].closest<HTMLElement>('[data-chat-row-key]')
    if (!row) { i++; continue }
    const count = row.getElementsByClassName('chat-published-html-frame').length
    i += count
    const index = indexByKey.get(row.dataset.chatRowKey ?? '')
    if (index === undefined || count > MAX_RETAINED_HTML_FRAMES) continue
    const seen = index >= range.startIndex && index <= range.endIndex ? now : retention.lastSeen.get(row) ?? now
    retention.lastSeen.set(row, seen)
    candidates.push({ index, count, seen })
  }
  candidates.sort((a, b) => b.seen - a.seen)
  let remaining = MAX_RETAINED_HTML_FRAMES
  const retained: number[] = []
  for (const { index, count } of candidates) {
    if (count > remaining) continue
    retained.push(index)
    remaining -= count
    if (!remaining) break
  }
  return retained
}

export function useSelectedRowKeys(root: HTMLElement | null, layoutKey: string): string[] | null {
  const [selection, setSelection] = useState<{ layout: string; keys: string[] } | null>(null)
  useEffect(() => {
    if (!root) return
    let last: string[] | undefined
    const update = () => {
      const current = document.getSelection()
      const range = current && !current.isCollapsed && current.rangeCount ? current.getRangeAt(0) : null
      const keys = range && range.intersectsNode(root)
        ? [...root.querySelectorAll<HTMLElement>('[data-chat-row-key]')]
          .filter((row) => range.intersectsNode(row)).map((row) => row.dataset.chatRowKey!)
        : []
      if (last && keys.length === last.length && keys.every((key, i) => key === last?.[i])) return
      last = keys
      setSelection(keys.length ? { layout: layoutKey, keys } : null)
    }
    document.addEventListener('selectionchange', update)
    update()
    return () => document.removeEventListener('selectionchange', update)
  }, [root, layoutKey])
  return selection?.layout === layoutKey ? selection.keys : null
}

export function readingRowKey(item: RenderItem): string {
  if (item.kind === 'message') return item.message.id
  if (item.kind === 'streaming') return item.messageId
  if (item.kind === 'group' || item.kind === 'live-group') return readingGroupRowKey(item.groupId)
  return item.key
}

export function rowRevision(item: RenderItem, messageRevision: (message: ChatMessage) => string): string {
  if (item.kind === 'message') {
    return `${readingRowKey(item)}:${messageRevision(item.message)}`
  }
  if (item.kind === 'group') {
    return `${readingRowKey(item)}:${item.messages.map((message) => [
      message.id,
      message.provider_id ?? message.providerId ?? '',
      message.connection_id ?? message.connectionId ?? '',
      message.model ?? '',
      messageRevision(message),
    ].join(':')).join('|')}`
  }
  return item.key
}

export function measurementKey(item: RenderItem): string {
  return rowRevision(item, chatMessageLayoutRevision)
}

export function streamErrorDegraded(error: string, t: I18n): DegradedAnswer {
  const normalized = error.toLowerCase()
  const kind: DegradedAnswer['kind'] =
    normalized.includes('stream_read_error')
      || normalized.includes('timeout')
      || normalized.includes('timed out')
      || normalized.includes('deadline exceeded')
      || normalized.includes('deadline_exceeded')
      || normalized.includes('连接')
      || normalized.includes('网络')
      || normalized.includes('without terminal')
      || normalized.includes('stream ended')
      ? 'timeout'
      : /\brate[\s_-]*limit(?:ed|ing|s)?(?=[^a-z0-9]|$)|\bquota\b|\b429\b|too many requests|tokens per min|限流|配额/.test(normalized)
        ? 'rate_limited'
        : /context(?:[ _-](?:length|window))?[ _-](?:exceeded|overflow|too long)|maximum context length|exceeds (?:the )?context window|prompt[_ ]too[_ ]long|上下文(?:长度)?(?:超出|超过|过长|超长)/.test(normalized)
          ? 'context_overflow'
          : 'unknown'
  const reason = kind === 'timeout'
    ? t.chatMsgStreamDisconnected
    : t.chatMsgReplyFailed
  return { kind, reason, detail: error, text: reason }
}

export function collectSentModelsByGroup(
  folded: ReturnType<typeof foldMessageGroups>,
): Map<string, GroupModelLabel[]> {
  const map = new Map<string, GroupModelLabel[]>()
  for (const item of folded) {
    if (item.type === 'group') {
      map.set(
        item.groupId,
        item.messages.map((m) => ({
          providerId: m.provider_id ?? m.providerId ?? null,
          connectionId: m.connection_id ?? m.connectionId ?? null,
          model: m.model ?? null,
        })),
      )
    }
  }
  return map
}

export function appendInterruptionItem(list: HistoryRenderItem[], message: ChatMessage): void {
  const outcome = message.stream_outcome ?? message.streamOutcome
  if (outcome === 'cancelled' || outcome === 'interrupted') {
    list.push({ kind: 'interruption', key: `interrupted-${message.id}`, message })
  }
}

export function computeEstimatedWorkDurationMs(
  message: ChatMessage,
  previous: ChatMessage | undefined,
  beforeGap?: ReadonlySet<string> | null,
): number | undefined {
  if (
    message.role === 'assistant'
    && message.run_duration_ms == null
    && (message.run_entry ?? message.runEntry) === 'send'
    && (message.stream_outcome ?? message.streamOutcome) === 'completed'
    && previous?.role === 'user'
    && previous.timestamp > 0
    && !(previous.group_id ?? previous.groupId)
    && !(previous.irc_message ?? previous.ircMessage)
    && (!beforeGap || beforeGap.has(previous.id) === beforeGap.has(message.id))
  ) {
    const elapsed = (message.timestamp - previous.timestamp) * 1000
    if (Number.isFinite(elapsed) && elapsed > 0) return elapsed
  }
  return undefined
}

export type LiveStreamEdges = { messageId: string | null; hasSubagentWork: boolean; injectionIds: string }

let cachedLiveEdgeTools: {
  toolCalls: ConversationStreamSnapshot['toolCalls']
  hasTaskTool: boolean
  injectionIds: string
} | null = null
let cachedLiveEdgeSegments: {
  segments: ConversationStreamSnapshot['segments']
  prefixHasSubagent: boolean
  hasSubagent: boolean
} | null = null

export function selectLiveStreamEdges(snapshot: ConversationStreamSnapshot): LiveStreamEdges {
  let toolFacts = cachedLiveEdgeTools
  if (!toolFacts || toolFacts.toolCalls !== snapshot.toolCalls) {
    const injectionParts: string[] = []
    let hasTaskTool = false
    for (const tool of snapshot.toolCalls) {
      if (!hasTaskTool && isNativeTaskToolCall(tool)) hasTaskTool = true
      const steer = userSteerId(tool)
      if (steer) injectionParts.push(steer)
      const followUp = userFollowUpId(tool)
      if (followUp) injectionParts.push(followUp)
    }
    toolFacts = {
      toolCalls: snapshot.toolCalls,
      hasTaskTool,
      injectionIds: injectionParts.join('\0'),
    }
    cachedLiveEdgeTools = toolFacts
  }

  let hasSegmentSubagent = false
  if (!toolFacts.hasTaskTool) {
    const segs = snapshot.segments
    const prev = cachedLiveEdgeSegments
    if (prev && prev.segments === segs) {
      hasSegmentSubagent = prev.hasSubagent
    } else {
      let prefixMatches = Boolean(prev && segs.length >= 2 && segs.length === prev.segments.length)
      if (prefixMatches && prev) {
        for (let i = 0; i < segs.length - 1; i++) {
          if (segs[i] !== prev.segments[i]) {
            prefixMatches = false
            break
          }
        }
      }
      if (prefixMatches && prev) {
        const prefixHasSubagent = prev.prefixHasSubagent
        hasSegmentSubagent = prefixHasSubagent || isSubagentTimelineSegment(segs[segs.length - 1])
        cachedLiveEdgeSegments = {
          segments: segs,
          prefixHasSubagent,
          hasSubagent: hasSegmentSubagent,
        }
      } else {
        let prefixHasSubagent = false
        for (let i = 0; i < segs.length - 1; i++) {
          if (isSubagentTimelineSegment(segs[i])) {
            prefixHasSubagent = true
            break
          }
        }
        hasSegmentSubagent = prefixHasSubagent || (segs.length > 0 && isSubagentTimelineSegment(segs[segs.length - 1]))
        cachedLiveEdgeSegments = {
          segments: segs,
          prefixHasSubagent,
          hasSubagent: hasSegmentSubagent,
        }
      }
    }
  }

  return {
    messageId: snapshot.messageId ?? null,
    hasSubagentWork: toolFacts.hasTaskTool || hasSegmentSubagent,
    injectionIds: toolFacts.injectionIds,
  }
}

export function sameLiveStreamEdges(a: LiveStreamEdges, b: LiveStreamEdges): boolean {
  return a.messageId === b.messageId && a.hasSubagentWork === b.hasSubagentWork
    && a.injectionIds === b.injectionIds
}
