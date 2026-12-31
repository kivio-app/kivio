import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { api } from '../../api/tauri'
import { chatApi } from '../api'
import { AssistantPicker } from '../centers/AssistantPicker'
import { getCoarse, setCoarse } from '../streamingStore'
import type { ChatAssistant, ChatSet, Conversation } from '../types'
import { useAssistantActions, useCurrentAssistant } from './useAssistantActions'

vi.mock('../api', () => ({
  chatApi: {
    getAssistants: vi.fn(),
    createConversation: vi.fn(),
    createBuilderConversation: vi.fn(),
    updateConversation: vi.fn(),
  },
}))

const conversation = (overrides: Partial<Conversation> = {}): Conversation => ({
  id: 'c1', revision: 1, title: 't', provider_id: 'p', model: 'm', messages: [], created_at: 1, updated_at: 1,
  ...overrides,
} as Conversation)

const assistant = (overrides: Partial<ChatAssistant> = {}): ChatAssistant => ({
  id: 'a1',
  name: 'Expert',
  ...overrides,
} as ChatAssistant)

function setup(
  current: Conversation | null = conversation(),
  identityOverrides: Partial<{ setId: string | null; setDefaultAssistantId: string | null }> = {},
) {
  const currentConversationRef = { current }
  const navigation = {
    beginConversationCreation: vi.fn(() => ({ token: 1 }) as never),
    isConversationCreationCurrent: vi.fn(() => true),
    commitCreatedConversation: vi.fn(() => true),
  }
  const applyConversationIfCurrent = vi.fn(() => true)
  const setStreamErrorForConversation = vi.fn()
  const setAssistantStreamStatsByMessageId = vi.fn()
  const refreshSidebar = vi.fn()
  const refreshContextStats = vi.fn(async () => {})
  const rendered = renderHook(() => useAssistantActions({
    currentConversationRef,
    navigation,
    identity: {
      activeProviderId: 'p-active',
      activeModel: 'm-active',
      projectId: 'proj',
      projectName: 'Proj',
      setId: 'set-1',
      setDefaultAssistantId: 'a1',
      ...identityOverrides,
    },
    refreshSidebar,
    refreshContextStats,
    applyConversationIfCurrent,
    setStreamErrorForConversation,
    setAssistantStreamStatsByMessageId,
  }))
  return {
    ...rendered, currentConversationRef, navigation, applyConversationIfCurrent,
    setStreamErrorForConversation, refreshSidebar, refreshContextStats,
  }
}

beforeEach(() => {
  vi.clearAllMocks()
  vi.spyOn(console, 'error').mockImplementation(() => {})
  setCoarse({ streamError: '' })
})

