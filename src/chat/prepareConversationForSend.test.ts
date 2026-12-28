import { selectEnvironmentView } from '../api/environmentView'
import { describe, expect, it, vi } from 'vitest'
import { createChatSendReservations } from './chatSendReservations'
import { prepareConversationForSend } from './prepareConversationForSend'
import type { Conversation } from './types'

function conversation(id: string): Conversation {
  return {
    id, revision: 1, title: id, provider_id: 'provider', model: 'model',
    messages: [], created_at: 1, updated_at: 1,
    agent_runtime: { kind: 'builtin' },
  }
}

function intent(overrides: Record<string, unknown> = {}) {
  return {
    conversation: null,
    override: false,
    forceNew: false,
    providerId: 'provider',
    model: 'model',
    projectName: null,
    projectId: null,
    setId: null,
    draft: {
      agentRuntime: { kind: 'builtin' as const },
      knowledgeBaseIds: ['kb-a'],
      forceKnowledgeSearch: false,
      additionalDirectories: [],
      thinkingLevel: null,
      webSearchMode: null,
      rememberedWebSearchMode: undefined,
      replyModels: [],
    },
    providerOAuthTypes: {},
    ...overrides,
  }
}

describe('prepare conversation for send', () => {
  it('stops a compound first send before changing the runtime or worktree on another host', async ({ onTestFinished }) => {
    onTestFinished(() => selectEnvironmentView('', true))
    selectEnvironmentView('A')
    const persistence = {
      createConversation: vi.fn().mockResolvedValue(conversation('shared')),
      setAgentRuntime: vi.fn(), updateConversation: vi.fn(), createConversationWorktree: vi.fn(),
    }
    const progress = vi.fn()
    const result = prepareConversationForSend(intent({
      projectId: 'p1', draft: { ...intent().draft, worktree: true },
    }), persistence, progress)
    selectEnvironmentView('B')
    await expect(result).resolves.toMatchObject({ ok: false, stage: 'create' })
    expect(progress).not.toHaveBeenCalled()
    expect(persistence.createConversationWorktree).not.toHaveBeenCalled()
    expect(persistence.updateConversation).not.toHaveBeenCalled()
    expect(persistence.setAgentRuntime).not.toHaveBeenCalled()
  })

  it('creates the chosen worktree for a new project chat before the first message', async () => {
    const created = conversation('new-wt')
    const withWorktree = { ...created, worktree: { path: '/repo-worktrees/kivio-wt', branch: 'kivio/wt' } }
    const createConversationWorktree = vi.fn().mockResolvedValue(withWorktree)
    const persistence = {
      createConversation: vi.fn().mockResolvedValue(created),
      setAgentRuntime: vi.fn(), updateConversation: vi.fn(), createConversationWorktree,
    }
    const result = await prepareConversationForSend(intent({
      projectId: 'p1', projectName: 'Repo',
      draft: { ...intent().draft, knowledgeBaseIds: [], worktree: true },
    }), persistence, vi.fn())
    expect(createConversationWorktree).toHaveBeenCalledWith('new-wt')
    expect(result).toEqual({ ok: true, conversation: withWorktree, created: true })
  })

  it('pins the chosen nested repository to the first send and delegates path validation to the host', async () => {
    const created = conversation('nested')
    const createConversationWorktree = vi.fn().mockResolvedValue(created)
    const result = await prepareConversationForSend(intent({
      projectId: 'shop', draft: { ...intent().draft, knowledgeBaseIds: [], worktree: true, repository: 'packages/api' },
    }), {
      createConversation: vi.fn().mockResolvedValue(created), setAgentRuntime: vi.fn(),
      updateConversation: vi.fn(), createConversationWorktree,
    }, vi.fn())
    expect(result.ok).toBe(true)
    expect(createConversationWorktree).toHaveBeenCalledWith('nested', null, 'packages/api')
  })

  it('never applies the previous project repository to a conversation that has moved', async () => {
    const created = { ...conversation('moved'), project_id: 'new-project' }
    const createConversationWorktree = vi.fn()
    const result = await prepareConversationForSend(intent({
      projectId: 'old-project', draft: { ...intent().draft, worktree: true, repository: 'api' },
    }), {
      createConversation: vi.fn().mockResolvedValue(created), setAgentRuntime: vi.fn(),
      updateConversation: vi.fn(), createConversationWorktree,
    }, vi.fn())
    expect(result).toMatchObject({ ok: false, stage: 'worktree' })
    expect(createConversationWorktree).not.toHaveBeenCalled()
  })

  it('keeps the draft when worktree creation fails and skips it outside projects', async () => {
    const created = conversation('new-wt-fail')
    const createConversationWorktree = vi.fn().mockRejectedValue(new Error('branch exists'))
    const persistence = {
      createConversation: vi.fn().mockResolvedValue(created),
      setAgentRuntime: vi.fn(), updateConversation: vi.fn(), createConversationWorktree,
    }
    const failed = await prepareConversationForSend(intent({
      projectId: 'p1', draft: { ...intent().draft, knowledgeBaseIds: [], worktree: true },
    }), persistence, vi.fn())
    expect(failed).toMatchObject({ ok: false, stage: 'worktree', conversation: created, created: true })

    createConversationWorktree.mockClear()
    await prepareConversationForSend(intent({
      draft: { ...intent().draft, knowledgeBaseIds: [], worktree: true },
    }), persistence, vi.fn())
    expect(createConversationWorktree).not.toHaveBeenCalled()
  })

  it('retains an empty bound CLI conversation when draft defaults disagree', async () => {
    const bound: Conversation = {
      ...conversation('imported-empty'), provider_id: '', model: '', runtime_locked: true,
      agent_runtime: { kind: 'external', externalAgentId: 'claude' },
    }
    const persistence = {
      createConversation: vi.fn().mockResolvedValue(conversation('replacement')),
      setAgentRuntime: vi.fn(), updateConversation: vi.fn(),
    }
    const result = await prepareConversationForSend(intent({
      conversation: bound, draft: { ...intent().draft, knowledgeBaseIds: [] },
    }), persistence, vi.fn())
    expect(result).toEqual({ ok: true, conversation: bound, created: false })
    expect(persistence.createConversation).not.toHaveBeenCalled()
    expect(persistence.setAgentRuntime).not.toHaveBeenCalled()
  })

  it('keeps expert defaults when applying welcome-page sources before the first message', async () => {
    const created = { ...conversation('expert'), knowledge_base_ids: ['kb-docs', 'kb-guide'] }
    const updateConversation = vi.fn().mockResolvedValue(created)
    await prepareConversationForSend(intent(), {
      createConversation: async () => created, setAgentRuntime: vi.fn(), updateConversation,
    }, vi.fn())
    expect(updateConversation).toHaveBeenCalledWith('expert', {
      attachKnowledgeBaseIds: ['kb-a'],
    })
  })

  it('keeps a welcome-page selection when the expert already mounted that library', async () => {
    const created = {
      ...conversation('expert'),
      knowledge_base_ids: ['kb-a'],
      assistant_snapshot: { id: 'expert', name: 'Expert', mounted_default_ids: ['kb-a'] },
    }
    const updateConversation = vi.fn().mockResolvedValue(created)
    await prepareConversationForSend(intent(), {
      createConversation: async () => created, setAgentRuntime: vi.fn(), updateConversation,
    }, vi.fn())
    expect(updateConversation).toHaveBeenCalledWith('expert', { attachKnowledgeBaseIds: ['kb-a'] })
  })

  it('returns a created partial conversation and recoverable error when a draft patch fails', async () => {
    const created = conversation('new-a')
    const onProgress = vi.fn()
    const updateConversation = vi.fn(async () => { throw new Error('disk unavailable') })
    const result = await prepareConversationForSend(intent(), {
      createConversation: async () => created,
      setAgentRuntime: vi.fn(),
      updateConversation,
    }, onProgress)

    expect(result).toMatchObject({ ok: false, stage: 'knowledgeBase', conversation: created, created: true })
    expect(result.ok ? null : result.error.message).toBe('disk unavailable')
    expect(onProgress).toHaveBeenCalledWith('created', created)
    expect(updateConversation).toHaveBeenCalledTimes(1)
  })

  it('retries an external force-new request against its partial conversation without creating another', async () => {
    const created = conversation('new-a')
    const patched = { ...created, revision: 2, knowledge_base_ids: ['kb-a'] }
    const createConversation = vi.fn().mockResolvedValue(created)
    const updateConversation = vi.fn()
      .mockRejectedValueOnce(new Error('disk unavailable'))
      .mockResolvedValueOnce(patched)
    const persistence = { createConversation, setAgentRuntime: vi.fn(), updateConversation }
    const first = await prepareConversationForSend(intent({ forceNew: true }), persistence, vi.fn())
    expect(first).toMatchObject({ ok: false, conversation: created })
    const retry = await prepareConversationForSend(intent({
      forceNew: true, override: true, conversation: first.conversation,
    }), persistence, vi.fn())
    expect(retry).toMatchObject({ ok: true, conversation: patched })
    expect(createConversation).toHaveBeenCalledTimes(1)
  })

  it('keeps a late draft update off a newly selected conversation while background preparation completes', async () => {
    let finishPatch!: (value: Conversation) => void
    const patched = { ...conversation('a'), knowledge_base_ids: ['kb-a'] }
    const patch = new Promise<Conversation>((resolve) => { finishPatch = resolve })
    let visible = 'a'
    const onProgress = vi.fn((_phase: string, value: Conversation) => {
      if (visible === value.id) visible = `committed:${value.id}`
    })
    const preparing = prepareConversationForSend(intent({ conversation: conversation('a') }), {
      createConversation: vi.fn(),
      setAgentRuntime: vi.fn(),
      updateConversation: () => patch,
    }, onProgress)
    visible = 'b'
    finishPatch(patched)
    const result = await preparing

    expect(result).toMatchObject({ ok: true, conversation: patched })
    expect(visible).toBe('b')
  })

  it('reserves the blank composer before creating so a repeated send cannot create twice', async () => {
    let finishCreate!: (value: Conversation) => void
    const creating = new Promise<Conversation>((resolve) => { finishCreate = resolve })
    const createConversation = vi.fn(() => creating)
    const reservations = createChatSendReservations()
    const first = reservations.claim(null)!
    const preparing = prepareConversationForSend(intent({ draft: { ...intent().draft, knowledgeBaseIds: [] } }), {
      createConversation,
      setAgentRuntime: vi.fn(),
      updateConversation: vi.fn(),
    }, vi.fn())
    expect(reservations.claim(null)).toBeNull()
    finishCreate(conversation('new-a'))
    const result = await preparing
    expect(result.ok).toBe(true)
    expect(createConversation).toHaveBeenCalledTimes(1)
    first.release()
  })
})

