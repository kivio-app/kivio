import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { useState } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import * as settingsCache from '../../api/settingsCache'
import * as desktop from '../../api/tauri'
import { api, type ChatContextPayload } from '../../api/tauri'
import { chatApi, normalizeAgentRuntime } from '../api'
import type { Conversation } from '../types'
import { usePopoutComposer } from './usePopoutComposer'

afterEach(() => vi.restoreAllMocks())

it.each([
  { earlySeq: 7, earlyTokens: 92000, expectedPercent: '8' },
  { earlySeq: 9, earlyTokens: 6000, expectedPercent: '6' },
])('opens the popout with the newest CLI measurement when sequence $earlySeq arrives before load', async ({
  earlySeq, earlyTokens, expectedPercent,
}) => {
  const stats = vi.spyOn(chatApi, 'getContextStats').mockImplementation(() => new Promise(() => {}))
  let publish!: (event: ChatContextPayload) => void
  vi.spyOn(api, 'onChatContext').mockImplementation(async listener => {
    publish = listener
    return () => {}
  })
  const saved: Conversation = {
    id: 'pi-chat', revision: 2, title: '', provider_id: '', model: '', messages: [], created_at: 1, updated_at: 2,
    context_state: { context_source: 'external_cli', token_count_source: 'cli_reported',
      estimated_input_tokens: 8000, context_window_tokens: 100000, measurement_seq: 8 },
  }
  let load!: (conversation: Conversation) => void
  function Window() {
    const [conversation, setConversation] = useState<Conversation | null>(null)
    load = setConversation
    const { contextSlot } = usePopoutComposer({
      conversation, setConversation, conversationId: saved.id, lang: 'en', displayMessages: [],
      streaming: false, usesChatRuntime: false, usesExternalRuntime: true,
      runtime: normalizeAgentRuntime({ agent_runtime: { kind: 'external', external_agent_id: 'pi' } }),
      detectedExternalAgents: [], onSend: vi.fn(), onCancel: vi.fn(), cancelVisible: false,
      cancelling: false, disabled: false,
    })
    return <>{contextSlot}</>
  }
  render(<Window />)
  expect(stats).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Context' }))
  await act(async () => {
    publish({ conversationId: saved.id, live: { usedTokens: earlyTokens, tokenCountSource: 'cli_reported', measurementSeq: earlySeq } })
  })
  await act(async () => load(saved))
  expect(stats).not.toHaveBeenCalled()
  expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', expectedPercent)
  await act(async () => publish({ conversationId: saved.id, live: { usedTokens: 91000,
    tokenCountSource: 'cli_reported', contextWindowTokens: 100000, measurementSeq: 7 } }))
  expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', expectedPercent)
})

it('shows only skills permitted by the expert and updates the menu when the expert changes', async () => {
  vi.spyOn(desktop, 'isTauriRuntime').mockReturnValue(true)
  const catalog = {
    success: true, warnings: [], skills: ['approved', 'outside'].map(id => ({
      id, name: id, description: '', source: 'user', recommendedTools: [],
    })),
  }
  vi.spyOn(api, 'chatSessionSkills').mockResolvedValue(catalog)
  const saved: Conversation = {
    id: 'popout-menu', revision: 1, title: '', provider_id: '', model: '', messages: [], created_at: 1, updated_at: 1,
    assistant_snapshot: { id: 'legacy', name: 'Expert', tool_policy: 'allowlist', skill_ids: ['approved'] },
  }
  const { result, rerender } = renderHook(({ conversation }) => usePopoutComposer({
    conversation, setConversation: vi.fn(), conversationId: saved.id, lang: 'en', displayMessages: [],
    streaming: false, usesChatRuntime: false, usesExternalRuntime: false, runtime: normalizeAgentRuntime(saved),
    detectedExternalAgents: [], onSend: vi.fn(), onCancel: vi.fn(), cancelVisible: false,
    cancelling: false, disabled: false,
  }), { initialProps: { conversation: saved } })
  await waitFor(() => expect(result.current.enabledSkills?.map(skill => skill.id)).toEqual(['approved']))
  rerender({ conversation: { ...saved, assistant_snapshot: null } })
  expect(result.current.enabledSkills?.map(skill => skill.id)).toEqual(['approved', 'outside'])
})

