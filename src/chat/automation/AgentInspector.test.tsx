import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentData, FlowNode } from '../../api/automationContracts'
import type { ModelProvider } from '../../api/tauri'
import { LangContext } from '../../components/i18n'
import { setBotsSnapshotLocal } from '../bots/botsStore'
import { AgentInspector } from './AgentInspector'

const mocks = vi.hoisted(() => ({
  detectExternalAgents: vi.fn(),
  detectExternalAgentModels: vi.fn(),
  useBuiltinModelCatalog: vi.fn(),
}))

vi.mock('../../api/tauri', () => ({
  isTauriRuntime: () => true,
  api: {
    chatMcpListTools: vi.fn(async () => []),
    chatSkillsList: vi.fn(async () => ({ success: true, skills: [] })),
    getSettings: vi.fn(async () => ({ providers: [], favoriteModels: [] })),
  },
}))

vi.mock('../api', () => ({
  chatApi: {
    detectExternalAgents: mocks.detectExternalAgents,
    detectExternalAgentModels: mocks.detectExternalAgentModels,
  },
}))

vi.mock('../../api/externalCliSettings', () => ({
  onExternalAgentsUpdated: vi.fn(async () => () => {}),
}))

vi.mock('../builtinModelCatalog', () => ({
  useBuiltinModelCatalog: mocks.useBuiltinModelCatalog,
}))

const provider: ModelProvider = {
  id: 'gateway:team',
  name: 'Gateway',
  enabled: true,
  apiFormat: 'openai_chat',
  apiKeys: [],
  baseUrl: '',
  availableModels: [],
  enabledModels: [],
  request: { proxyMode: 'inherit', customHeaders: [], cliIdentity: '', promptCacheRetention: 'none', cliIdentityVersion: '' },
  connections: ['first', 'second'].map(id => ({
    id,
    label: '',
    enabled: true,
    apiKey: '',
    apiFormat: 'openai_chat',
    availableModels: ['shared:chat', 'embed-only'],
    enabledModels: ['shared:chat', 'embed-only'],
    modelInfo: { 'shared:chat': { supportsChat: true }, 'embed-only': { supportsChat: false } },
  })),
}

function runtimeNode(runtimeKind: 'builtin' | 'external', externalAgentId = ''): FlowNode {
  return {
    id: 'rt-1',
    type: 'agent.runtime',
    position: { x: 0, y: 0 },
    data: {
      label: 'Runtime',
      agent: {
        prompt: '',
        runtimeKind,
        externalAgentId: runtimeKind === 'external' ? externalAgentId : undefined,
      },
    },
  }
}

function builtinModelNode(selection: Partial<AgentData>): FlowNode {
  const node = runtimeNode('builtin')
  return { ...node, data: { ...node.data, agent: { prompt: '', runtimeKind: 'builtin', ...selection } } }
}

