import { act, renderHook } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { dismissNotice, getNotices } from '../../components/appNoticeStore'
import { chatApi } from '../api'
import { persistLastChatModelToSettings, saveLastThinkingLevel, saveLastWebSearchMode } from '../composer/composerPreferences'
import { saveLastModel } from '../../data/chatModelPreference'
import { saveLastAgentRuntime } from '../lastAgentRuntime'
import type { AgentRuntimeConfig, Conversation } from '../types'
import { api } from '../../api/tauri'
import { setBotsSnapshotLocal } from '../bots/botsStore'
import type { BotSummary } from '../../api/botContracts'
import { useConversationMetaMutations } from './useConversationMetaMutations'

vi.mock('../api', () => ({
  chatApi: {
    updateConversation: vi.fn(),
    setAgentRuntime: vi.fn(),
  },
}))
vi.mock('../composer/composerPreferences', () => ({
  persistLastChatModelToSettings: vi.fn(async () => {}),
  saveLastThinkingLevel: vi.fn(),
  saveLastWebSearchMode: vi.fn(),
}))
vi.mock('../../data/chatModelPreference', () => ({ saveLastModel: vi.fn() }))
vi.mock('../lastAgentRuntime', () => ({ saveLastAgentRuntime: vi.fn() }))

const mockUpdate = vi.mocked(chatApi.updateConversation)
const mockSetRuntime = vi.mocked(chatApi.setAgentRuntime)

const BUILTIN: AgentRuntimeConfig = { kind: 'builtin' }
const EXTERNAL: AgentRuntimeConfig = { kind: 'external', externalAgentId: 'claude', externalModel: 'opus' }

const conversation = (overrides: Partial<Conversation> = {}): Conversation => ({
  id: 'c1', revision: 1, title: 't', provider_id: 'p', model: 'm', messages: [], created_at: 1, updated_at: 1,
  ...overrides,
} as Conversation)

function setup(current: Conversation | null = conversation(), activeAgentRuntime = BUILTIN) {
  const currentConversationRef = { current }
  const draft = {
    setProviderModel: vi.fn(),
    setThinkingLevel: vi.fn(),
    setWebSearchMode: vi.fn(),
    setReplyModels: vi.fn(),
    setKnowledgeBaseIds: vi.fn(),
    setForceKnowledgeSearch: vi.fn(),
    setAdditionalDirectories: vi.fn(),
    setAgentRuntime: vi.fn(),
  }
  const applyConversationMeta = vi.fn()
  const applyConversationIfCurrent = vi.fn((expectedId: string) => currentConversationRef.current?.id === expectedId)
  const setStreamErrorForConversation = vi.fn()
  const rendered = renderHook(() => useConversationMetaMutations({
    currentConversationRef,
    activeAgentRuntime,
    draft,
    draftForceKnowledgeSearch: false,
    applyConversationMeta,
    applyConversationIfCurrent,
    setStreamErrorForConversation,
  }))
  return { ...rendered, currentConversationRef, draft, applyConversationMeta, applyConversationIfCurrent, setStreamErrorForConversation }
}