it('requires a valid builtin selection before creation but lets CLI choose its own model', async () => {
  const persisted = {
    createConversation: vi.fn().mockResolvedValue(conversation('c')),
    setAgentRuntime: vi.fn().mockResolvedValue(conversation('c')), updateConversation: vi.fn(), createConversationWorktree: vi.fn(),
  }
  const missing = intent({ providerId: '', model: '', draft: { ...intent().draft, knowledgeBaseIds: [] } })
  await expect(prepareConversationForSend(missing, persisted, vi.fn())).resolves.toMatchObject({ ok: false, stage: 'create' })
  expect(persisted.createConversation).not.toHaveBeenCalled()
  const external = intent({ ...missing, draft: { ...missing.draft, agentRuntime: { kind: 'external', agentId: 'codex' } } })
  await expect(prepareConversationForSend(external, persisted, vi.fn())).resolves.toMatchObject({ ok: true })
  expect(persisted.createConversation).toHaveBeenCalledOnce()
})

it('does not reuse a blank conversation on a different connection with the same model', async () => {
  const persisted = {
    createConversation: vi.fn().mockResolvedValue({ ...conversation('new'), connection_id: 'b' }),
    setAgentRuntime: vi.fn(), updateConversation: vi.fn(), createConversationWorktree: vi.fn(),
  }
  const selected = intent({ conversation: { ...conversation('old'), connection_id: 'a' }, connectionId: 'b',
    draft: { ...intent().draft, knowledgeBaseIds: [] } })
  const outcome = await prepareConversationForSend(selected, persisted, vi.fn())
  expect(outcome).toMatchObject({ ok: true, created: true, conversation: { connection_id: 'b' } })
  expect(persisted.createConversation.mock.calls[0].at(-1)).toBe('b')
})