describe('AgentInspector shared runtime catalog', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    setBotsSnapshotLocal({ bots: [] })
    mocks.useBuiltinModelCatalog.mockReturnValue({ providers: [provider] })
    mocks.detectExternalAgents.mockResolvedValue([])
  })

  it('saves and reloads either same-name chat source and can clear the selection', async () => {
    const onChange = vi.fn<(next: FlowNode) => void>()
    const inspector = (node: FlowNode) => (
      <LangContext.Provider value="zh">
        <AgentInspector node={node} slot="runtime" onChange={onChange} />
      </LangContext.Provider>
    )
    const { rerender } = render(inspector(builtinModelNode({})))
    const selector = await screen.findByRole('button', { name: '模型' })
    expect(selector).toHaveTextContent('跟随设置默认')
    fireEvent.click(selector)
    expect(screen.getByRole('option', { name: 'Gateway (Key 1) - shared:chat' })).toBeInTheDocument()
    expect(screen.queryByRole('option', { name: /embed-only/ })).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('option', { name: 'Gateway (Key 2) - shared:chat' }))
    const saved = onChange.mock.calls[0][0]
    expect(saved.data.agent).toMatchObject({ providerId: 'gateway:team', model: 'shared:chat', connectionId: 'second' })

    rerender(inspector(saved))
    expect(selector).toHaveTextContent('Gateway (Key 2) - shared:chat')
    fireEvent.click(selector)
    expect(screen.getByRole('option', { name: 'Gateway (Key 2) - shared:chat', selected: true })).toBeInTheDocument()
    fireEvent.click(screen.getByRole('option', { name: 'Gateway (Key 1) - shared:chat' }))
    const switched = onChange.mock.calls[1][0]
    expect(switched.data.agent).toMatchObject({ providerId: 'gateway:team', model: 'shared:chat', connectionId: 'first' })

    rerender(inspector(switched))
    fireEvent.click(selector)
    fireEvent.click(screen.getByRole('option', { name: '跟随设置默认' }))
    expect(onChange.mock.lastCall?.[0].data.agent).toMatchObject({ providerId: null, model: null, connectionId: null })
  })

  it('retains legacy and unavailable explicit bindings without selecting a different source', async () => {
    const onChange = vi.fn()
    const inspector = (selection: Partial<AgentData>) => (
      <LangContext.Provider value="zh">
        <AgentInspector node={builtinModelNode(selection)} slot="runtime" onChange={onChange} />
      </LangContext.Provider>
    )
    const selection = { providerId: provider.id, model: 'shared:chat' }
    const { rerender } = render(inspector(selection))
    const selector = await screen.findByRole('button', { name: '模型' })
    expect(selector).toHaveTextContent('Gateway - shared:chat')
    expect(selector).not.toHaveTextContent('不可用')

    mocks.useBuiltinModelCatalog.mockReturnValue({ providers: [{
      ...provider,
      connections: provider.connections?.map(source => ({ ...source, enabled: source.id !== 'second' })),
    }] })
    rerender(inspector({ ...selection, connectionId: 'second' }))
    expect(selector).toHaveTextContent('Gateway (Key 2) - shared:chat (不可用)')
    fireEvent.click(selector)
    expect(screen.getByRole('option', { name: 'Gateway (Key 1) - shared:chat', selected: false })).toBeInTheDocument()
    expect(screen.queryByRole('option', { name: /Key 2/ })).not.toBeInTheDocument()
    expect(onChange).not.toHaveBeenCalled()
  })

  it('surfaces external CLI discovery failure with retry and preserves an unavailable bound CLI', async () => {
    mocks.detectExternalAgents
      .mockRejectedValueOnce(new Error('CLI probe failed'))
      .mockResolvedValueOnce([
        { id: 'claude-code', name: 'Claude Code', available: true, models: [] },
      ])
    mocks.detectExternalAgentModels.mockResolvedValue({
      source: 'probed',
      models: [{ id: 'sonnet-4', label: 'Sonnet 4' }],
      reasoningOptions: [],
    })

    render(
      <LangContext.Provider value="zh">
        <AgentInspector
          node={runtimeNode('external', 'codex')}
          slot="runtime"
          onChange={vi.fn()}
        />
      </LangContext.Provider>,
    )

    // Discovery failure is shown explicitly with a retry button (not silently swallowed)
    expect(await screen.findByText('扫描失败，请重试')).toBeInTheDocument()
    const retryBtn = screen.getByRole('button', { name: '重试' })
    // Bound unavailable CLI stays visible instead of being dropped
    expect(screen.getByRole('radio', { name: /Codex · 当前不可用/ })).toBeInTheDocument()

    // Clicking Retry re-runs detection and populates detected external CLIs
    fireEvent.click(retryBtn)
    await waitFor(() => expect(mocks.detectExternalAgents).toHaveBeenCalledTimes(2))
    expect(await screen.findByRole('radio', { name: /Claude Code/ })).toBeInTheDocument()
  })
})