describe('useCurrentAssistant', () => {
  const set = { id: 'writing', name: 'Writing', created_at: 1, updated_at: 1, default_assistant_id: 'a1' }

  it('shows the selected set expert in the picker even outside favorites', async () => {
    vi.mocked(chatApi.getAssistants).mockResolvedValue([
      assistant({ installed: false }),
      assistant({ id: 'other', name: 'Other', installed: false }),
    ])
    function SetComposer() {
      const current = useCurrentAssistant(null, set, chatApi.getAssistants)
      return <AssistantPicker currentAssistant={current} onSelect={vi.fn()} onOpenCenter={vi.fn()} />
    }
    render(<SetComposer />)
    fireEvent.click(await screen.findByRole('button', { name: '专家 · Expert' }))
    expect(await screen.findByRole('button', { name: 'Expert' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Other' })).toBeNull()
    expect(chatApi.createConversation).not.toHaveBeenCalled()
  })

  it('previews the set default before creation, but never replaces an existing selection or opt-out', async () => {
    const expert = assistant({ installed: false })
    const load = vi.fn().mockResolvedValue([expert])
    const { result, rerender } = renderHook(
      (current: Conversation | null) => useCurrentAssistant(current, set, load),
      { initialProps: null as Conversation | null },
    )
    await waitFor(() => expect(result.current).toEqual(expert))
    rerender(conversation({ set_id: set.id, assistant_snapshot: null }))
    expect(result.current).toBeNull()
    const other = { id: 'other', name: 'Other' }
    rerender(conversation({ set_id: set.id, assistant_snapshot: other }))
    expect(result.current).toEqual(other)
    expect(load).toHaveBeenCalledOnce()
  })

  it('ignores a late response from another set and drops the preview when leaving the set', async () => {
    let finish!: (items: ChatAssistant[]) => void
    const load = vi.fn().mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
      .mockResolvedValue([assistant({ id: 'a2' })])
    const { result, rerender } = renderHook(
      (group: ChatSet | null) => useCurrentAssistant(null, group, load),
      { initialProps: set as ChatSet | null },
    )
    rerender({ ...set, id: 'second', default_assistant_id: undefined, defaultAssistantId: 'a2' })
    await waitFor(() => expect(result.current?.id).toBe('a2'))
    await act(async () => finish([assistant()]))
    expect(result.current?.id).toBe('a2')
    rerender(null)
    expect(result.current).toBeNull()
  })

  it('refreshes the preview when assistants change (renamed or archived)', async () => {
    let notifyAssistantsChanged: ((assistantId: string) => void) | undefined
    vi.spyOn(api, 'onChatAssistantsChanged').mockImplementation(async (cb) => {
      notifyAssistantsChanged = cb
      return () => { notifyAssistantsChanged = undefined }
    })
    const load = vi.fn()
      .mockResolvedValueOnce([assistant({ name: '旧名称' })])
      .mockResolvedValueOnce([assistant({ name: '新名称' })])
      .mockResolvedValueOnce([assistant({ name: '新名称', archived: true })])
    const { result } = renderHook(() => useCurrentAssistant(null, set, load))
    await waitFor(() => expect(result.current?.name).toBe('旧名称'))
    await act(async () => { notifyAssistantsChanged?.('a1') })
    await waitFor(() => expect(result.current?.name).toBe('新名称'))
    await act(async () => { notifyAssistantsChanged?.('a1') })
    await waitFor(() => expect(result.current).toBeNull())
  })
})

describe('useAssistantActions', () => {
  it('explicitly opts out of the set default when clearing the assistant before the first send', async () => {
    const created = conversation({ set_id: 'set-1', assistant_id: null })
    vi.mocked(chatApi.createConversation).mockResolvedValue(created)
    const { result, navigation } = setup(null)
    await act(async () => { await result.current.selectAssistant(null) })
    expect(chatApi.createConversation).toHaveBeenCalledWith('p-active', 'm-active', 'Proj', 'proj', '', 'set-1')
    expect(navigation.commitCreatedConversation).toHaveBeenCalledWith({ token: 1 }, created)
    expect(chatApi.updateConversation).not.toHaveBeenCalled()
  })

  it('does not create an empty conversation when clearing assistant in a set without a default assistant', async () => {
    const { result } = setup(null, { setDefaultAssistantId: null })
    await act(async () => { await result.current.selectAssistant(null) })
    expect(chatApi.createConversation).not.toHaveBeenCalled()
    expect(chatApi.updateConversation).not.toHaveBeenCalled()
  })

  it('selects an assistant on the current conversation and refreshes context', async () => {
    const updated = conversation({ revision: 2 })
    vi.mocked(chatApi.updateConversation).mockResolvedValue(updated)
    const { result, applyConversationIfCurrent, refreshContextStats } = setup()
    await act(async () => { await result.current.selectAssistant(assistant()) })
    expect(chatApi.updateConversation).toHaveBeenCalledWith('c1', { assistantId: 'a1' })
    expect(applyConversationIfCurrent).toHaveBeenCalledWith('c1', updated)
    expect(refreshContextStats).toHaveBeenCalledWith('c1')
  })

  it('clears the assistant with an empty id and does not refresh context', async () => {
    vi.mocked(chatApi.updateConversation).mockResolvedValue(conversation())
    const { result, refreshContextStats } = setup()
    await act(async () => { await result.current.selectAssistant(null) })
    expect(chatApi.updateConversation).toHaveBeenCalledWith('c1', { assistantId: '' })
    expect(refreshContextStats).not.toHaveBeenCalled()
  })

  it('opens a new conversation from the welcome page, preferring the assistant model', async () => {
    const created = conversation({ id: 'new' })
    vi.mocked(chatApi.createConversation).mockResolvedValue(created)
    const { result, navigation, refreshSidebar } = setup(null)
    await act(async () => {
      await result.current.selectAssistant(assistant({ provider_id: 'p-asst', model: 'm-asst' }))
    })
    expect(chatApi.createConversation).toHaveBeenCalledWith(
      'p-asst', 'm-asst', 'Proj', 'proj', 'a1', 'set-1',
    )
    expect(refreshSidebar).toHaveBeenCalled()
    expect(navigation.commitCreatedConversation).toHaveBeenCalledWith({ token: 1 }, created)
    expect(getCoarse().streamError).toBe('')
  })

  it('falls back to the active model when the assistant does not specify one', async () => {
    vi.mocked(chatApi.createConversation).mockResolvedValue(conversation({ id: 'new' }))
    const { result } = setup(null)
    await act(async () => { await result.current.startAssistantChat(assistant()) })
    expect(chatApi.createConversation).toHaveBeenCalledWith(
      'p-active', 'm-active', 'Proj', 'proj', 'a1', 'set-1',
    )
  })

  it('reports create failures only while the creation lease is current', async () => {
    vi.mocked(chatApi.createConversation).mockRejectedValue(new Error('nope'))
    const { result, navigation } = setup(null)
    await act(async () => { await result.current.startAssistantChat(assistant()) })
    expect(getCoarse().streamError).toBe('nope')

    setCoarse({ streamError: '' })
    navigation.isConversationCreationCurrent.mockReturnValue(false)
    await act(async () => { await result.current.startAssistantChat(assistant()) })
    expect(getCoarse().streamError).toBe('')
  })

  it('starts a builder conversation on the active identity', async () => {
    const created = conversation({ id: 'builder' })
    vi.mocked(chatApi.createBuilderConversation).mockResolvedValue(created)
    const { result, navigation } = setup()
    await act(async () => { await result.current.startBuilderChat() })
    expect(chatApi.createBuilderConversation).toHaveBeenCalledWith('p-active', 'm-active', 'proj')
    expect(navigation.commitCreatedConversation).toHaveBeenCalledWith({ token: 1 }, created)
  })
})
