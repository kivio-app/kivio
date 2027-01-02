import type { ChatSyncCheckpoint } from '../api/chatProtocol'
import type { ChatHistoryCursor, ChatHistoryReplay } from '../generated/chatProtocol'
import type { Conversation, ConversationContextState } from './types'

function applyReplay(window: Conversation, replay: ChatHistoryReplay): Conversation | null {
  if (replay.after.revision !== window.revision || replay.after.source !== window.history_source) return null
  if (!replay.patches.length && replay.through.source !== replay.after.source) return null
  let current = window
  for (const patch of replay.patches) {
    if (patch.revision !== current.revision + 1) return null
    current = { ...current, revision: patch.revision, updated_at: patch.updatedAt }
    for (const event of patch.events) {
      switch (event.type) {
        case 'title_updated':
          current.title = event.title
          break
        case 'todo_updated':
          current.agent_todo_state = current.agentTodoState = {
            ...event.todoState, items: event.todoState.items.map(item => ({ ...item, blocked_by: item.blockedBy })),
          }
          break
        case 'plan_updated':
          current.agent_plan_state = current.agentPlanState = event.planState
          break
        case 'context_updated':
          current.context_state = current.contextState = event.contextState as ConversationContextState
          break
        case 'goal_updated':
          current.goal_state = current.goalState = event.goalState
          break
        case 'turn_model_updated':
        case 'subagent_activity_added':
        case 'conversation_updated':
          return null
      }
    }
  }
  if (current.revision !== replay.through.revision) return null
  return current.history_source === replay.through.source ? current : { ...current, history_source: replay.through.source }
}

export const WARM_CACHE_IDLE_TTL_MS = 15 * 60_000

export const WARM_CACHE_MAX_ENTRIES = 16
const MAX_BYTES = 24 * 1024 * 1024

const retainedBytesCache = new WeakMap<object, number>()

// Charge strings at UTF-16 width and account for collection slots and field names.
// Walk the already-loaded JSON values without building a serialized copy of tool results.
function retainedBytes(value: unknown, budget: number, depth = 0): number {
  if (typeof value === 'string') return 16 + value.length * 2
  if (value == null || typeof value !== 'object') return 8
  if (depth > 128) return MAX_BYTES + 1
  if (depth >= 1) {
    const cached = retainedBytesCache.get(value)
    if (cached !== undefined) return cached
  }
  let bytes = 32
  let truncated = false
  if (Array.isArray(value)) {
    for (const item of value) {
      bytes += 8 + retainedBytes(item, budget - bytes, depth + 1)
      if (bytes > budget) {
        truncated = true
        break
      }
    }
  } else {
    const record = value as Record<string, unknown>
    for (const key in record) {
      if (!Object.hasOwn(record, key)) continue
      bytes += 16 + 2 * key.length + retainedBytes(record[key], budget - bytes, depth + 1)
      if (bytes > budget) {
        truncated = true
        break
      }
    }
  }
  if (!truncated && depth >= 1) {
    retainedBytesCache.set(value, bytes)
  }
  return bytes
}

type RetainedWindow = {
  scope: number
  conversation: Conversation | null
  bounding?: Promise<void>
  bytes: number
  timer: ReturnType<typeof setTimeout>
  stillCurrent?: () => boolean
  stale?: boolean
}

type ReadWindow = (id: string, anchor?: string) => Promise<Conversation>

export function createConversationWarmCache(readWindow: ReadWindow) {
  return createConversationWindowStore().forEditor(0, readWindow)
}

