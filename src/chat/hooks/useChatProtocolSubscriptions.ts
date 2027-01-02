import { useCallback, type Dispatch, type MutableRefObject, type SetStateAction } from 'react'
import { environmentView, type EnvironmentView } from '../../api/environmentView'
import { api, type ChatHookPayload } from '../../api/tauri'
import { publishNotice } from '../../components/appNoticeStore'
import type { Lang } from '../../components/i18n'
import type { chatApi as standaloneApi } from '../api'
import type { createChatExecutionOwner } from '../chatExecutionOwner'
import type { createChatPopoutOwnershipOwner } from '../chatPopoutOwnershipOwner'
import type { createChatStreamLifecycleOwner, StreamLifecycleResult } from '../chatStreamLifecycleOwner'
import {
  captureConversationNavigation,
  isCurrentConversationNavigation,
} from '../conversationTransitionStore'
import { patchConversationTitle } from '../conversationTitle'
import type { createConversationWindowStore } from '../conversationWarmCache'
import { requestDockMarkdownPreview } from '../dock/dockPreview'
import { patchOptimisticConversationTitle } from '../optimisticSidebar'
import type { createRunInteractionInbox } from '../runInteractionInbox'
import {
  findSubagentToolIndex,
  isStreamTerminal,
  mergeSubagentProgress,
  messageToolCalls,
} from '../streamApply'
import type { createStreamPreviewOwner } from '../streamPreviewOwner'
import { isPlanApproval } from '../toolApproval'
import type { AgentPlanState, AgentTodoState, Conversation, ConversationListItem, GoalState } from '../types'
import type { useMessageQueue } from './useMessageQueue'
import { useTauriEvent } from './useTauriEvent'

export interface UseChatProtocolSubscriptionsOptions {
  view: EnvironmentView
  chatApi: typeof standaloneApi
  uiLangRef: MutableRefObject<Lang>
  currentConversationIdRef: MutableRefObject<string | null>
  currentConversationRef: MutableRefObject<Conversation | null>
  resumingIdRef: MutableRefObject<string | null>
  executionOwner: ReturnType<typeof createChatExecutionOwner>
  popoutOwner: ReturnType<typeof createChatPopoutOwnershipOwner>
  streamLifecycleOwner: ReturnType<typeof createChatStreamLifecycleOwner>
  previewOwner: ReturnType<typeof createStreamPreviewOwner>
  interactionInbox: ReturnType<typeof createRunInteractionInbox>
  warmConversationCache: ReturnType<ReturnType<typeof createConversationWindowStore>['forEditor']>
  queueCommands: ReturnType<typeof useMessageQueue>['commands']
  onOpenChatSettings: () => void
  setProtocolVersionMismatch: Dispatch<SetStateAction<boolean>>
  markConversationCompacting: (conversationId: string, compacting: boolean) => void
  settleStreamingPreview: (conversationId: string) => void
  syncGeneratingConversationIds: () => void
  reloadConversation: (id: string, options?: { force?: boolean }) => Promise<void>
  refreshSidebar: () => void
  finishExternalStreamingRun: (ready: Extract<StreamLifecycleResult, { kind: 'ready' }>) => void
  patchAgentTodoState: (nextState: AgentTodoState, revision?: number) => void
  patchAgentPlanState: (nextState: AgentPlanState) => void
  patchGoalState: (nextState: GoalState | null) => void
  setCurrentConversation: Dispatch<SetStateAction<Conversation | null>>
  setOptimisticSidebarConversations: Dispatch<SetStateAction<ConversationListItem[]>>
  readDisplayWindow: (id: string) => Promise<Conversation>
  applyConversationIfCurrent: (expectedId: string, conversation: Conversation) => void
  setHookWarning: Dispatch<SetStateAction<ChatHookPayload | null>>
}

/**
 * 统一托管聊天主编辑器的后端协议流、子代理事件、运行交互（工具审批 / 会话授权 / 面板追问）
 * 与跨设备连接通知订阅，将 ~280 行事件桥接生命周期从 `Chat.tsx` 视图组合层剥离。
 */