it('uses provider oauthProvider for builtinWebSearchSupported and guards stale set updates after conversation switch', async () => {
  vi.spyOn(desktop, 'isTauriRuntime').mockReturnValue(true)
  vi.spyOn(api, 'chatSessionSkills').mockResolvedValue({ success: true, warnings: [], skills: [] })
  vi.spyOn(api, 'onMcpServerState').mockResolvedValue(() => {})
  vi.spyOn(api, 'onChatContext').mockResolvedValue(() => {})
  vi.spyOn(api, 'onChatCompaction').mockResolvedValue(() => {})
  vi.spyOn(api, 'chatMcpListTools').mockResolvedValue({ success: true, tools: [], discoveryPending: false } as never)
  vi.spyOn(settingsCache, 'getSettingsCached').mockResolvedValue({
    providers: [
      { id: 'p-oauth', apiFormat: 'openai_responses', baseUrl: 'https://chatgpt.com/backend-api', request: { oauth: { provider: 'chatgpt' } } },
    ],
    chatTools: { enabled: true, approvalPolicy: 'always_ask', nativeTools: { webSearch: true }, servers: [] },
  } as never)

  let resolveSetUpdate!: (value: Conversation) => void
  vi.spyOn(chatApi, 'updateConversation').mockImplementationOnce(() => new Promise((resolve) => {
    resolveSetUpdate = resolve
  }))

  const savedA: Conversation = {
    id: 'conv-a', revision: 1, title: '', provider_id: 'p-oauth', model: 'gpt-5',
    messages: [], created_at: 1, updated_at: 1, web_search_mode: 'builtin',
  }
  const savedB: Conversation = {
    id: 'conv-b', revision: 1, title: '', provider_id: 'p-oauth', model: 'gpt-5',
    messages: [], created_at: 1, updated_at: 1,
  }
  const setConversation = vi.fn()
  const { result, rerender } = renderHook(
    ({ conversation, conversationId }) => usePopoutComposer({
      conversation, setConversation, conversationId, lang: 'en', displayMessages: [],
      streaming: false, usesChatRuntime: false, usesExternalRuntime: false, runtime: normalizeAgentRuntime(conversation),
      detectedExternalAgents: [], onSend: vi.fn(), onCancel: vi.fn(), cancelVisible: false,
      cancelling: false, disabled: false,
    }),
    { initialProps: { conversation: savedA, conversationId: 'conv-a' } },
  )

  // Wait for useChatToolIndicator idle refresh to load provider OAuth types.
  await waitFor(() => {
    expect(result.current.builtinWebSearchSupported).toBe(
      desktop.builtinWebSearchSupported('openai_responses', 'https://chatgpt.com/backend-api', 'chatgpt'),
    )
    expect(result.current.webSearchMode).toBe(
      desktop.resolveProviderWebSearchMode('builtin', 'chatgpt'),
    )
  }, { timeout: 3000 })

  // Start updating set on conv-a, switch to conv-b before update resolves -> stale update must not leak to conv-b.
  let pendingSelect!: Promise<void>
  act(() => {
    pendingSelect = Promise.resolve(result.current.onSelectSet?.({ id: 'set-a', name: 'Set A' } as never))
  })
  rerender({ conversation: savedB, conversationId: 'conv-b' })
  await act(async () => {
    resolveSetUpdate({ ...savedA, revision: 2, set_id: 'set-a' })
    await pendingSelect
  })
  expect(result.current.selectedSet).toBeNull()
})

