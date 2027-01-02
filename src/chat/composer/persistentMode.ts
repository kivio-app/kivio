import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from 'react'
import { draftKey, getComposerDraft, subscribeComposerDraft, updateComposerDraft, type DraftTarget } from '../composerDraft'
import type { ChatMessage } from '../types'

// Only a leading, complete command opts a turn in. Quoted examples, paths and
// mentions in a normal conversation must not change how the agent runs.
export const persistentPrefix = /^\s*\/(?:persistent|goal)(?:\s+|$)/i

export function isPersistentDraft(text: string): boolean {
  return persistentPrefix.test(text)
}

export function hasPersistentRequest(messages: readonly ChatMessage[]): boolean {
  for (let i = messages.length - 1; i >= 0; i--) {
    const item = messages[i]
    if (item.role === 'user') return isPersistentDraft(item.content)
  }
  return false
}

/** Only unsupported runtimes omit the picker. Explain temporary restrictions in place. */
export function persistentRestriction(plan: boolean, modelCount: number) {
  if (plan) return 'chatPersistentPlan' as const
  if (modelCount > 1) return 'chatPersistentMultiple' as const
}

export type PersistentPicker = {
  active: boolean
  running: boolean
  startedAt?: number | null
  selected: boolean
  restriction?: ReturnType<typeof persistentRestriction>
  toggle: () => void
  onSent: () => void
}

/** Only the next send is armed. The provider's thinking level stays untouched. */
export function useComposerMode(
  conversationId: string | null | undefined,
  target: DraftTarget | undefined,
  available: boolean,
  running: boolean,
  restriction?: ReturnType<typeof persistentRestriction>,
  startedAt?: number | null,
) {
  const key = draftKey(conversationId, undefined, target)
  const snapshot = useCallback(() => isPersistentDraft(getComposerDraft(key)?.input ?? ''), [key])
  const command = useSyncExternalStore(subscribeComposerDraft, snapshot)
  const [armed, arm] = useState<string | null>(null)
  const selected = available && !restriction && !command && !running && armed === key
  useEffect(() => {
    if (!selected) arm(null)
  }, [selected, key])
  const persistent = useMemo<PersistentPicker | undefined>(() => {
    if (!available) return undefined
    return {
      active: running || selected || (!restriction && command),
      running,
      startedAt: running ? startedAt : undefined,
      selected,
      restriction: running ? undefined : restriction,
      onSent: () => arm(current => current === key ? null : current),
      toggle: () => {
        if (running || restriction) return
        if (!command) {
          arm(selected ? null : key)
          return
        }
        // A manually typed command and the picker share the same off switch.
        updateComposerDraft(key, draft => {
          const prefix = draft.input.match(persistentPrefix)?.[0]
          if (!prefix) return draft
          return {
            ...draft,
            input: draft.input.slice(prefix.length),
            attachments: draft.attachments.map(item => item.offset == null
              ? item : { ...item, offset: Math.max(0, item.offset - prefix.length) }),
          }
        })
      },
    }
  }, [key, available, restriction, command, running, selected, startedAt])
  return { persistent }
}