export function useChatProtocolSubscriptions({
  view,
  chatApi,
  uiLangRef,
  currentConversationIdRef,
  currentConversationRef,
  resumingIdRef,
  executionOwner,
  popoutOwner,
  streamLifecycleOwner,
  previewOwner,
  interactionInbox,
  warmConversationCache,
  queueCommands,
  onOpenChatSettings,
  setProtocolVersionMismatch,
  markConversationCompacting,
  settleStreamingPreview,
  syncGeneratingConversationIds,
  reloadConversation,
  refreshSidebar,
  finishExternalStreamingRun,
  patchAgentTodoState,
  patchAgentPlanState,
  patchGoalState,
  setCurrentConversation,
  setOptimisticSidebarConversations,
  readDisplayWindow,
  applyConversationIfCurrent,
  setHookWarning,
}: UseChatProtocolSubscriptionsOptions) {
  useTauriEvent(api.onPeerReview, (kind) => {
    const zh = uiLangRef.current === 'zh'
    publishNotice({
      id: 'peer-review',
      tone: 'info',
      message: kind === 'link'
        ? (zh ? '有设备连接请求待处理' : 'A device connection needs your approval')
        : (zh ? '有跨设备任务待审阅' : 'A task from a linked device needs your review'),
      actionLabel: zh ? '连接设置' : 'Connection settings',
      onAction: onOpenChatSettings,
    })
  }, [onOpenChatSettings, uiLangRef])

  useTauriEvent(api.onChatProtocolIssue, ({ issue, conversationId, missingRunIds }) => {
    if (issue === 'version_mismatch') {
      setProtocolVersionMismatch(true)
      return
    }
    if (issue !== 'resync_required' || !conversationId) return
    if (missingRunIds?.length) {
      for (const runId of missingRunIds) {
        interactionInbox.observe({ kind: 'runTerminal', conversationId, runId })
      }
      const nowIdle = executionOwner.retireMissingRuns(conversationId, missingRunIds)
      if (nowIdle) {
        markConversationCompacting(conversationId, false)
        settleStreamingPreview(conversationId)
      }
      syncGeneratingConversationIds()
    }
    if (
      conversationId === currentConversationIdRef.current
      && resumingIdRef.current !== conversationId
      && !popoutOwner.owns(conversationId)
    ) {
      void reloadConversation(conversationId, { force: true })
    }
  }, [
    currentConversationIdRef,
    executionOwner,
    interactionInbox,
    markConversationCompacting,
    popoutOwner,
    reloadConversation,
    resumingIdRef,
    setProtocolVersionMismatch,
    settleStreamingPreview,
    syncGeneratingConversationIds,
  ])

  useTauriEvent(api.onChatProtocolReset, () => {
    if (view !== environmentView()) return
    refreshSidebar()
    const activeId = currentConversationIdRef.current
    if (activeId && !popoutOwner.owns(activeId)) {
      void chatApi.syncConversation(activeId).catch(() => {})
    }
  }, [chatApi, currentConversationIdRef, popoutOwner, refreshSidebar, view])

  useTauriEvent(api.onScheduledTasksChanged, ({ run }) => {
    refreshSidebar()
    if (!run) return
    const conversationId = run.conversationId
    if (
      run.status === 'running'
      && conversationId
      && conversationId === currentConversationIdRef.current
      && resumingIdRef.current !== conversationId
      && !popoutOwner.owns(conversationId)
    ) {
      void reloadConversation(conversationId, { force: true })
    }
  }, [currentConversationIdRef, popoutOwner, refreshSidebar, reloadConversation, resumingIdRef])

  useTauriEvent(api.onChatStream, (payload) => {
    const poppedOut = popoutOwner.owns(payload.conversationId)
    const result = streamLifecycleOwner.receive(payload, { project: !poppedOut })
    const terminal = isStreamTerminal(payload)
    if (terminal) {
      interactionInbox.observe({
        kind: 'runTerminal', conversationId: payload.conversationId, runId: payload.runId,
      })
    } else if (payload.type === 'stream_attempt_discarded' && payload.toolIds.length > 0 && result.kind !== 'ignored') {
      interactionInbox.observe({
        kind: 'attemptDiscarded',
        conversationId: payload.conversationId,
        runId: payload.runId,
        toolIds: payload.toolIds,
      })
    }
    if (result.kind === 'ignored') return
    if (!poppedOut && result.kind === 'started') {
      interactionInbox.observe({
        kind: 'runStarted', conversationId: payload.conversationId, runId: payload.runId,
      })
      if (payload.snapshotPendingInteractions) {
        interactionInbox.reconcileRun(payload.conversationId, payload.runId, payload.snapshotPendingInteractions)
      }
      if (
        result.external
        && payload.conversationId === currentConversationIdRef.current
        && resumingIdRef.current !== payload.conversationId
      ) {
        void reloadConversation(payload.conversationId, { force: true })
      }
    }
    if (terminal || result.kind === 'started') syncGeneratingConversationIds()
    if (result.kind === 'ready') finishExternalStreamingRun(result)
  }, [
    currentConversationIdRef,
    finishExternalStreamingRun,
    interactionInbox,
    popoutOwner,
    reloadConversation,
    resumingIdRef,
    streamLifecycleOwner,
    syncGeneratingConversationIds,
  ])

  useTauriEvent(api.onChatTodo, (payload) => {
    const currentConversationId = currentConversationIdRef.current
    if (!currentConversationId || payload.conversationId !== currentConversationId) return
    patchAgentTodoState(payload.todoState, payload.revision)
  }, [currentConversationIdRef, patchAgentTodoState])

  useTauriEvent(api.onChatPlan, (payload) => {
    const currentConversationId = currentConversationIdRef.current
    if (!currentConversationId || payload.conversationId !== currentConversationId) return
    patchAgentPlanState(payload.planState)
  }, [currentConversationIdRef, patchAgentPlanState])

  useTauriEvent(api.onChatGoal, (payload) => {
    const currentConversationId = currentConversationIdRef.current
    if (!currentConversationId || payload.conversationId !== currentConversationId) return
    patchGoalState(payload.goalState)
  }, [currentConversationIdRef, patchGoalState])

  useTauriEvent(api.onChatTitle, ({ conversationId, revision, title }) => {
    if (currentConversationIdRef.current === conversationId && resumingIdRef.current !== conversationId) {
      setCurrentConversation((previous) => (
        previous && previous.id === conversationId
          ? patchConversationTitle(previous, title, revision)
          : previous
      ))
    }
    setOptimisticSidebarConversations((items) =>
      patchOptimisticConversationTitle(items, conversationId, title))
    refreshSidebar()
  }, [currentConversationIdRef, refreshSidebar, resumingIdRef, setCurrentConversation, setOptimisticSidebarConversations])

  const refreshAgentMessages = useCallback((id: string) => {
    if (id !== currentConversationIdRef.current || popoutOwner.owns(id)) return
    const lease = captureConversationNavigation()
    void readDisplayWindow(id).then((updated) => {
      if (isCurrentConversationNavigation(lease) && !popoutOwner.owns(id)) {
        applyConversationIfCurrent(id, updated)
      }
    }).catch((error) => console.error('Failed to refresh agent messages:', error))
  }, [applyConversationIfCurrent, currentConversationIdRef, popoutOwner, readDisplayWindow])

  useTauriEvent(api.onChatSubagentIrc, (message) => {
    if (!message.observation) refreshAgentMessages(message.conversationId)
  }, [refreshAgentMessages])

  useTauriEvent(api.onChatSubagentActivity, refreshAgentMessages, [refreshAgentMessages])

  useTauriEvent(
    api.onChatConversationUpdated ?? (() => Promise.resolve(() => {})),
    ({ conversationId, revision }) => {
      warmConversationCache.markStale(conversationId)
      if (
        conversationId !== currentConversationIdRef.current
        || popoutOwner.owns(conversationId)
        || resumingIdRef.current === conversationId
        || executionOwner.snapshot(conversationId).inFlight
      ) {
        return
      }
      if ((currentConversationRef.current?.revision ?? 0) < revision) {
        refreshAgentMessages(conversationId)
      }
    },
    [currentConversationIdRef, currentConversationRef, executionOwner, popoutOwner, refreshAgentMessages, resumingIdRef, warmConversationCache],
  )

  useTauriEvent(api.onChatHook, (payload) => {
    const currentConversationId = currentConversationIdRef.current
    if (!currentConversationId || payload.conversationId !== currentConversationId) return
    setHookWarning(payload)
  }, [currentConversationIdRef, setHookWarning])

  useTauriEvent(api.onChatTool, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    if (!executionOwner.allowsStreamPayload(payload)) return
    if (!executionOwner.snapshot(payload.conversationId).inFlight) return
    if (!executionOwner.observe({ kind: 'runEvent', conversationId: payload.conversationId, runId: payload.runId })) return
    const result = previewOwner.projectDisplay({ kind: 'tool', payload })
    if (!result.accepted) return
    if (result.confirmedQueueMessageId) {
      queueCommands.confirm(payload.conversationId, result.confirmedQueueMessageId)
    }
  }, [executionOwner, popoutOwner, previewOwner, queueCommands])

  useTauriEvent(api.onChatQueuedTextsRestored, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    queueCommands.restoreClearedQueue(payload.conversationId, payload.texts)
  }, [popoutOwner, queueCommands])

  useTauriEvent(api.onChatStatusNote, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    if (!executionOwner.snapshot(payload.conversationId).inFlight) return
    if (!executionOwner.allowsStreamPayload(payload)) return
    if (!executionOwner.observe({ kind: 'runEvent', conversationId: payload.conversationId, runId: payload.runId })) return
    previewOwner.projectDisplay({ kind: 'status', payload })
  }, [executionOwner, popoutOwner, previewOwner])

  useTauriEvent(api.onChatSubagent, (payload) => {
    const inFlight = executionOwner.snapshot(payload.parentConversationId).inFlight
    const matchesPreview = inFlight && previewOwner.matchesSubagent(payload)
    if (
      inFlight
      && matchesPreview
      && executionOwner.allowsStreamPayload({ conversationId: payload.parentConversationId, runId: payload.parentRunId })
      && executionOwner.observe({ kind: 'runEvent', conversationId: payload.parentConversationId, runId: payload.parentRunId })
      && previewOwner.projectDisplay({ kind: 'subagent', payload }).accepted
    ) {
      return
    }
    if (currentConversationIdRef.current !== payload.parentConversationId) return
    setCurrentConversation((prev) => {
      if (!prev || prev.id !== payload.parentConversationId) return prev
      let changed = false
      const messages = prev.messages.map((message) => {
        const tools = messageToolCalls(message)
        const index = payload.parentToolCallId && payload.externalSessionId === undefined
          ? tools.findIndex((item) => item.id === payload.parentToolCallId)
          : inFlight ? -1 : findSubagentToolIndex(tools, payload)
        if (index < 0) return message
        changed = true
        const nextTools = tools.map((item, i) => (
          i === index ? mergeSubagentProgress(item, payload) : item
        ))
        return { ...message, toolCalls: nextTools, tool_calls: nextTools }
      })
      return changed ? { ...prev, messages } : prev
    })
  }, [currentConversationIdRef, executionOwner, previewOwner, setCurrentConversation])

  useTauriEvent(api.onChatUserPrompt, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    if (!executionOwner.snapshot(payload.conversationId).inFlight) return
    if (!executionOwner.observe({ kind: 'runEvent', conversationId: payload.conversationId, runId: payload.runId })) return
    if (executionOwner.allowsStreamPayload(payload)) previewOwner.projectDisplay({ kind: 'userPrompt', payload })
    interactionInbox.observe({ kind: 'userPromptRequested', payload })
  }, [executionOwner, interactionInbox, popoutOwner, previewOwner])

  useTauriEvent(api.onChatUserPromptResolved, (payload) => {
    interactionInbox.observe({ kind: 'userAnswered', ...payload })
  }, [interactionInbox])

  useTauriEvent(api.onChatToolConfirm, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    if (!executionOwner.snapshot(payload.conversationId).inFlight) return
    if (!executionOwner.observe({ kind: 'runEvent', conversationId: payload.conversationId, runId: payload.runId })) return
    const queued = interactionInbox.observe({ kind: 'toolRequested', payload })
    if (queued && currentConversationIdRef.current === payload.conversationId) {
      if (isPlanApproval(payload) && payload.argumentsPreview?.trim()) {
        requestDockMarkdownPreview({ title: '计划', text: payload.argumentsPreview })
      }
    }
  }, [currentConversationIdRef, executionOwner, interactionInbox, popoutOwner])

  useTauriEvent(api.onChatToolConfirmWithdraw, (payload) => {
    interactionInbox.observe({ kind: 'toolWithdrawn', ...payload })
  }, [interactionInbox])

  useTauriEvent(api.onChatSessionConsent, (payload) => {
    if (popoutOwner.owns(payload.conversationId)) return
    if (!executionOwner.snapshot(payload.conversationId).inFlight) return
    if (!executionOwner.observe({ kind: 'runEvent', conversationId: payload.conversationId, runId: payload.runId })) return
    interactionInbox.observe({ kind: 'consentRequested', payload })
  }, [executionOwner, interactionInbox, popoutOwner])

  useTauriEvent(api.onChatSessionConsentResolved, (payload) => {
    interactionInbox.observe({ kind: 'consentResolved', ...payload })
  }, [interactionInbox])
}