// One budget for the whole chat window. Never keep a retired editor's read
// function, pending projection or running-turn closure across a device switch.
export function createConversationWindowStore() {
  const entries = new Map<string, RetainedWindow>()
  let restoring: { entry: RetainedWindow } | undefined
  let usedBytes = 0

  const budgetFor = (key: string) => {
    const selected = restoring?.entry
    return selected?.conversation && entries.get(key) !== selected ? MAX_BYTES - selected.bytes : MAX_BYTES
  }

  const forget = (id: string) => {
    const entry = entries.get(id)
    if (!entry) return
    clearTimeout(entry.timer)
    usedBytes -= entry.bytes
    entries.delete(id)
    // Pending reads may still hold this entry until their promise settles.
    entry.conversation = null
  }

  const touch = (id: string, entry: RetainedWindow) => {
    clearTimeout(entry.timer)
    entry.timer = setTimeout(() => forget(id), WARM_CACHE_IDLE_TTL_MS)
    entries.delete(id)
    entries.set(id, entry)
  }

  const trim = () => {
    for (const [id, entry] of entries) {
      if (usedBytes <= MAX_BYTES && entries.size <= WARM_CACHE_MAX_ENTRIES) break
      if (entry !== restoring?.entry) forget(id)
    }
  }

  function forEditor(scope: number, readWindow: ReadWindow) {
    const key = (id: string) => scope + ':' + id
    return {
      has(id: string) { return entries.has(key(id)) },
      needsRefresh(id: string) {
        const entry = entries.get(key(id))
        if (!entry || !entry.conversation) return false
        return Boolean(entry.stale || (!entry.bounding && !entry.conversation.history_source))
      },
      preview(conversationId: string, display: (conversation: Conversation) => void): boolean {
        const id = key(conversationId)
        const entry = entries.get(id)
        if (!entry?.conversation) return false
        const selection = { entry }
        restoring = selection
        try {
          touch(id, entry)
          display(entry.conversation)
          return true
        } finally {
          if (restoring === selection) restoring = undefined
        }
      },
      markStale(conversationId: string) {
        const entry = entries.get(key(conversationId))
        if (entry) entry.stale = true
      },
      remember(conversation: Conversation, anchor?: string, stillCurrent?: () => boolean) {
        const id = key(conversation.id)
        forget(id)
        const budget = budgetFor(id)
        const bytes = retainedBytes(conversation, budget)
        const fits = bytes <= budget
        const bounded = conversation.history_start != null && Boolean(conversation.history_source)
        if (bounded && !fits) return
        const entry: RetainedWindow = {
          scope,
          conversation: fits ? conversation : null,
          bytes: fits ? bytes : 0,
          stillCurrent,
          timer: setTimeout(() => forget(id), WARM_CACHE_IDLE_TTL_MS),
        }
        entries.set(id, entry)
        usedBytes += entry.bytes
        trim()
        if (bounded) return
        const bounding = readWindow(conversation.id, anchor).then(window => {
          if (entries.get(id) !== entry || entry.bounding !== bounding) return
          const budget = budgetFor(id)
          const bytes = retainedBytes(window, budget)
          if (bytes > budget) {
            forget(id)
            return
          }
          usedBytes += bytes - entry.bytes
          entry.bytes = bytes
          entry.conversation = window
          entry.bounding = undefined
          trim()
        }, () => {
          if (entries.get(id) === entry && entry.bounding === bounding) {
            entry.bounding = undefined
            if (entry.conversation) entry.stale = true
            else forget(id)
          }
        })
        entry.bounding = bounding
      },
      async get(
        conversationId: string,
        resume: (id: string, after?: ChatHistoryCursor) => Promise<ChatSyncCheckpoint | undefined>,
        display: (conversation: Conversation) => void,
      ): Promise<Conversation | null> {
        const id = key(conversationId)
        const entry = entries.get(id)
        if (!entry) return null
        // Displaying the selected conversation parks the outgoing one synchronously.
        const selection = { entry }
        restoring = selection
        try {
          touch(id, entry)
          const previewAfterProjection = !entry.conversation
          if (entry.conversation) display(entry.conversation)
          if (entry.bounding) await entry.bounding
          if (previewAfterProjection && entry.conversation) display(entry.conversation)
          if (entries.get(id) !== entry || !entry.conversation) return null
          if (entry.stale || !entry.conversation.history_source) return null
          const after = { revision: entry.conversation.revision, source: entry.conversation.history_source }
          const checkpoint = await resume(conversationId, after)
          if (entries.get(id) !== entry || !entry.conversation) return null
          const base = entry.conversation
          if (checkpoint?.conversationRevision === null) {
            forget(id)
            throw new Error('Conversation no longer exists')
          }
          const replay = checkpoint?.historyReplay
          const current = replay && replay.through.revision === checkpoint.conversationRevision ? applyReplay(base, replay) : null
          if (!current || entry.stale || (entry.stillCurrent && !entry.stillCurrent())) {
            entry.stale = true
            return null
          }
          return current
        } finally {
          if (restoring === selection) restoring = undefined
        }
      },
      forget(id: string) { forget(key(id)) },
      retire(last: Conversation | null, options?: { stale?: boolean }) {
        for (const [id, entry] of entries) {
          if (entry.scope !== scope) continue
          if (scope <= 0) {
            forget(id)
            continue
          }
          if (entry.bounding || entry.stillCurrent) {
            // Strip retired editor closures/promises, keeping the cached snapshot
            // as an immediate stale preview for the next return to this host.
            entry.bounding = undefined
            entry.stillCurrent = undefined
            if (entry.conversation) entry.stale = true
            else forget(id)
          }
        }
        if (scope > 0 && last) {
          const bounded = last.history_start != null && Boolean(last.history_source)
          const stale = Boolean(options?.stale || !bounded)
          const id = key(last.id)
          forget(id)
          const budget = budgetFor(id)
          const bytes = retainedBytes(last, budget)
          if (bytes > budget) return
          const entry: RetainedWindow = {
            scope,
            conversation: last,
            bytes,
            stale,
            timer: setTimeout(() => forget(id), WARM_CACHE_IDLE_TTL_MS),
          }
          entries.set(id, entry)
          usedBytes += bytes
          trim()
        }
      },
      clear() {
        for (const [id, entry] of entries) if (entry.scope === scope) forget(id)
      },
    }
  }
  return { forEditor, clear() { for (const id of entries.keys()) forget(id) } }
}