beforeEach(() => {
  vi.clearAllMocks()
  for (const notice of getNotices()) dismissNotice(notice.id)
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

describe('useConversationMetaMutations: metadata fields', () => {
  it('updates draft + global preference + conversation when changing model', async () => {
    const updated = conversation({ revision: 2, model: 'gpt' })
    mockUpdate.mockResolvedValue(updated)
    const { result, draft, applyConversationMeta } = setup()
    await act(async () => { await result.current.changeModel('p2', 'gpt') })
    expect(draft.setProviderModel).toHaveBeenCalledWith('p2', 'gpt')
    expect(saveLastModel).toHaveBeenCalledWith('p2', 'gpt')
    expect(persistLastChatModelToSettings).toHaveBeenCalledWith('p2', 'gpt')
    expect(mockUpdate).toHaveBeenCalledWith('c1', { providerId: 'p2', model: 'gpt' })
    expect(applyConversationMeta).toHaveBeenCalledWith(updated)
  })

  it('only touches the draft when there is no conversation yet', async () => {
    const { result, draft } = setup(null)
    await act(async () => {
      await result.current.changeThinkingLevel('low')
      await result.current.setWebSearchMode('builtin')
      await result.current.changeReplyModels([{ provider_id: 'p', model: 'a' }])
    })
    expect(draft.setThinkingLevel).toHaveBeenCalledWith('low')
    expect(saveLastThinkingLevel).toHaveBeenCalledWith('low')
    expect(draft.setWebSearchMode).toHaveBeenCalledWith('builtin')
    expect(saveLastWebSearchMode).toHaveBeenCalledWith('builtin')
    expect(draft.setReplyModels).toHaveBeenCalledTimes(1)
    expect(mockUpdate).not.toHaveBeenCalled()
  })

  it('surfaces failures for user-visible fields but stays silent for knowledge-base mounts', async () => {
    mockUpdate.mockRejectedValue(new Error('nope'))
    const { result, setStreamErrorForConversation } = setup()
    await act(async () => { await result.current.changeAdditionalDirectories([]) })
    expect(getNotices()).toContainEqual(expect.objectContaining({ tone: 'error', message: 'nope' }))
    expect(setStreamErrorForConversation).not.toHaveBeenCalled()
    for (const notice of getNotices()) dismissNotice(notice.id)
    await act(async () => { await result.current.changeKnowledgeBaseIds(['kb']) })
    expect(getNotices()).toHaveLength(0)
    expect(setStreamErrorForConversation).not.toHaveBeenCalled()
  })

  it('toggles force knowledge search off the conversation value, falling back to the draft', async () => {
    mockUpdate.mockResolvedValue(conversation())
    const { result, draft } = setup(conversation({ force_knowledge_search: true } as Partial<Conversation>))
    await act(async () => { await result.current.toggleForceKnowledgeSearch() })
    expect(draft.setForceKnowledgeSearch).toHaveBeenCalledWith(false)
    expect(mockUpdate).toHaveBeenCalledWith('c1', { forceKnowledgeSearch: false })

    const blank = setup(null)
    await act(async () => { await blank.result.current.toggleForceKnowledgeSearch() })
    expect(blank.draft.setForceKnowledgeSearch).toHaveBeenCalledWith(true)
  })

  it('reads the conversation at call time, not at render time', async () => {
    mockUpdate.mockResolvedValue(conversation({ id: 'c2' }))
    const { result, currentConversationRef } = setup()
    currentConversationRef.current = conversation({ id: 'c2' })
    await act(async () => { await result.current.changeModel('p', 'm') })
    expect(mockUpdate).toHaveBeenCalledWith('c2', expect.anything())
  })
})

describe('useConversationMetaMutations: runtime', () => {
  it('keeps the current selection and saved preferences when a handoff is refused', async () => {
    mockSetRuntime.mockRejectedValueOnce(new Error('会话正在生成'))
    const { result, draft, applyConversationMeta, setStreamErrorForConversation } = setup(
      conversation({ goal_state: { status: 'active' } } as Partial<Conversation>),
    )
    await act(async () => { await result.current.changeRuntime(EXTERNAL) })
    expect(getNotices()).toContainEqual(expect.objectContaining({ tone: 'error', message: '会话正在生成' }))
    expect(setStreamErrorForConversation).not.toHaveBeenCalled()
    expect(applyConversationMeta).not.toHaveBeenCalled()
    expect(draft.setAgentRuntime).not.toHaveBeenCalled()
    expect(saveLastAgentRuntime).not.toHaveBeenCalled()
  })

  it('remembers a confirmed pick after navigation unless a newer model was picked', async () => {
    for (const pickAgain of [false, true]) {
      const { result, currentConversationRef } = setup()
      let finish!: (conversation: Conversation) => void
      mockSetRuntime.mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
      let selection!: Promise<void>
      act(() => { selection = result.current.changeRuntime(EXTERNAL) })
      currentConversationRef.current = null
      if (pickAgain) await act(async () => { await result.current.changeModel('p', 'gpt') })
      await act(async () => { finish(conversation()); await selection })
      expect(vi.mocked(saveLastAgentRuntime).mock.lastCall?.[0]).toEqual(pickAgain ? BUILTIN : EXTERNAL)
    }
  })

  it('derives external model / sandbox / preset changes from the active runtime', async () => {
    const { result } = setup(null, EXTERNAL)
    await act(async () => {
      await result.current.changeExternalModel('sonnet', 'high')
      await result.current.changeExternalSandbox('yolo')
      await result.current.changeExternalPreset('fast')
    })
    const calls = vi.mocked(saveLastAgentRuntime).mock.calls.map(([runtime]) => runtime)
    expect(calls[0]).toMatchObject({ kind: 'external', externalAgentId: 'claude', externalModel: 'sonnet', externalReasoning: 'high' })
    expect(calls[1]).toMatchObject({ externalSandbox: 'yolo', externalModel: 'opus' })
    expect(calls[2]).toMatchObject({ externalAgentPreset: 'fast' })
    expect(mockSetRuntime).not.toHaveBeenCalled()
  })

  it('persists an approved sandbox and syncs the draft only while still current', async () => {
    mockSetRuntime.mockResolvedValue(conversation())
    const { result, draft } = setup()
    await act(async () => { await result.current.persistApprovedExternalSandbox('c1', EXTERNAL, 'workspace') })
    expect(mockSetRuntime).toHaveBeenCalledWith('c1', { ...EXTERNAL, externalSandbox: 'workspace' })
    expect(draft.setAgentRuntime).toHaveBeenCalledTimes(1)

    draft.setAgentRuntime.mockClear()
    await act(async () => { await result.current.persistApprovedExternalSandbox('other', EXTERNAL, 'workspace') })
    expect(draft.setAgentRuntime).not.toHaveBeenCalled()
  })

  it('syncs Bot Home Chat runtime and thinking level via saveBotRuntime and reports failures with notifyError', async () => {
    const botHomeConv = conversation({
      id: 'conv_bot_home',
      bot_id: 'bot_sync',
      provider_id: 'openai',
      model: 'gpt-5',
      agent_runtime: EXTERNAL,
      thinking_level: 'high',
    } as Partial<Conversation>)
    const sampleBot: BotSummary = {
      id: 'bot_sync',
      slug: 'sync',
      name: '同步助理',
      avatar: { kind: 'mascot', id: 'seahorse' },
      color: '#1d6bf0',
      homeConversationId: 'conv_bot_home',
      runtime: {
        followDefault: false,
        agentRuntime: BUILTIN,
        providerId: 'openai',
        model: 'gpt-4.1',
        thinkingLevel: 'medium',
      },
      inheritGlobalL1: true,
      knowledgeBaseIds: [],
      paused: false,
      firstRun: false,
      tidyUp: { enabled: true, every: 'night', consecutiveFailures: 0 },
      itemsStaleDays: 5,
      itemsSeenEventId: 0,
      sortOrder: 0,
      createdAt: 1,
      updatedAt: 1,
      homePath: '/tmp/bots/sync',
      needsYouCount: 0,
      workingCount: 0,
      waitingCount: 0,
      unseenItemActivity: false,
    }
    setBotsSnapshotLocal({ bots: [sampleBot] })
    const botsUpdateSpy = vi.spyOn(api, 'botsUpdate').mockRejectedValueOnce(new Error('bot sync rejected'))
    mockSetRuntime.mockResolvedValueOnce(botHomeConv)

    const { result } = setup(botHomeConv, BUILTIN)
    await act(async () => { await result.current.changeRuntime(EXTERNAL) })

    expect(botsUpdateSpy).toHaveBeenCalledWith('bot_sync', {
      runtime: expect.objectContaining({
        followDefault: false,
        agentRuntime: EXTERNAL,
      }),
    })
    expect(getNotices()).toContainEqual(expect.objectContaining({ tone: 'error', message: 'bot sync rejected' }))

    for (const notice of getNotices()) dismissNotice(notice.id)
    botsUpdateSpy.mockRejectedValueOnce(new Error('thinking sync rejected'))
    mockUpdate.mockResolvedValueOnce(botHomeConv)

    await act(async () => { await result.current.changeThinkingLevel('low') })
    expect(botsUpdateSpy).toHaveBeenLastCalledWith('bot_sync', {
      runtime: expect.objectContaining({
        thinkingLevel: 'low',
      }),
    })
    expect(getNotices()).toContainEqual(expect.objectContaining({ tone: 'error', message: 'thinking sync rejected' }))
    botsUpdateSpy.mockRestore()
  })
})
