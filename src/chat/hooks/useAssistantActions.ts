import { environmentView } from '../../api/environmentView'
import { api } from '../../api/tauri'
import { useCallback, useEffect, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react'
import { notifyError } from '../../components/appNoticeStore'
import { chatApi } from '../api'
import type { createChatNavigationController } from '../chatNavigationController'
import type { AssistantStreamStats } from '../MessageList'
import { setCoarse as setStreamCoarse } from '../streamingStore'
import type { ChatAssistant, ChatAssistantSnapshot, ChatSet, Conversation } from '../types'

type ChatNavigationController = ReturnType<typeof createChatNavigationController>

export interface AssistantActionIdentity {
  activeProviderId: string
  activeModel: string
  projectId: string | null | undefined
  projectName: string | undefined
  setId: string | null | undefined
  setDefaultAssistantId?: string | null
}

export interface UseAssistantActionsOptions {
  currentConversationRef: MutableRefObject<Conversation | null>
  navigation: Pick<
    ChatNavigationController,
    'beginConversationCreation' | 'isConversationCreationCurrent' | 'commitCreatedConversation'
  >
  welcomeKnowledgeBaseIds?: string[]
  identity: AssistantActionIdentity
  refreshSidebar: () => void
  refreshContextStats: (conversationId: string) => Promise<void>
  applyConversationIfCurrent: (expectedId: string, conversation: Conversation) => boolean
  setStreamErrorForConversation?: (conversationId: string, message: string) => void
  setAssistantStreamStatsByMessageId: Dispatch<SetStateAction<Record<string, AssistantStreamStats>>>
}

function errorMessage(err: unknown, fallback: string): string {
  return typeof err === 'string' ? err : (err as Error).message || fallback
}

function setStreamError(error: string): void {
  setStreamCoarse({ streamError: error })
}

/** 首次发送前预览集默认助手。已有对话以自己的快照为准，包括明确不使用助手。 */
export function useCurrentAssistant(
  conversation: Conversation | null,
  set: ChatSet | null,
  loadAssistants: () => Promise<ChatAssistant[]>,
): ChatAssistantSnapshot | null {
  const defaultId = conversation ? null : set?.default_assistant_id ?? set?.defaultAssistantId
  const [preview, setPreview] = useState<ChatAssistant | null>(null)
  useEffect(() => {
    if (!defaultId) {
      setPreview(null)
      return
    }
    let cancelled = false
    let seq = 0
    const refresh = () => {
      const ticket = ++seq
      void loadAssistants().then(
        list => {
          if (!cancelled && ticket === seq) {
            setPreview(list.find(a => a.id === defaultId && !a.archived) ?? null)
          }
        },
        () => {
          if (!cancelled && ticket === seq) setPreview(null)
        },
      )
    }
    refresh()
    let unlisten: (() => void) | undefined
    if (typeof api.onChatAssistantsChanged === 'function') {
      void api.onChatAssistantsChanged(() => refresh()).then((fn) => {
        if (cancelled) fn()
        else unlisten = fn
      })
    }
    return () => {
      cancelled = true
      unlisten?.()
    }
  }, [defaultId, loadAssistants])

  if (conversation) return conversation.assistant_snapshot ?? conversation.assistantSnapshot ?? null
  return preview?.id === defaultId ? preview : null
}

/** 助手 / 搭建对话的创建与会话级助手切换。 */
export function useAssistantActions({
  currentConversationRef,
  navigation,
  identity,
  welcomeKnowledgeBaseIds,
  refreshSidebar,
  refreshContextStats,
  applyConversationIfCurrent,
  setAssistantStreamStatsByMessageId,
}: UseAssistantActionsOptions) {
  const startAssistantChat = useCallback(async (assistant: ChatAssistant | null) => {
    const target = environmentView()
    const creation = navigation.beginConversationCreation()
    setAssistantStreamStatsByMessageId({})
    try {
      const assistantProviderId = assistant?.provider_id ?? assistant?.providerId ?? ''
      const assistantModel = assistant?.model ?? ''
      const draftIds = currentConversationRef.current ? [] : welcomeKnowledgeBaseIds ?? []
      let conv = await chatApi.createConversation(
        assistantProviderId || identity.activeProviderId || undefined,
        assistantModel || identity.activeModel || undefined,
        identity.projectName,
        identity.projectId ?? null,
        assistant?.id ?? '',
        identity.setId ?? null,
      )
      if (target !== environmentView()) return
      if (draftIds.length) {
        conv = await chatApi.updateConversation(conv.id, { attachKnowledgeBaseIds: draftIds })
      }
      if (target !== environmentView()) return
      refreshSidebar()
      if (navigation.commitCreatedConversation(creation, conv)) {
        setStreamError('')
      }
    } catch (err) {
      console.error('Failed to start assistant conversation:', err)
      if (navigation.isConversationCreationCurrent(creation)) {
        setStreamError(errorMessage(err, '创建助手对话失败'))
      }
    }
  }, [currentConversationRef, identity, navigation, refreshSidebar, setAssistantStreamStatsByMessageId, welcomeKnowledgeBaseIds])

  const startBuilderChat = useCallback(async () => {
    const creation = navigation.beginConversationCreation()
    setAssistantStreamStatsByMessageId({})
    try {
      const conv = await chatApi.createBuilderConversation(
        identity.activeProviderId || undefined,
        identity.activeModel || undefined,
        identity.projectId ?? null,
      )
      refreshSidebar()
      if (navigation.commitCreatedConversation(creation, conv)) {
        setStreamError('')
      }
    } catch (err) {
      console.error('Failed to start builder conversation:', err)
      if (navigation.isConversationCreationCurrent(creation)) {
        setStreamError(errorMessage(err, '创建搭建对话失败'))
      }
    }
  }, [identity, navigation, refreshSidebar, setAssistantStreamStatsByMessageId])

  const applyAssistant = useCallback(async (assistantId: string | null) => {
    const conversation = currentConversationRef.current
    if (!conversation) return
    const conversationId = conversation.id
    try {
      const updated = await chatApi.updateConversation(conversationId, {
        assistantId: assistantId ?? '',
      })
      applyConversationIfCurrent(conversationId, updated)
      refreshSidebar()
      if (assistantId) void refreshContextStats(updated.id)
    } catch (err) {
      console.error('Failed to update conversation assistant:', err)
      notifyError(errorMessage(err, '助手切换失败'))
    }
  }, [
    applyConversationIfCurrent, currentConversationRef, refreshContextStats,
    refreshSidebar,
  ])

  // 底栏弹层选择专家：有会话则切换该会话专家，无会话则以该专家开新对话；null=清除。
  const selectAssistant = useCallback(async (assistant: ChatAssistant | null) => {
    if (currentConversationRef.current) await applyAssistant(assistant?.id ?? null)
    else if (assistant || (identity.setId && identity.setDefaultAssistantId)) {
      await startAssistantChat(assistant)
    }
  }, [applyAssistant, currentConversationRef, identity.setDefaultAssistantId, identity.setId, startAssistantChat])

  return { startAssistantChat, startBuilderChat, applyAssistant, selectAssistant }
}