describe('多答模型随发送目标确定', () => {
  const other = { provider_id: 'provider', model: 'N' }
  const saved = [{ provider_id: 'provider', model: 'M', connection_id: 'A' }, other]
  const selected = [{ provider_id: 'provider', model: 'M', connection_id: 'B' }, other]
  const draft = { ...intent().draft, knowledgeBaseIds: [], replyModels: selected }
  const existing: Conversation = {
    ...conversation('a'), reply_models: saved,
    messages: [{ id: 'u', role: 'user', content: '第一轮', timestamp: 1 }],
  }

  it.each([
    { scenario: '切回甲后直接发送', target: existing, override: false },
    { scenario: '指定其他窗口的历史会话', target: { ...conversation('a'), history_total: 2, replyModels: saved }, override: true },
    { scenario: '甲为单答', target: { ...existing, reply_models: [] }, override: false },
  ])('$scenario，不把乙的同名 Key B 多答草稿写入甲', async ({ target, override }) => {
    const updateConversation = vi.fn().mockResolvedValue({ ...target, reply_models: selected })
    const result = await prepareConversationForSend(intent({ conversation: target, override, draft }), {
      createConversation: vi.fn(), setAgentRuntime: vi.fn(), updateConversation,
    }, vi.fn())
    expect(updateConversation).not.toHaveBeenCalled()
    expect(result).toEqual({ ok: true, conversation: target, created: false })
  })

  it.each([
    { scenario: '从已有会话强制新建', target: existing, forceNew: true },
    { scenario: '复用空白会话', target: { ...conversation('blank'), reply_models: saved }, forceNew: false },
  ])('$scenario，保留草稿中主动选择的 Key B', async ({ target, forceNew }) => {
    const blank = forceNew ? conversation('new') : target
    const updated = { ...blank, reply_models: selected }
    const updateConversation = vi.fn().mockResolvedValue(updated)
    const result = await prepareConversationForSend(intent({ conversation: target, forceNew, draft }), {
      createConversation: vi.fn().mockResolvedValue(blank), setAgentRuntime: vi.fn(), updateConversation,
    }, vi.fn())
    expect(updateConversation).toHaveBeenCalledWith(blank.id, { replyModels: selected })
    expect(result).toEqual({ ok: true, conversation: updated, created: forceNew })
  })
})
