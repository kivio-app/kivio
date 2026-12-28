import type { ModelProvider } from '../api/tauri'
import { legacyChatConnection } from '../data/modelCatalog'
import type { AdditionalDirectory, Conversation } from './types'

/** 会话对象上 snake / camel 双写字段的读取口径，集中在这里以免页面各处各写一遍 `??`。 */

/** 与宿主的单答路由一致：显式主来源优先，旧版仅允许唯一、同名的回复列补全它。
 * 即使显式来源已失效也返回原 ID，不能把其他 Key 标成已选或显示它的余额。 */
export function conversationConnectionId(
  conversation: Pick<Conversation, 'provider_id' | 'model' | 'connection_id' | 'connectionId' | 'reply_models' | 'replyModels'> | null,
  providers: readonly ModelProvider[],
): string | undefined {
  if (!conversation) return undefined
  const explicit = conversation.connection_id ?? conversation.connectionId
  if (explicit != null) return explicit
  const replies = conversation.reply_models ?? conversation.replyModels
  const single = replies?.length === 1 ? replies[0] : undefined
  if (single && single.provider_id === conversation.provider_id && single.model === conversation.model) {
    const source = single.connection_id ?? single.connectionId
    if (source != null) return source
  }
  const provider = providers.find(p => p.id === conversation.provider_id)
  return provider && legacyChatConnection(provider, conversation.model)?.id
}

export function additionalDirectoriesOf(conversation: Conversation | null | undefined): AdditionalDirectory[] {
  return conversation?.additional_directories ?? conversation?.additionalDirectories ?? []
}

export function conversationBotId(conversation: Partial<Pick<Conversation, 'bot_id' | 'botId'>> | null | undefined): string | null {
  const id = conversation?.bot_id ?? conversation?.botId ?? null
  return id && id.trim() ? id.trim() : null
}

/** 没有消息也没有绑定助手/数字员工的会话：顶栏模型 / 联网 / 多答模型等仍以输入栏草稿为准。 */
export function isPlainBlankConversation(conversation: Conversation | null): boolean {
  return Boolean(
    conversation
    && !hasEstablishedRuntime(conversation)
    && !(conversation.assistant_id ?? conversation.assistantId),
  )
}

/** An established conversation keeps its saved selection when an unrelated composer draft is sent. */
export function hasEstablishedRuntime(conversation: Conversation | null): boolean {
  if (!conversation) return false
  return Boolean(
    conversation.runtime_locked
    || conversationBotId(conversation)
    || conversation.forked_from
    || conversation.forkedFrom
    || (conversation.history_total ?? 0) > 0
    || conversation.messages.length > 0,
  )
}