it('uses the checked legacy chat source in a popout and recomputes search for a same-name switch', () => {
  const chat: Conversation = {
    id: 'legacy', revision: 1, title: '', provider_id: 'p', model: 'shared',
    messages: [{ id: 'm', role: 'user', content: 'hello', timestamp: 1 }], created_at: 1, updated_at: 1,
  }
  const source = { enabled: true, availableModels: ['shared'], enabledModelsConfigured: true,
    modelInfo: { shared: { supportsChat: true, protocolHint: 'openai_responses' } } }
  vi.spyOn(settingsCache, 'peekSettings').mockReturnValue({ providers: [{
    id: 'p', apiFormat: 'openai_chat', enabledModels: ['shared'], baseUrl: 'https://gateway.invalid/v1', connections: [
      { ...source, id: 'a', apiFormat: 'openai_chat', enabledModels: [] },
      { ...source, id: 'b', apiFormat: 'auto', enabledModels: ['shared'] },
    ],
  }] } as never)
  const { result, rerender } = renderHook((conversation: Conversation) => usePopoutComposer({
    conversation, setConversation: vi.fn(), conversationId: chat.id, lang: 'en', displayMessages: [],
    streaming: false, usesChatRuntime: true, usesExternalRuntime: false, runtime: normalizeAgentRuntime(chat),
    detectedExternalAgents: [], onSend: vi.fn(), onCancel: vi.fn(), cancelVisible: false,
    cancelling: false, disabled: false,
  }), { initialProps: chat })
  expect(result.current.activeConnectionId).toBe('b')
  expect(result.current.builtinWebSearchSupported).toBe(true)
  rerender({ ...chat, reply_models: [{ provider_id: 'p', model: 'shared', connection_id: 'a' }] })
  expect(result.current.activeConnectionId).toBe('a')
  expect(result.current.builtinWebSearchSupported).toBe(false)
  rerender({ ...chat, connectionId: 'deleted' })
  expect(result.current.activeConnectionId).toBe('deleted')
  expect(result.current.builtinWebSearchSupported).toBe(false)
})

it('persists and clears the connection when changing the popout model', async () => {
  vi.spyOn(settingsCache, 'updateSettingsCached').mockResolvedValue({} as Awaited<ReturnType<typeof settingsCache.updateSettingsCached>>)
  const message: Conversation['messages'][number] = { id: 'm1', role: 'user', content: 'Keep history', timestamp: 1 }
  const saved: Conversation = {
    id: 'popout-model', revision: 1, title: '', provider_id: 'p', model: 'shared',
    connection_id: 'key-1', messages: [message], created_at: 1, updated_at: 1,
  }
  const update = vi.spyOn(chatApi, 'updateConversation')
    .mockResolvedValueOnce({ ...saved, revision: 2, connection_id: 'key-2', messages: [] })
    .mockResolvedValueOnce({ ...saved, revision: 3, provider_id: 'legacy', model: 'plain', connection_id: null, messages: [] })
  const { result } = renderHook(() => {
    const [conversation, setConversation] = useState<Conversation | null>(saved)
    const composer = usePopoutComposer({
      conversation, setConversation, conversationId: saved.id, lang: 'en', displayMessages: saved.messages,
      streaming: false, usesChatRuntime: false, usesExternalRuntime: false, runtime: normalizeAgentRuntime(saved),
      detectedExternalAgents: [], onSend: vi.fn(), onCancel: vi.fn(), cancelVisible: false,
      cancelling: false, disabled: false,
    })
    return { conversation, changeModel: composer.changeModel }
  })

  await act(async () => { await result.current.changeModel('p', 'shared', 'key-2') })
  expect(update).toHaveBeenNthCalledWith(1, saved.id, { providerId: 'p', model: 'shared', connectionId: 'key-2' })
  expect(result.current.conversation).toMatchObject({ connection_id: 'key-2', messages: [message] })
  await act(async () => { await result.current.changeModel('legacy', 'plain') })
  expect(update).toHaveBeenNthCalledWith(2, saved.id, { providerId: 'legacy', model: 'plain', connectionId: '' })
  expect(result.current.conversation).toMatchObject({ connection_id: null, messages: [message] })
})
