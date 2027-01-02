import { StrictMode } from 'react'
import { selectEnvironmentView } from '../api/environmentView'
import { useExternalAgents } from './externalRuntimeCatalog'
import { onExternalAgentsUpdated } from '../api/externalCliSettings'
import { useBuiltinModelCatalog } from './builtinModelCatalog'
import { getSettingsCached, peekSettings, peekSettingsSnapshot } from '../api/settingsCache'
import { act, createEvent, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { AgentModelPicker, type AgentModelPickerProps } from './AgentModelPicker'
import { LAST_AGENT_RUNTIME_KEY } from './lastAgentRuntime'
import { useComposerMode } from './composer/persistentMode'
import type { AgentRuntimeConfig } from './types'
import type { ExternalAgentModels } from '../api/externalCliSettings'

const detectModels = vi.fn()
const detectAgents = vi.fn()
const { thinkingCapabilitiesForModel } = vi.hoisted(() => ({ thinkingCapabilitiesForModel: vi.fn() }))

vi.mock('../api/externalCliSettings', () => ({ onExternalAgentsUpdated: vi.fn(async () => () => {}) }))
vi.mock('./api', () => ({
  BUILTIN_AGENT_RUNTIME: { kind: 'builtin' },
  chatApi: {
    detectExternalAgents: (...args: unknown[]) => detectAgents(...args),
    detectExternalAgentModels: (...args: unknown[]) => detectModels(...args),
  },
}))
vi.mock('../api/tauri', () => ({
  api: { getSettings: () => Promise.resolve({ providers: [] }), thinkingCapabilitiesForModel },
}))
vi.mock('../api/settingsCache', () => ({
  peekSettings: vi.fn(() => null),
  peekSettingsSnapshot: vi.fn(() => null),
  subscribeSettingsSnapshot: () => () => {},
  getSettingsCached: vi.fn(async () => ({
    providers: [{ id: 'p1', name: 'Provider One', enabled: true, enabledModels: ['m1', 'm2'], availableModels: [] }],
    favoriteModels: [],
  })),
  subscribeSettings: () => () => {},
  setFavoriteModelsCached: vi.fn(),
}))
// 'no-brand-model' 代表认不出品牌的模型名。
vi.mock('../components/ModelIcon', () => ({ ModelIcon: () => null, hasModelIcon: (model: string) => model !== 'no-brand-model' }))

const runtime: AgentRuntimeConfig = {
  kind: 'external',
  externalAgentId: 'cursor',
  externalModel: 'default',
  externalReasoning: null,
}
const builtin: AgentRuntimeConfig = { kind: 'builtin', externalAgentId: null, externalModel: null, externalReasoning: null }

function renderPicker(props: Partial<AgentModelPickerProps> = {}) {
  const all: AgentModelPickerProps = {
    agentRuntime: builtin,
    providerId: 'p1',
    model: 'm1',
    thinkingLevel: null,
    onRuntimeChange: vi.fn(),
    onModelChange: vi.fn(),
    onExternalModelChange: vi.fn(),
    onThinkingLevelChange: vi.fn(),
    ...props,
  }
  const view = render(<AgentModelPicker {...all} />)
  return {
    ...view,
    props: all,
    rerenderWith: (next: Partial<AgentModelPickerProps>) => view.rerender(<AgentModelPicker {...all} {...next} />),
  }
}

// jsdom 没有 PointerEvent：用 MouseEvent 补上，滑杆拖动测试才能带 clientX。
if (typeof window.PointerEvent === 'undefined') {
  class PointerEventPolyfill extends MouseEvent {
    pointerId: number
    constructor(type: string, init: PointerEventInit = {}) {
      super(type, init)
      this.pointerId = init.pointerId ?? 0
    }
  }
  Object.defineProperty(window, 'PointerEvent', { value: PointerEventPolyfill, configurable: true })
}

const trigger = () => document.querySelector<HTMLButtonElement>('.kv-agent-picker > button')!
const openPicker = () => act(() => { fireEvent.click(trigger()) })
const panel = () => screen.getByRole('dialog')

beforeEach(() => {
  detectModels.mockReset()
  detectAgents.mockReset()
  detectAgents.mockResolvedValue([])
  thinkingCapabilitiesForModel.mockReset()
  thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'medium', 'high'], offMode: 'supported' })
})

describe('AgentModelPicker · external CLI models and effort', () => {
  it('shows a known CLI display name even before its first scan on the device', () => {
    const view = renderPicker({ readOnly: true, agentRuntime: { ...runtime, externalAgentId: 'antigravity' } })
    expect(trigger()).toHaveAccessibleName(/Antigravity CLI/)
    view.unmount()
  })

  it('keeps the device label and confirmed CLI name on return while a fresh scan is pending', async () => {
    const win = {}
    selectEnvironmentView('win', false, win)
    const props = { conversationId: 'saved-cli', agentRuntime: { ...runtime, externalModel: 'custom-model' } }
    detectAgents.mockResolvedValueOnce([{ id: 'cursor', name: 'Windows CLI', available: true }])
    detectModels.mockResolvedValue({ models: [{ id: 'custom-model', label: 'Friendly Model' }], source: 'probed', reasoningOptions: [] })
    const first = renderPicker(props)
    try {
      await waitFor(() => expect(trigger().getAttribute('aria-label') ?? trigger().title).toContain('Windows CLI'))
      first.unmount()
      selectEnvironmentView('mac', true, {})
      selectEnvironmentView('win', false, win)
      detectAgents.mockReturnValue(new Promise(() => {}))
      const back = renderPicker(props)
      expect(trigger().getAttribute('aria-label') ?? trigger().title).toContain('Windows CLI')
      back.unmount()
    } finally { selectEnvironmentView('', true) }
  })

  it('shows only Windows providers and uses its CLI model even if the client remembered a different one', async () => {
    selectEnvironmentView('win')
    localStorage.setItem(LAST_AGENT_RUNTIME_KEY + ':win', JSON.stringify({
      kind: 'external', externalAgentId: 'claude', externalModel: 'old-client',
    }))
    const settings = {
      providers: [{ id: 'p1', name: 'Windows Provider', enabledModels: ['windows-model'], availableModels: [] }],
      chat: { composerDefaults: { byAgent: { claude: { externalModel: 'windows-cli', externalReasoning: 'high' } } } },
    }
    vi.mocked(getSettingsCached).mockResolvedValueOnce(settings as never).mockResolvedValueOnce(settings as never)
    detectAgents.mockResolvedValue([{ id: 'claude', name: 'Windows CLI', available: true, models: [] }])
    const view = renderPicker({ deviceLabel: 'Windows PC', model: 'windows-model' })
    try {
      openPicker()
      await screen.findByText('Windows Provider')
      expect(panel()).not.toHaveTextContent('Provider One')
      fireEvent.click(await screen.findByRole('radio', { name: /Windows CLI/ }))
      await waitFor(() => expect(view.props.onRuntimeChange).toHaveBeenCalledWith(expect.objectContaining({
        externalAgentId: 'claude', externalModel: 'windows-cli', externalReasoning: 'high',
      })))
    } finally {
      view.unmount()
      localStorage.removeItem(LAST_AGENT_RUNTIME_KEY + ':win')
      selectEnvironmentView('', true)
    }
  })

  it('shares one machine scan and one update subscription across permission controls, picker and quick navigation', async () => {
    selectEnvironmentView('windows', false, {})
    const updates = vi.mocked(onExternalAgentsUpdated)
    const stop = vi.fn()
    updates.mockClear().mockResolvedValueOnce(stop)
    detectAgents.mockResolvedValue([{ id: 'codex', name: 'Windows CLI', available: true }])
    const controls = renderHook(({ id }) => useExternalAgents(id), { initialProps: { id: 'one' } })
    const picker = renderPicker({ conversationId: 'one' })
    try {
      await act(async () => {})
      controls.rerender({ id: 'two' })
      picker.rerenderWith({ conversationId: 'two' })
      await act(async () => {})
      expect(detectAgents).toHaveBeenCalledTimes(1)
      expect(updates).toHaveBeenCalledTimes(1)
      const publish = updates.mock.calls[0][0]
      act(() => publish([{ id: 'pi', name: 'Updated CLI', available: true }] as never))
      expect(controls.result.current.agents[0].id).toBe('pi')
      openPicker()
      expect(screen.getByRole('radio', { name: 'Updated CLI' })).toBeVisible()
      picker.unmount()
      expect(stop).not.toHaveBeenCalled()
      await act(async () => controls.result.current.retry())
      expect(detectAgents).toHaveBeenLastCalledWith(true, 'two')
      controls.unmount()
      await act(async () => {})
      expect(stop).toHaveBeenCalledOnce()
    } finally {
      controls.unmount()
      picker.unmount()
      selectEnvironmentView('', true)
    }
  })

  it('retains a newer host CLI scan when its old disk snapshot arrives last', async () => {
    let finish!: (value: unknown[]) => void
    detectAgents.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    renderPicker()
    openPicker()
    const publish = vi.mocked(onExternalAgentsUpdated).mock.calls.at(-1)![0]
    act(() => publish([{ id: 'claude', name: 'Fresh CLI', available: true, models: [] }] as never))
    await act(async () => finish([{ id: 'codex', name: 'Old CLI', available: true, models: [] }]))
    expect(screen.getByRole('radio', { name: /Fresh CLI/ })).toBeVisible()
    expect(screen.queryByRole('radio', { name: /Old CLI/ })).toBeNull()
  })

  it('offers a retry instead of a preview provider when the host cannot return settings', async () => {
    vi.mocked(getSettingsCached).mockRejectedValueOnce(new Error('offline'))
    renderPicker({ deviceLabel: 'Windows PC' })
    openPicker()
    const retry = await screen.findByRole('button', { name: /重试|Retry/ })
    expect(panel()).not.toHaveTextContent('Preview')
    fireEvent.click(retry)
    await waitFor(() => expect(panel()).toHaveTextContent('Provider One'))
  })

  it('opens a fresh CLI catalog without another probe and previews it only on the same connection', async () => {
    const session = {}
    const props: Partial<AgentModelPickerProps> = {
      agentRuntime: { kind: 'external', externalAgentId: 'antigravity' },
      draftProjectId: 'same',
    }
    selectEnvironmentView('win', false, session)
    detectModels.mockResolvedValue({ models: [{ id: 'atlas', label: 'Win Atlas' }], reasoningOptions: [], source: 'probed' })
    try {
      const first = renderPicker(props)
      await act(async () => {})
      openPicker()
      expect(panel()).toHaveTextContent('Win Atlas')
      await act(async () => {})
      expect(detectModels).toHaveBeenCalledTimes(1)
      first.unmount()
      detectModels.mockImplementation(() => new Promise(() => {}))
      selectEnvironmentView('mac', true, {})
      selectEnvironmentView('win', false, session)
      const back = renderPicker(props)
      openPicker()
      expect(panel()).toHaveTextContent('Win Atlas')
      // A warm preview is already in memory. Go directly to the host's final read.
      expect(detectModels.mock.calls.at(-1)?.[3]).toBeUndefined()
      back.unmount()
      selectEnvironmentView('win', false, {})
      const replaced = renderPicker(props)
      openPicker()
      expect(panel()).not.toHaveTextContent('Win Atlas')
      replaced.unmount()
    } finally {
      act(() => selectEnvironmentView('', true))
    }
  })

  it('shows the execution device and probes the draft project until a conversation owns the working directory', async () => {
    detectModels.mockResolvedValue({ models: [], reasoningOptions: [], source: 'probed' })
    const view = renderPicker({
      agentRuntime: { kind: 'external', externalAgentId: 'antigravity' },
      draftProjectId: 'project-win', deviceLabel: 'Windows PC',
    })
    expect(trigger()).toHaveAccessibleName(/Windows PC/)
    expect(trigger()).not.toHaveTextContent('Windows PC')
    await waitFor(() => expect(detectModels.mock.calls[0]?.[1]).toEqual({ projectId: 'project-win' }))
    openPicker()
    expect(within(panel()).getByTestId('agent-picker-device-emblem')).toHaveAccessibleName('Windows PC')
    view.rerenderWith({ conversationId: 'saved' })
    await waitFor(() => expect(detectModels.mock.calls.at(-1)?.[1]).toBe('saved'))
  })

  it('OpenCode exposes each model’s variants, supports Auto, and clears effort for models without variants', async () => {
    const onExternalModelChange = vi.fn()
    const selected: AgentRuntimeConfig = { kind: 'external', externalAgentId: 'opencode', externalModel: 'custom/reasoner', externalReasoning: 'low' }
    detectModels.mockResolvedValue({
      models: [{ id: 'custom/reasoner', label: 'custom/reasoner' }, { id: 'custom/plain', label: 'custom/plain' }],
      source: 'probed', reasoningOptions: [],
      reasoningByModel: {
        'custom/reasoner': [{ id: 'default', label: 'Default' }, { id: 'low', label: 'Low' }, { id: 'custom-budget', label: 'Custom budget' }],
        'custom/plain': [],
      },
    })
    const view = renderPicker({ agentRuntime: selected, onExternalModelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('Low'))
    openPicker()
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Custom budget' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('custom/reasoner', 'custom-budget')
    // 调强度不关闭弹层，方便继续设置。
    expect(panel()).toBeInTheDocument()
    view.rerenderWith({ agentRuntime: { ...selected, externalReasoning: 'custom-budget' } })
    // CLI 默认不占滑杆落点，也不再放「恢复默认」按钮。
    expect(screen.queryByRole('menuitemradio', { name: 'Default' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '恢复默认强度' })).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'custom/plain' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('custom/plain', null)
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    view.rerenderWith({ agentRuntime: { ...selected, externalModel: 'custom/plain', externalReasoning: null } })
    expect(trigger().querySelector('.chat-thinking-level-label')).toBeNull()
    openPicker()
    expect(screen.queryByRole('menuitemradio')).not.toBeInTheDocument()
  })

  it('Antigravity separates base models from per-model effort levels and migrates legacy suffixed selections', async () => {
    const onExternalModelChange = vi.fn()
    const antigravityCatalog: ExternalAgentModels = {
      models: [
        { id: 'gemini-4-neon', label: 'Gemini 4 Neon' },
        { id: 'gemini-4-carbon', label: 'Gemini 4 Carbon' },
        { id: 'gemini-pro-orchestrator-neon', label: 'Orchestrator (Neon)' },
      ],
      source: 'probed',
      currentModel: 'gemini-4-neon',
      currentReasoning: 'high',
      reasoningOptions: [
        { id: 'low', label: 'Low' },
        { id: 'medium', label: 'Medium' },
        { id: 'high', label: 'High' },
        { id: 'xhigh', label: 'Extra' },
      ],
      reasoningByModel: {
        'gemini-4-neon': [
          { id: 'low', label: 'Low' },
          { id: 'medium', label: 'Medium' },
          { id: 'high', label: 'High' },
          { id: 'xhigh', label: 'Extra' },
        ],
        'gemini-4-carbon': [
          { id: 'low', label: 'Low' },
          { id: 'medium', label: 'Medium' },
          { id: 'high', label: 'High' },
        ],
        'gemini-pro-orchestrator-neon': [],
      },
    }
    detectModels.mockResolvedValue(antigravityCatalog)
    const legacyRuntime: AgentRuntimeConfig = {
      kind: 'external',
      externalAgentId: 'antigravity',
      externalModel: 'gemini-4-neon-high',
      externalReasoning: null,
    }
    const view = renderPicker({ agentRuntime: legacyRuntime, onExternalModelChange })
    await waitFor(() => {
      expect(trigger()).toHaveTextContent('Gemini 4 Neon')
      expect(trigger()).toHaveTextContent('High')
    })
    expect(onExternalModelChange).not.toHaveBeenCalled()

    openPicker()
    // Adjusting effort on a legacy suffixed selection migrates to base model + effort.
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Extra' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gemini-4-neon', 'xhigh')

    // Switching from xhigh to Gemini 4 Carbon (max High) clamps to high.
    view.rerenderWith({
      agentRuntime: { ...legacyRuntime, externalModel: 'gemini-4-neon', externalReasoning: 'xhigh' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Gemini 4 Carbon' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gemini-4-carbon', 'high')

    // Switching to Orchestrator clears effort and hides the slider.
    view.rerenderWith({
      agentRuntime: { ...legacyRuntime, externalModel: 'gemini-4-carbon', externalReasoning: 'high' },
    })
    openPicker()
    expect(screen.queryByRole('menuitemradio', { name: 'Extra' })).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Orchestrator (Neon)' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gemini-pro-orchestrator-neon', null)
    view.rerenderWith({
      agentRuntime: { ...legacyRuntime, externalModel: 'gemini-pro-orchestrator-neon', externalReasoning: null },
    })
    expect(trigger()).toHaveTextContent('Orchestrator (Neon)')
    expect(trigger().querySelector('.chat-thinking-level-label')).toBeNull()
    openPicker()
    expect(screen.queryByRole('menuitemradio')).not.toBeInTheDocument()
  })

  it('换到还在探测的 CLI：弹层定高、底栏先占位，探测提示稍等才出现，不一闪而过', async () => {
    detectModels.mockImplementation(() => new Promise(() => {}))
    renderPicker({ agentRuntime: runtime })
    openPicker()
    expect(panel().style.height).not.toBe('')
    expect(panel().querySelector('.kv-effort__track.is-placeholder')).not.toBeNull()
    expect(screen.queryByText('正在探测模型…')).not.toBeInTheDocument()
    expect(await screen.findByText('正在探测模型…')).toBeInTheDocument()
  })

  it('shows saved models during refresh without restoring a stale selection or overwriting a user choice', async () => {
    const onExternalModelChange = vi.fn()
    let finish: (value: ExternalAgentModels) => void = () => {}
    detectModels.mockImplementation((_agent, _conversation, _force, onSnapshot) => {
      onSnapshot({ models: [{ id: 'saved', label: 'Saved' }], reasoningOptions: [], source: 'probed', currentModel: 'saved', refreshing: true })
      return new Promise<ExternalAgentModels>((resolve) => { finish = resolve })
    })
    renderPicker({ agentRuntime: runtime, onExternalModelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('Saved'))
    openPicker()
    expect(screen.queryByText('正在探测模型…')).not.toBeInTheDocument()
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
    expect(onExternalModelChange).not.toHaveBeenCalled()
    fireEvent.click(within(panel()).getByRole('button', { name: 'Saved' }))
    expect(onExternalModelChange).toHaveBeenCalledWith('saved', null)
    await act(async () => finish({ models: [{ id: 'new', label: 'New' }], reasoningOptions: [], reasoningByModel: {}, source: 'probed', currentModel: 'new' }))
    expect(onExternalModelChange).toHaveBeenCalledTimes(1)
  })

  it('discards both snapshot and refresh callbacks after unmount', async () => {
    const onExternalModelChange = vi.fn()
    let snapshot: (value: ExternalAgentModels) => void = () => {}
    let finish: (value: ExternalAgentModels) => void = () => {}
    detectModels.mockImplementation((_agent, _conversation, _force, onSnapshot) => {
      snapshot = onSnapshot
      return new Promise<ExternalAgentModels>((resolve) => { finish = resolve })
    })
    const view = renderPicker({ agentRuntime: runtime, onExternalModelChange })
    view.unmount()
    const result: ExternalAgentModels = { models: [{ id: 'late', label: 'Late' }], reasoningOptions: [], reasoningByModel: {}, source: 'probed', currentModel: 'late' }
    await act(async () => { snapshot({ ...result, refreshing: true }); finish(result) })
    expect(onExternalModelChange).not.toHaveBeenCalled()
  })

  it('clears the old catalog when changing conversations and ignores its late refresh', async () => {
    const onExternalModelChange = vi.fn()
    let finishOld: (value: ExternalAgentModels) => void = () => {}
    detectModels.mockImplementation((_agent, conversation, _force, onSnapshot) => {
      if (conversation === 'old') {
        onSnapshot({ models: [{ id: 'old', label: 'Old project' }], reasoningOptions: [], source: 'probed', currentModel: 'old', refreshing: true })
        return new Promise<ExternalAgentModels>((resolve) => { finishOld = resolve })
      }
      return new Promise<ExternalAgentModels>(() => {})
    })
    const view = renderPicker({ agentRuntime: runtime, conversationId: 'old', onExternalModelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('Old project'))
    view.rerenderWith({ conversationId: 'new' })
    openPicker()
    expect(screen.queryByText('Old project')).not.toBeInTheDocument()
    await act(async () => finishOld({ models: [{ id: 'late', label: 'Late' }], reasoningOptions: [], reasoningByModel: {}, source: 'probed', currentModel: 'late' }))
    expect(screen.queryByText('Late')).not.toBeInTheDocument()
    expect(onExternalModelChange).not.toHaveBeenCalled()
  })

  it('shows the selected model and effort before the new conversation catalog arrives', async () => {
    let snapshot!: (value: ExternalAgentModels) => void
    detectModels.mockImplementation((_agent, _conversation, _force, onSnapshot) => {
      snapshot = onSnapshot
      return new Promise<ExternalAgentModels>(() => {})
    })
    const view = renderPicker({ agentRuntime: runtime, conversationId: 'pending-old' })
    view.rerenderWith({
      agentRuntime: { ...runtime, externalAgentId: 'codex', externalModel: 'gpt-6.2-astra', externalReasoning: 'high' },
      conversationId: 'pending-explicit',
    })
    expect(trigger()).toHaveTextContent('GPT-6.2 Astra')
    expect(trigger()).toHaveAccessibleName(/思考等级：High/)
    expect(trigger().querySelector('.reasoning-shimmer-text')).toBeNull()
    act(() => snapshot({
      models: [{ id: 'gpt-6.2-astra', label: 'gpt-6.2-astra' }],
      reasoningOptions: [], reasoningByModel: {}, source: 'fallback', refreshing: true,
    }))
    expect(trigger()).toHaveTextContent('GPT-6.2 Astra')
    expect(trigger()).toHaveAccessibleName(/思考等级：High/)
  })

  it.each(['probed', 'fallback'] as const)('keeps the last Auto model and effort until the %s catalog arrives', async source => {
    const onExternalModelChange = vi.fn()
    const selected: AgentRuntimeConfig = { ...runtime, externalAgentId: 'codex' }
    const result: ExternalAgentModels = {
      models: [{ id: 'project-model', label: 'Project model' }],
      reasoningOptions: [{ id: 'custom-budget', label: 'Project budget' }],
      reasoningByModel: {}, source: 'probed', currentModel: 'project-model', currentReasoning: 'custom-budget',
    }
    detectModels.mockResolvedValueOnce(result)
    let finish!: (value: ExternalAgentModels) => void
    detectModels.mockImplementationOnce((_agent, _conversation, _force, onSnapshot) => {
      onSnapshot({ ...result, models: [], currentModel: null, currentReasoning: null, refreshing: true })
      return new Promise<ExternalAgentModels>((resolve) => { finish = resolve })
    })
    const conversationId = 'revisit-auto-' + source
    const view = renderPicker({ agentRuntime: selected, conversationId })
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/Project model.*Project budget/))
    view.unmount()

    const revisit = renderPicker({
      agentRuntime: selected, conversationId, readOnly: true, onExternalModelChange,
    })
    expect(trigger()).toHaveAccessibleName(/Project model.*Project budget/)
    expect(trigger()).toBeDisabled()
    expect(detectModels).toHaveBeenCalledTimes(1)
    openPicker()
    expect(screen.queryByRole('dialog')).toBeNull()

    revisit.rerenderWith({ readOnly: false })
    expect(trigger()).toHaveAccessibleName(/Project model.*Project budget/)
    expect(onExternalModelChange).not.toHaveBeenCalled()
    openPicker()
    expect(within(panel()).queryByRole('button', { name: 'Project model' })).toBeNull()

    await act(async () => finish({
      ...result, source, models: [{ id: 'new-model', label: 'New model' }],
      currentModel: 'new-model', currentReasoning: null,
    }))
    expect(trigger()).toHaveAccessibleName(/New model/)
    if (source === 'probed') expect(onExternalModelChange).toHaveBeenLastCalledWith('new-model', null, undefined, 'catalog')
    else expect(onExternalModelChange).not.toHaveBeenCalled()
  })

  it('cycles single-tier and multi-tier speed modes (Standard → Fast → Ultrafast → Standard) via the bolt button', async () => {
    const onExternalModelChange = vi.fn()
    detectModels.mockResolvedValue({
      models: [
        {
          id: 'gpt-6.2-sol',
          label: 'GPT-6.2-Sol',
          capabilities: {
            serviceTiers: [
              { id: 'priority', label: 'Fast', description: '2x speed, increased usage' },
              { id: 'ultrafast', label: 'Ultrafast', description: 'The fastest available responses' },
            ],
          },
        },
        {
          id: 'gpt-6.2-astra',
          label: 'GPT-6.2-Astra',
          capabilities: {
            serviceTiers: [{ id: 'priority', label: 'Fast', description: '2x speed, increased usage' }],
          },
        },
      ],
      reasoningOptions: [],
      source: 'probed',
    })
    const codex: AgentRuntimeConfig = { kind: 'external', externalAgentId: 'codex', externalModel: 'gpt-6.2-sol', externalReasoning: 'high' }
    const view = renderPicker({ agentRuntime: codex, onExternalModelChange, conversationId: 'fast-catalog' })
    await waitFor(() => expect(trigger()).toHaveTextContent('GPT-6.2-Sol'))
    openPicker()
    // 只有部分模型支持 Ultrafast 时，列表里标出轻双闪电提示。
    const solButton = within(panel()).getByRole('button', { name: 'GPT-6.2-Sol' })
    expect(solButton.querySelector('[data-icon="double-zap"]')).not.toBeNull()
    const astraButton = within(panel()).getByRole('button', { name: 'GPT-6.2-Astra' })
    expect(astraButton.querySelector('[data-icon="double-zap"]')).toBeNull()

    const fastBtn = await within(panel()).findByRole('button', { name: '快速模式' })
    expect(fastBtn).toHaveAttribute('aria-pressed', 'false')

    // 第 1 下：切到 Fast（单闪电）
    fireEvent.click(fastBtn)
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gpt-6.2-sol', undefined, 'priority')
    view.rerenderWith({ agentRuntime: { ...codex, externalServiceTier: 'priority' } })
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/快速模式/))
    expect(fastBtn).toHaveAttribute('aria-pressed', 'true')
    expect(fastBtn.querySelector('[data-icon="double-zap"]')).toBeNull()

    // 第 2 下：切到 Ultrafast（双闪电）
    fireEvent.click(fastBtn)
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gpt-6.2-sol', undefined, 'ultrafast')
    view.rerenderWith({ agentRuntime: { ...codex, externalServiceTier: 'ultrafast' } })
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/快速模式 · Ultrafast/))
    expect(fastBtn.querySelector('[data-icon="double-zap"]')).not.toBeNull()
    expect(trigger().querySelector('[data-icon="double-zap"]')).not.toBeNull()

    // 第 3 下：回到标准
    fireEvent.click(fastBtn)
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gpt-6.2-sol', undefined, null)

    view.unmount()
    renderPicker({
      agentRuntime: { ...codex, externalServiceTier: 'ultrafast' }, conversationId: 'fast-catalog', readOnly: true,
    })
    expect(trigger()).toHaveAccessibleName(/GPT-6\.2[- ]Sol.*Ultrafast/)
    expect(trigger().querySelector('[data-icon="double-zap"]')).not.toBeNull()
  })

  it('strips duplicate ACP model id suffixes in the list while keeping search bar clean and resetting search across agents', async () => {
    detectAgents.mockResolvedValue([
      { id: 'grok', name: 'Grok CLI', version: 'grok 1.0.92 (abc)', available: true, models: [] },
      { id: 'codex', name: 'Codex CLI', version: 'codex-cli 0.171.0', available: true, models: [] },
    ])
    detectModels.mockImplementation((agentId: unknown) => {
      if (agentId === 'grok') {
        return Promise.resolve({
          models: [
            { id: 'grok-4.7', label: 'Grok 4.7 (grok-4.7)' },
            { id: 'grok-4.7-build-fast', label: 'Grok 4.7 Fast (grok-4.7-build-fast)' },
          ],
          reasoningOptions: [
            { id: 'low', label: 'Low' },
            { id: 'medium', label: 'Medium' },
            { id: 'high', label: 'High' },
            { id: 'xhigh', label: 'Extra High' },
          ],
          currentModel: 'grok-4.7',
          currentReasoning: 'high',
          source: 'probed',
        })
      }
      return Promise.resolve({
        models: [{ id: 'gpt-6.2-sol', label: 'GPT-6.2-Sol' }],
        reasoningOptions: [],
        source: 'probed',
      })
    })
    const view = renderPicker({
      agentRuntime: { kind: 'external', externalAgentId: 'grok', externalModel: 'grok-4.7', externalReasoning: 'high' },
    })
    await waitFor(() => expect(trigger()).toHaveTextContent('Grok 4.7'))
    openPicker()
    // 搜索框上方不再额外显示代理标题栏。
    expect(within(panel()).queryByText('Grok CLI')).not.toBeInTheDocument()
    expect(within(panel()).getByRole('button', { name: 'Grok 4.7' })).toHaveAttribute('title', 'grok-4.7')
    expect(within(panel()).getByRole('button', { name: 'Grok 4.7 Fast' })).toHaveAttribute('title', 'grok-4.7-build-fast')

    const search = within(panel()).getByRole('textbox')
    fireEvent.change(search, { target: { value: 'fast' } })
    expect(within(panel()).queryByRole('button', { name: 'Grok 4.7' })).not.toBeInTheDocument()
    fireEvent.click(within(panel()).getByRole('button', { name: '清空搜索' }))
    expect(search).toHaveValue('')
    expect(within(panel()).getByRole('button', { name: 'Grok 4.7' })).toBeInTheDocument()

    // 切到其他代理时清空残留搜索词。
    fireEvent.change(search, { target: { value: 'grok' } })
    view.rerenderWith({
      agentRuntime: { kind: 'external', externalAgentId: 'codex', externalModel: 'gpt-6.2-sol', externalReasoning: null },
    })
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'GPT-6.2-Sol' })).toBeInTheDocument())
    expect(within(panel()).getByRole('textbox')).toHaveValue('')
  })

  it('Antigravity 保留档位名称，清除旧覆盖，切换变体时不携带 effort', async () => {
    const onExternalModelChange = vi.fn()
    detectModels.mockResolvedValue({
      models: [
        { id: 'gemini-3.8-flash-high', label: 'Gemini 3.8 Flash (High)' },
        { id: 'gemini-3.8-flash-low', label: 'Gemini 3.8 Flash (Low)' },
      ],
      reasoningOptions: [{ id: 'high', label: 'High' }, { id: 'low', label: 'Low' }],
      source: 'probed',
    })
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'antigravity', externalModel: 'gemini-3.8-flash-high', externalReasoning: 'low' }, onExternalModelChange })
    await waitFor(() => expect(onExternalModelChange).toHaveBeenCalledWith('gemini-3.8-flash-high', null, undefined, 'catalog'))
    expect(trigger()).toHaveTextContent('Gemini 3.8 Flash (High)')
    openPicker()
    expect(screen.queryByRole('menuitemradio')).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Gemini 3.8 Flash (Low)' }))
    expect(onExternalModelChange).toHaveBeenLastCalledWith('gemini-3.8-flash-low', null)
  })

  it('Antigravity 自动探测档位模型时不回填独立 effort', async () => {
    const onExternalModelChange = vi.fn()
    detectModels.mockResolvedValue({
      models: [{ id: 'gemini-3.8-flash-low', label: 'Gemini 3.8 Flash (Low)' }],
      reasoningOptions: [{ id: 'high', label: 'High' }],
      currentModel: 'gemini-3.8-flash-low', currentReasoning: 'high', source: 'probed',
    })
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'antigravity' }, onExternalModelChange })
    await waitFor(() => expect(onExternalModelChange).toHaveBeenCalledWith('gemini-3.8-flash-low', null, undefined, 'catalog'))
    expect(trigger().querySelector('.chat-thinking-level-label')).toBeNull()
  })

  it('探测失败降级时展示默认列表提示，重试以 force=true 重探', async () => {
    detectModels
      .mockResolvedValueOnce({ models: [{ id: 'default', label: 'Default' }], reasoningOptions: [], source: 'fallback', probeError: 'boom' })
      .mockResolvedValueOnce({ models: [{ id: 'gpt-5', label: 'gpt-5' }], reasoningOptions: [], source: 'probed' })
    renderPicker({ agentRuntime: runtime, conversationId: null })
    await waitFor(() => expect(detectModels).toHaveBeenCalledTimes(1))
    expect(detectModels.mock.calls[0][2]).toBeUndefined()
    await waitFor(() => expect(trigger()).toHaveTextContent('选择模型'))
    openPicker()
    expect(screen.getByText('刷新失败，保留当前列表')).toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('boom')
    act(() => { fireEvent.click(screen.getByText('重试')) })
    await waitFor(() => expect(detectModels).toHaveBeenCalledTimes(2))
    expect(detectModels.mock.calls[1][2]).toBe(true)
    await waitFor(() => expect(screen.queryByText('boom')).not.toBeInTheDocument())
  })

  it('probed 结果不显示降级提示', async () => {
    detectModels.mockResolvedValue({ models: [{ id: 'gpt-5', label: 'gpt-5' }], reasoningOptions: [], source: 'probed' })
    renderPicker({ agentRuntime: runtime, conversationId: null })
    await waitFor(() => expect(detectModels).toHaveBeenCalledTimes(1))
    openPicker()
    expect(screen.queryByText('刷新失败，保留当前列表')).not.toBeInTheDocument()
    expect(await screen.findByText('gpt-5')).toBeInTheDocument()
  })

  it('探测到 CLI 当前模型/推理时自动同步（未显式选择）', async () => {
    const onExternalModelChange = vi.fn()
    detectModels.mockResolvedValue({
      models: [{ id: 'default', label: 'Default' }, { id: 'grok-4.5', label: 'Grok 4.5' }],
      reasoningOptions: [{ id: 'default', label: 'Default' }, { id: 'high', label: 'High' }],
      source: 'probed', currentModel: 'grok-4.5', currentReasoning: 'high',
    })
    renderPicker({ agentRuntime: runtime, onExternalModelChange })
    await waitFor(() => expect(onExternalModelChange).toHaveBeenCalledWith('grok-4.5', 'high', undefined, 'catalog'))
    openPicker()
    expect(screen.getByRole('button', { name: 'Grok 4.5' })).toHaveAttribute('aria-current', 'true')
  })

  it('用户已显式选择模型时不被当前配置覆盖', async () => {
    const onExternalModelChange = vi.fn()
    detectModels.mockResolvedValue({
      models: [{ id: 'gpt-5', label: 'gpt-5' }], reasoningOptions: [], source: 'probed',
      currentModel: 'gpt-5.6-sol', currentReasoning: 'high',
    })
    renderPicker({ agentRuntime: { ...runtime, externalModel: 'gpt-5' }, onExternalModelChange })
    await waitFor(() => expect(detectModels).toHaveBeenCalled())
    await waitFor(() => expect(trigger()).toHaveTextContent('gpt-5'))
    expect(onExternalModelChange).not.toHaveBeenCalled()
  })

  it('dsh 的 off 是真档位：胶囊显示 Off，弹层里保留 Off', async () => {
    detectModels.mockResolvedValue({
      models: [{ id: 'default', label: 'Default' }, { id: 'deepseek-v4-flash', label: 'DeepSeek-V4-Flash' }],
      reasoningOptions: [{ id: 'default', label: 'Default' }, { id: 'off', label: 'Off' }, { id: 'high', label: 'High' }, { id: 'max', label: 'Max' }],
      source: 'probed', currentModel: 'deepseek-v4-flash', currentReasoning: 'off',
    })
    renderPicker({ agentRuntime: runtime })
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/思考等级：Off/))
    openPicker()
    expect(screen.getByRole('menuitemradio', { name: 'Off' })).toBeInTheDocument()
    expect(trigger()).not.toHaveAccessibleName(/思考等级：自动/)
  })

  it('ACP 只报 on/off 开关时不显示思考档位', async () => {
    detectModels.mockResolvedValue({
      models: [{ id: 'default', label: 'Default' }],
      reasoningOptions: [{ id: 'on', label: 'On' }, { id: 'off', label: 'Off' }],
      source: 'probed', currentModel: null, currentReasoning: 'off',
    })
    renderPicker({ agentRuntime: runtime })
    await waitFor(() => expect(trigger()).toHaveTextContent('选择模型'))
    expect(trigger()).not.toHaveAccessibleName(/思考等级/)
    openPicker()
    expect(screen.queryByRole('menuitemradio')).not.toBeInTheDocument()
  })

  it('有 CLI 当前模型/推理时胶囊显示真实名字而不是 Auto', async () => {
    detectModels.mockResolvedValue({
      models: [{ id: 'default', label: 'Default' }, { id: 'deepseek-v4-flash', label: 'DeepSeek-V4-Flash' }],
      reasoningOptions: [{ id: 'default', label: 'Default' }, { id: 'off', label: 'Off' }, { id: 'high', label: 'High' }, { id: 'max', label: 'Max' }],
      source: 'probed', currentModel: 'deepseek-v4-flash', currentReasoning: 'high',
    })
    renderPicker({ agentRuntime: runtime })
    await waitFor(() => expect(trigger()).toHaveTextContent('DeepSeek-V4-Flash'))
    expect(trigger()).toHaveAccessibleName(/思考等级：High/)
    expect(trigger()).not.toHaveTextContent('自动')
  })

  it('Codex effort 营销文案只保留档位名', async () => {
    detectModels.mockResolvedValue({
      models: [{ id: 'default', label: 'Default' }, { id: 'gpt-5.6-sol', label: 'GPT-5.6-Sol' }],
      reasoningOptions: [
        { id: 'high', label: 'high — Greater reasoning depth for complex problems' },
        { id: 'ultra', label: 'ultra — Maximum reasoning with automatic task delegation' },
      ],
      source: 'probed', currentModel: 'gpt-5.6-sol', currentReasoning: 'high',
    })
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'codex', externalReasoning: 'high' } })
    // CLI 报的小写 id 按内置写法统一大小写。
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/思考等级：High/))
    expect(trigger()).not.toHaveTextContent('Greater')
    openPicker()
    expect(screen.getByRole('menuitemradio', { name: 'Ultra' })).toBeInTheDocument()
    expect(screen.queryByText(/Greater reasoning/)).not.toBeInTheDocument()
    expect(screen.queryByText(/automatic task delegation/)).not.toBeInTheDocument()
  })

  it('无当前模型时提示选择模型并显示空目录', async () => {
    detectModels.mockResolvedValue({
      models: [], reasoningOptions: [], source: 'probed', currentModel: null, currentReasoning: null,
    })
    renderPicker({ agentRuntime: runtime })
    await waitFor(() => expect(trigger()).toHaveTextContent('选择模型'))
    openPicker()
    expect(await screen.findByText('该 CLI 未上报可用模型')).toBeInTheDocument()
  })

  it('切换 agent 时旧 CLI 的 currentModel 立即失效（不残留在胶囊上）', async () => {
    detectModels.mockImplementation((agentId: unknown) => {
      if (agentId === 'cursor') {
        return Promise.resolve({
          models: [{ id: 'default', label: 'Default' }, { id: 'grok-4.5', label: 'Grok 4.5' }],
          reasoningOptions: [], source: 'probed', currentModel: 'grok-4.5', currentReasoning: null,
        })
      }
      return new Promise(() => {})
    })
    const view = renderPicker({ agentRuntime: runtime })
    await waitFor(() => expect(trigger()).toHaveTextContent('Grok 4.5'))
    view.rerenderWith({ agentRuntime: { ...runtime, externalAgentId: 'claude', externalModel: 'default' } })
    await waitFor(() => expect(trigger()).toHaveTextContent('获取中…'))
    expect(trigger()).not.toHaveTextContent('Grok 4.5')
  })
})

describe('AgentModelPicker · 切换代理', () => {
  beforeEach(() => {
    detectModels.mockReturnValue(new Promise(() => {}))
    detectAgents.mockResolvedValue([
      { id: 'opencode', name: 'OpenCode', available: true, models: [{ id: 'default', label: 'Default' }] },
      { id: 'claude', name: 'Claude Code', available: true, models: [{ id: 'default', label: 'Default' }] },
    ])
  })

  it('locked 时非当前项置灰且不可切换', async () => {
    const onRuntimeChange = vi.fn()
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'opencode' }, onRuntimeChange, conversationId: 'c1', locked: true })
    await waitFor(() => expect(detectAgents).toHaveBeenCalled())
    openPicker()
    expect(await screen.findByRole('radio', { name: /OpenCode/ })).not.toBeDisabled()
    expect(screen.getByText('已绑定')).toHaveAttribute('title', '当前会话已绑定代理')
    expect(screen.getByRole('radio', { name: 'Kivio Agent' })).toBeDisabled()
    expect(screen.getByRole('radio', { name: 'Kivio Chat' })).toBeDisabled()
    act(() => { fireEvent.click(screen.getByRole('radio', { name: 'Kivio Agent' })) })
    expect(onRuntimeChange).not.toHaveBeenCalled()
    expect(screen.getByRole('radio', { name: /Claude Code/ })).toBeDisabled()
  })

  it('当前轮运行时暂缓切换，结束后可在同一对话选择其他代理', async () => {
    const onRuntimeChange = vi.fn()
    const view = renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'opencode' }, onRuntimeChange, conversationId: 'c1', busy: true })
    openPicker()
    const claude = await screen.findByRole('radio', { name: /Claude Code/ })
    expect(claude).toBeDisabled()
    expect(screen.queryByText('已绑定')).not.toBeInTheDocument()
    detectModels.mockResolvedValue({ models: [{ id: 'claude-opus-5-5' }], source: 'probed', initialModel: 'claude-opus-5-5' })
    view.rerenderWith({ busy: false })
    act(() => { fireEvent.click(claude) })
    await waitFor(() => expect(onRuntimeChange).toHaveBeenCalledWith(expect.objectContaining({ externalAgentId: 'claude', externalModel: 'claude-opus-5-5' })))
  })

  it('ignores a first-use catalog that arrives after switching conversations', async () => {
    const onRuntimeChange = vi.fn()
    const view = renderPicker({ onRuntimeChange, conversationId: 'first' })
    let resolve!: (catalog: Partial<ExternalAgentModels>) => void
    detectModels.mockImplementation(() => new Promise(done => { resolve = done }))
    openPicker()
    fireEvent.click(await screen.findByRole('radio', { name: /Claude Code/ }))
    expect(detectModels).toHaveBeenCalledWith('claude', 'first')
    view.rerenderWith({ conversationId: 'second' })
    await act(async () => resolve({ source: 'probed', initialModel: 'claude-opus-5-5' }))
    expect(onRuntimeChange).not.toHaveBeenCalled()
  })

  it('再点当前外部代理不把模型和思考重置成 default', async () => {
    const onRuntimeChange = vi.fn()
    renderPicker({
      agentRuntime: { kind: 'external', externalAgentId: 'claude', externalModel: 'claude-opus-5', externalReasoning: 'high' },
      onRuntimeChange, conversationId: 'c1',
    })
    openPicker()
    const claude = await screen.findByRole('radio', { name: /Claude Code/ })
    act(() => { fireEvent.click(claude) })
    expect(onRuntimeChange).not.toHaveBeenCalled()
  })

  it('切到 Claude Code 时带回该代理上次的模型和思考档，弹层保持打开以便继续选模型', async () => {
    window.localStorage.setItem(LAST_AGENT_RUNTIME_KEY, JSON.stringify({
      kind: 'external',
      externalAgentId: 'dsh',
      externalModel: 'deepseek-v4-flash',
      byAgent: { claude: { externalModel: 'claude-opus-5', externalReasoning: 'high' } },
    }))
    const onRuntimeChange = vi.fn()
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'opencode' }, onRuntimeChange, conversationId: null })
    openPicker()
    const claude = await screen.findByRole('radio', { name: /Claude Code/ })
    act(() => { fireEvent.click(claude) })
    await waitFor(() => expect(onRuntimeChange).toHaveBeenCalledWith({
      kind: 'external',
      externalAgentId: 'claude',
      externalModel: 'claude-opus-5',
      externalReasoning: 'high',
      externalSandbox: null,
      externalAgentPreset: null,
    }))
    expect(panel()).toBeInTheDocument()
    window.localStorage.removeItem(LAST_AGENT_RUNTIME_KEY)
  })

  it('未 locked 时切换项可用', async () => {
    const onRuntimeChange = vi.fn()
    renderPicker({ agentRuntime: { ...runtime, externalAgentId: 'opencode' }, onRuntimeChange, conversationId: 'c1' })
    openPicker()
    expect(screen.queryByText('已绑定')).not.toBeInTheDocument()
    expect(screen.getByRole('radio', { name: 'Kivio Agent' })).not.toBeDisabled()
    act(() => { fireEvent.click(screen.getByRole('radio', { name: 'Kivio Agent' })) })
    expect(onRuntimeChange).toHaveBeenCalledWith(expect.objectContaining({ kind: 'builtin' }))
  })

  it('keeps visited agent catalogs and avoids flashing a blank pane or placeholder on repeat switches', async () => {
    detectModels.mockImplementation((agentId: string) => {
      if (agentId === 'antigravity') {
        return Promise.resolve({
          models: [{ id: 'gemini-4-neon', label: 'Gemini 4 Neon' }],
          currentModel: 'gemini-4-neon',
          currentReasoning: 'high',
          reasoningOptions: [{ id: 'low', label: 'Low' }, { id: 'high', label: 'High' }],
          reasoningByModel: { 'gemini-4-neon': [{ id: 'low', label: 'Low' }, { id: 'high', label: 'High' }] },
          source: 'probed',
        })
      }
      return Promise.resolve({
        models: [{ id: 'claude-opus-5-5', label: 'Claude Opus 5.5' }],
        currentModel: 'claude-opus-5-5',
        currentReasoning: 'high',
        reasoningOptions: [{ id: 'high', label: 'High' }],
        reasoningByModel: { 'claude-opus-5-5': [{ id: 'high', label: 'High' }] },
        source: 'probed',
      })
    })
    const view = renderPicker({
      agentRuntime: { kind: 'external', externalAgentId: 'antigravity', externalModel: 'gemini-4-neon', externalReasoning: 'high' },
      conversationId: 'c1',
    })
    await waitFor(() => expect(trigger()).toHaveTextContent('Gemini 4 Neon'))
    openPicker()
    expect(within(panel()).getByRole('button', { name: 'Gemini 4 Neon' })).toBeInTheDocument()

    // Switch to Claude and let it resolve.
    view.rerenderWith({
      agentRuntime: { kind: 'external', externalAgentId: 'claude', externalModel: 'claude-opus-5-5', externalReasoning: 'high' },
      conversationId: 'c1',
    })
    await waitFor(() => expect(within(panel()).getByRole('button', { name: 'Claude Opus 5.5' })).toBeInTheDocument())

    // Switch back to Antigravity while its background refresh is still pending:
    // models and effort slider must stay visible immediately with no blank/placeholder flash.
    detectModels.mockImplementationOnce(() => new Promise(() => {}))
    view.rerenderWith({
      agentRuntime: { kind: 'external', externalAgentId: 'antigravity', externalModel: 'gemini-4-neon', externalReasoning: 'high' },
      conversationId: 'c1',
    })
    expect(within(panel()).getByRole('button', { name: 'Gemini 4 Neon' })).toBeInTheDocument()
    expect(panel().querySelector('.kv-effort__track.is-placeholder')).toBeNull()
  })
})

describe('AgentModelPicker · built-in models and thinking level', () => {
  it('reads the efforts of the displayed provider default without rewriting the pending model', async () => {
    const five = ['low', 'medium', 'high', 'xhigh', 'max']
    thinkingCapabilitiesForModel.mockImplementation(async (id: string) => ({
      levels: id === 'm1' ? five : ['low', 'high', 'max'], offMode: 'unsupported',
    }))
    const save = vi.fn()
    const view = renderPicker({ model: '', thinkingLevel: 'off', onThinkingLevelChange: save })
    await waitFor(() => expect(trigger()).toHaveTextContent('m1'))
    openPicker()
    expect(thinkingCapabilitiesForModel).toHaveBeenCalledWith('m1', 'p1')
    await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'XHigh' })).toBeEnabled())
    expect(screen.getByRole('menuitemradio', { name: 'Max' })).toBeEnabled()
    expect(save).not.toHaveBeenCalled()
    view.rerenderWith({ model: 'm2', thinkingLevel: 'max' })
    await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'Max' })).toBeChecked())
    expect(screen.queryByRole('menuitemradio', { name: 'XHigh' })).toBeNull()
    expect(screen.queryByRole('menuitemradio', { name: 'Medium' })).toBeNull()
    expect(save).not.toHaveBeenCalled()
  })

  it('previews a verified project label only on the same host session before settings arrive', async () => {
    const win = {}
    selectEnvironmentView('win', false, win)
    const props = { agentRuntime: builtin, draftProjectId: 'repo', deviceLabel: 'Windows' }
    const first = renderPicker(props)
    try {
      await waitFor(() => expect(trigger()).toHaveAccessibleName(/Provider One.*m1/))
      first.unmount()
      selectEnvironmentView('mac', true, {})
      selectEnvironmentView('win', false, win)
      vi.mocked(getSettingsCached).mockReturnValueOnce(new Promise(() => {}))
      const back = renderPicker({ ...props, model: '', providerId: '' })
      expect(trigger()).toHaveAccessibleName(/Provider One.*m1/)
      openPicker()
      expect(screen.queryByRole('button', { name: 'm1' })).toBeNull()
      back.unmount()
      selectEnvironmentView('win', false, {})
      const other = renderPicker({ ...props, model: '', providerId: '' })
      expect(trigger()).not.toHaveAccessibleName(/Provider One.*m1/)
      other.unmount()
    } finally { selectEnvironmentView('', true) }
  })

  it('uses the current host settings on the first render without another async lookup', () => {
    const cached = {
      providers: [{ id: 'win', name: 'Windows', enabled: true, enabledModels: ['m1'], availableModels: [] }],
      favoriteModels: ['win:m1'],
    } as unknown as NonNullable<ReturnType<typeof peekSettings>>
    vi.mocked(peekSettings).mockReturnValue(cached)
    vi.mocked(getSettingsCached).mockClear()
    const states: string[] = []
    const view = renderHook(() => {
      const catalog = useBuiltinModelCatalog('win')
      states.push(catalog.status)
      return catalog
    })
    try {
      expect(new Set(states)).toEqual(new Set(['ready']))
      expect(view.result.current.currentProvider?.name).toBe('Windows')
      expect(view.result.current.favoriteEntries[0]?.model).toBe('m1')
      expect(getSettingsCached).not.toHaveBeenCalled()
    } finally {
      view.unmount()
      vi.mocked(peekSettings).mockReturnValue(null)
    }
  })

  it.each([
    { model: 'adjustable', levels: ['low', 'high'], expected: 'High' },
    { model: 'nonadjustable', levels: [], expected: null },
  ])('remembers the default effort presentation for $model across replay', async ({ model, levels, expected }) => {
    thinkingCapabilitiesForModel.mockResolvedValueOnce({ levels, offMode: 'unsupported' })
    const effort = () => trigger().querySelector('.chat-thinking-level-label')?.textContent ?? null
    let view!: ReturnType<typeof renderPicker>
    const conversationId = 'builtin-' + model
    await act(async () => { view = renderPicker({ model, conversationId }) })
    expect(effort()).toBe(expected)
    view.unmount()

    thinkingCapabilitiesForModel.mockReturnValueOnce(new Promise(() => {}))
    const revisit = renderPicker({ model, conversationId, readOnly: true })
    expect(effort()).toBe(expected)
    revisit.rerenderWith({ readOnly: false })
    expect(effort()).toBe(expected)
  })

  it('shares pending capability reads but never uses an older visit to rewrite the new selection', async () => {
    const changed = vi.fn()
    let resolve!: (value: unknown) => void
    thinkingCapabilitiesForModel.mockImplementationOnce(() => new Promise(done => { resolve = done }))
    const first = renderPicker({ model: 'returning' })
    first.unmount()
    const view = renderPicker({ model: 'returning', onThinkingLevelChange: changed })
    expect(thinkingCapabilitiesForModel).toHaveBeenCalledTimes(1)
    await act(async () => resolve({ levels: ['high'], offMode: 'supported' }))
    thinkingCapabilitiesForModel.mockReturnValueOnce(new Promise(() => {}))
    await act(async () => view.rerenderWith({ model: 'other' }))
    thinkingCapabilitiesForModel.mockReturnValueOnce(new Promise(() => {}))
    await act(async () => view.rerenderWith({ model: 'returning', thinkingLevel: 'xhigh' }))
    expect(changed).not.toHaveBeenCalled()
    expect(trigger()).toHaveTextContent('XHigh')
  })

  it('drops remembered model capabilities when a connection to the same device is replaced', async () => {
    selectEnvironmentView('win', false, {})
    thinkingCapabilitiesForModel.mockResolvedValueOnce({ levels: ['high'], offMode: 'unsupported' })
    const view = renderPicker({ conversationId: 'same-id' })
    try {
      await waitFor(() => expect(trigger()).toHaveTextContent('High'))
      thinkingCapabilitiesForModel.mockReturnValueOnce(new Promise(() => {}))
      act(() => selectEnvironmentView('win', false, {}))
      expect(trigger()).not.toHaveTextContent('High')
      expect(thinkingCapabilitiesForModel).toHaveBeenCalledTimes(2)
      expect(view.props.onThinkingLevelChange).not.toHaveBeenCalled()
    } finally {
      view.unmount()
      selectEnvironmentView('', true)
    }
  })

  it('keeps the selected built-in effort visible during replay and normalizes after verification', async () => {
    const onThinkingLevelChange = vi.fn()
    const view = renderPicker({ thinkingLevel: 'xhigh', readOnly: true, onThinkingLevelChange })
    expect(trigger()).toHaveTextContent('XHigh')
    expect(trigger()).toBeDisabled()
    expect(thinkingCapabilitiesForModel).not.toHaveBeenCalled()
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
    view.rerenderWith({ readOnly: false })
    await waitFor(() => expect(onThinkingLevelChange).toHaveBeenCalledWith('high'))
    expect(trigger()).toHaveTextContent('High')
  })

  it('lists provider models in the panel and closes after picking one', async () => {
    const onModelChange = vi.fn()
    renderPicker({ onModelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    expect(trigger()).toHaveTextContent('m1')
    openPicker()
    expect(within(panel()).getByRole('group', { name: 'Provider One' })).toBeInTheDocument()
    fireEvent.click(within(panel()).getByRole('button', { name: 'm2' }))
    expect(onModelChange).toHaveBeenCalledWith('p1', 'm2')
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })

  it('hides the effort control without writing a stale choice when capabilities are empty', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: [], offMode: 'unsupported' })
    const onThinkingLevelChange = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'high', model: 'no-levels', onThinkingLevelChange }) })
    expect(trigger().querySelector('.chat-thinking-level-label')).toBeNull()
    openPicker()
    expect(screen.queryByRole('menuitemradio')).not.toBeInTheDocument()
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
  })

  it('explains the unavailable Persistent button and keeps the underlying effort accessible', async () => {
    const persistent = { active: false, selected: false, running: false, toggle: vi.fn(), onSent: vi.fn() }
    const { rerenderWith } = renderPicker({
      thinkingLevel: 'high', persistent: { ...persistent, restriction: 'chatPersistentPlan' },
    })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const toggle = screen.getByRole('button', { name: '切换持续模式' })
    expect(toggle).toBeDisabled()
    expect(toggle.getAttribute('aria-description')).toContain('切换到执行模式')
    fireEvent.click(toggle)
    expect(persistent.toggle).not.toHaveBeenCalled()
    expect(screen.getByRole('menuitemradio', { name: 'High' })).toBeEnabled()
    rerenderWith({ persistent, busy: true })
    expect(toggle.getAttribute('aria-description')).toContain('本轮结束')
    rerenderWith({ persistent, busy: false })
    expect(toggle).toBeEnabled()
  })

  it('switches to Persistent at the track endpoint without writing a new provider effort', async () => {
    const persistent = { active: false, selected: false, running: false, toggle: vi.fn(), onSent: vi.fn() }
    const { props, rerenderWith } = renderPicker({ thinkingLevel: 'high', persistent })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const toggle = screen.getByRole('button', { name: '切换持续模式' })
    expect(toggle).toHaveAttribute('aria-pressed', 'false')
    fireEvent.click(toggle)
    expect(persistent.toggle).toHaveBeenCalledOnce()
    rerenderWith({ persistent: { ...persistent, active: true, selected: true } })
    expect(trigger()).toHaveTextContent('Persistent')
    expect(toggle).toHaveAttribute('aria-pressed', 'true')
    expect(within(panel()).getByRole('menuitemradio', { name: 'High' })).toHaveAttribute('aria-checked', 'false')
    expect(panel().querySelector('.kv-effort__knob')).not.toBeNull()
    fireEvent.click(toggle)
    expect(persistent.toggle).toHaveBeenCalledTimes(2)
    rerenderWith({ persistent })
    expect(screen.getByRole('menuitemradio', { name: 'High' })).toHaveAttribute('aria-checked', 'true')
    expect(trigger()).toHaveTextContent('High')
    expect(props.onThinkingLevelChange).not.toHaveBeenCalled()
    rerenderWith({ persistent: { ...persistent, active: true, running: true } })
    expect(toggle).toBeDisabled()
    expect(panel().querySelector('.kv-effort__continuous .kv-effort__progress')).not.toBeNull()
    expect(panel().querySelector('.kv-effort__knob .kv-persistent-mark__orbit')).not.toBeNull()
    rerenderWith({ persistent })
    expect(panel().querySelector('.kv-effort__knob .kv-persistent-mark')).toBeNull()
    expect(screen.getByRole('menuitemradio', { name: 'High' })).toHaveAttribute('aria-checked', 'true')
    rerenderWith({ agentRuntime: { kind: 'chat' } })
    expect(trigger()).not.toHaveTextContent('Persistent')
    expect(screen.queryByRole('button', { name: '切换持续模式' })).toBeNull()
  })

  it('leaves the gap before Persistent inert but allows dragging across it on short effort lists', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high'], offMode: 'unsupported' })
    const persistent = { active: false, selected: false, running: false, toggle: vi.fn(), onSent: vi.fn() }
    const { props, rerenderWith } = renderPicker({ thinkingLevel: 'high', persistent })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    const toggle = screen.getByRole('button', { name: '切换持续模式' })
    const knob = track.querySelector('.kv-effort__knob')
    // 254px axis with 12px insets: High at 196, then a gap, then ∞ at 242.
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 254, 30))
    const pressGap = (clientX: number) => {
      fireEvent.pointerDown(track, { button: 0, clientX, pointerId: 3 })
      fireEvent.pointerUp(track, { clientX, pointerId: 3 })
      expect(persistent.toggle).not.toHaveBeenCalled()
      expect(props.onThinkingLevelChange).not.toHaveBeenCalled()
    }
    pressGap(225)
    fireEvent.pointerDown(track, { button: 0, clientX: 196, pointerId: 3 })
    fireEvent.pointerMove(track, { clientX: 225, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('High')
    fireEvent.pointerMove(track, { clientX: 235, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('Persistent')
    expect(persistent.toggle).not.toHaveBeenCalled()
    fireEvent.pointerUp(track, { clientX: 235, pointerId: 3 })
    expect(persistent.toggle).toHaveBeenCalledOnce()
    persistent.toggle.mockClear()
    rerenderWith({ persistent: { ...persistent, active: true, selected: true } })
    pressGap(212)
    fireEvent.pointerDown(toggle, { button: 0, clientX: 242, pointerId: 3 })
    fireEvent.pointerMove(track, { clientX: 217, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('Persistent')
    fireEvent.pointerUp(track, { clientX: 196, pointerId: 3 })
    expect(persistent.toggle).toHaveBeenCalledOnce()
    expect(props.onThinkingLevelChange).not.toHaveBeenCalled()
    expect(track.querySelector('.kv-effort__knob')).toBe(knob)
  })

  it('drags across Max and Persistent in either direction on one rail, committing only on release', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high', 'max'], offMode: 'supported' })
    const save = vi.fn()
    const toggleMode = vi.fn()
    function Picker() {
      const { persistent } = useComposerMode('persistent-grip', undefined, true, false)
      if (!persistent) throw new Error('Expected a built-in picker')
      return <AgentModelPicker agentRuntime={builtin} providerId="p1" model="persistent-grip"
        thinkingLevel="max" onThinkingLevelChange={save} onRuntimeChange={vi.fn()}
        onModelChange={vi.fn()} onExternalModelChange={vi.fn()} persistent={{
          ...persistent,
          toggle: () => { toggleMode(); persistent.toggle() },
        }} />
    }
    render(<Picker />)
    await waitFor(() => expect(trigger()).toHaveTextContent('Max'))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    const knob = track.querySelector('.kv-effort__knob')
    const toggle = screen.getByRole('button', { name: '切换持续模式' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 424, 30))
    const move = (clientX: number, expected: string) => {
      fireEvent.pointerMove(track, { pointerId: 8, clientX })
      expect(track.previousElementSibling).toHaveTextContent(expected)
      expect(track.querySelector('.kv-effort__knob')).toBe(knob)
    }
    fireEvent.pointerDown(track, { button: 0, clientX: 312, pointerId: 8 })
    move(370, 'Max')
    move(398, 'Persistent')
    move(370, 'Persistent')
    expect(toggleMode).not.toHaveBeenCalled()
    fireEvent.pointerUp(track, { clientX: 370, pointerId: 8 })
    expect(toggleMode).toHaveBeenCalledTimes(1)
    expect(toggle).toHaveAttribute('aria-pressed', 'true')
    expect(track.querySelector('.kv-effort__knob')).toBe(knob)
    expect(track.querySelector<HTMLElement>('.kv-effort__progress')!.style.getPropertyValue('--kv-effort-ratio')).toBe(String(358 / 400))
    expect(save).not.toHaveBeenCalled()
    fireEvent.pointerDown(toggle, { button: 0, clientX: 412, pointerId: 8 })
    move(367, 'Persistent')
    move(326, 'Max')
    move(412, 'Persistent')
    fireEvent.pointerUp(track, { clientX: 412, pointerId: 8 })
    expect(toggleMode).toHaveBeenCalledTimes(1)
    fireEvent.pointerDown(toggle, { button: 0, clientX: 412, pointerId: 8 })
    move(210, 'High')
    fireEvent.pointerCancel(track, { pointerId: 8 })
    expect(track.previousElementSibling).toHaveTextContent('Persistent')
    expect(toggleMode).toHaveBeenCalledTimes(1)
    fireEvent.pointerDown(toggle, { button: 0, clientX: 412, pointerId: 8 })
    move(310, 'Max')
    move(210, 'High')
    expect(save).not.toHaveBeenCalled()
    fireEvent.pointerUp(track, { clientX: 210, pointerId: 8 })
    expect(toggleMode).toHaveBeenCalledTimes(2)
    expect(save).toHaveBeenCalledOnce()
    expect(save).toHaveBeenCalledWith('high')
    expect(toggle).toHaveAttribute('aria-pressed', 'false')
    expect(track.previousElementSibling).toHaveTextContent('High')
    expect(track.querySelector('.kv-effort__knob')).toBe(knob)
  })

  it('supports keyboard transitions and keeps the provider level when returning from the last stop', async () => {
    const persistent = { active: false, selected: false, running: false, toggle: vi.fn(), onSent: vi.fn() }
    const { props, rerenderWith } = renderPicker({ thinkingLevel: 'high', persistent })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const last = screen.getByRole('menuitemradio', { name: 'High' })
    const toggle = screen.getByRole('button', { name: '切换持续模式' })
    fireEvent.keyDown(last, { key: 'ArrowRight' })
    expect(persistent.toggle).toHaveBeenCalledOnce()
    rerenderWith({ persistent: { ...persistent, active: true, selected: true } })
    expect(toggle).toHaveFocus()
    fireEvent.keyDown(toggle, { key: 'ArrowLeft' })
    expect(persistent.toggle).toHaveBeenCalledTimes(2)
    expect(props.onThinkingLevelChange).not.toHaveBeenCalled()
    expect(last).toHaveFocus()
  })

  it('locks a running Persistent turn and skips its disabled endpoint in Plan mode', async () => {
    const persistent = { active: true, selected: false, running: true, toggle: vi.fn(), onSent: vi.fn() }
    const { props, rerenderWith } = renderPicker({ thinkingLevel: 'high', persistent })
    await waitFor(() => expect(trigger()).toHaveTextContent('Persistent'))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 424, 30))
    fireEvent.pointerDown(track, { button: 0, clientX: 412, pointerId: 1 })
    fireEvent.pointerUp(track, { clientX: 12, pointerId: 1 })
    expect(track.previousElementSibling).toHaveTextContent('Persistent')
    rerenderWith({ persistent: { ...persistent, active: false, running: false, restriction: 'chatPersistentPlan' } })
    fireEvent.pointerDown(track, { button: 0, clientX: 312, pointerId: 1 })
    fireEvent.pointerMove(track, { clientX: 500, pointerId: 1 })
    fireEvent.pointerUp(track, { clientX: 500, pointerId: 1 })
    expect(track.previousElementSibling).toHaveTextContent('High')
    expect(persistent.toggle).not.toHaveBeenCalled()
    expect(props.onThinkingLevelChange).not.toHaveBeenCalled()
  })

  it('选择某一档回调原始等级值，且不关闭弹层', async () => {
    const onThinkingLevelChange = vi.fn()
    renderPicker({ thinkingLevel: 'high', onThinkingLevelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    await waitFor(() => expect(screen.getByRole('menuitemradio', { name: 'Off' })).toBeEnabled())
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Off' }))
    expect(onThinkingLevelChange).toHaveBeenCalledWith('off')
    expect(panel()).toBeInTheDocument()
  })

  it('能力列表加载完成前不会把 xhigh 回写成 high', async () => {
    let resolveLevels!: (levels: { levels: string[]; offMode: 'supported' }) => void
    thinkingCapabilitiesForModel.mockImplementationOnce(() => new Promise((resolve) => { resolveLevels = resolve }))
    const onThinkingLevelChange = vi.fn()
    renderPicker({ thinkingLevel: 'xhigh', model: 'pending-capabilities', onThinkingLevelChange })
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
    await act(async () => { resolveLevels({ levels: ['low', 'medium', 'high', 'xhigh'], offMode: 'supported' }) })
    expect(trigger()).toHaveTextContent('XHigh')
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
  })

  it('没有强度档位但支持开关时仍可关闭并重新开启', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: [], offMode: 'supported' })
    const onThinkingLevelChange = vi.fn()
    let view!: ReturnType<typeof renderPicker>
    await act(async () => { view = renderPicker({ thinkingLevel: 'high', model: 'toggle-only', onThinkingLevelChange }) })
    expect(trigger()).toHaveTextContent('On')
    openPicker()
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Off' }))
    expect(onThinkingLevelChange).toHaveBeenCalledWith('off')
    view.rerenderWith({ thinkingLevel: 'off', model: 'toggle-only' })
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'On' }))
    expect(onThinkingLevelChange).toHaveBeenLastCalledWith('high')
  })

  it('始终思考模型保留旧 Off 的明确提示且不能再次选择 Off', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high', 'max'], offMode: 'unsupported' })
    const onThinkingLevelChange = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'off', model: 'always-thinking', onThinkingLevelChange }) })
    expect(trigger()).toHaveTextContent(/Off.*(不可用|unavailable)/)
    openPicker()
    expect(screen.getByRole('menuitemradio', { name: 'Off' })).toBeDisabled()
    expect(screen.queryByRole('note')).not.toBeInTheDocument()
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Low' }))
    expect(onThinkingLevelChange).toHaveBeenCalledWith('low')
  })

  it('无强度档位的始终思考模型允许修正旧 Off 为 On', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: [], offMode: 'unsupported' })
    const onThinkingLevelChange = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'off', model: 'toggle-always-thinking', onThinkingLevelChange }) })
    openPicker()
    expect(screen.getByRole('menuitemradio', { name: 'Off' })).toBeDisabled()
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'On' }))
    expect(onThinkingLevelChange).toHaveBeenCalledWith('high')
  })

  it('换模型等待新能力时不使用旧档位回写选择', async () => {
    const onThinkingLevelChange = vi.fn()
    let resolveNext!: (caps: { levels: string[]; offMode: 'supported' }) => void
    const view = renderPicker({ thinkingLevel: 'high', model: 'old', onThinkingLevelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    thinkingCapabilitiesForModel.mockImplementationOnce(() => new Promise(resolve => { resolveNext = resolve }))
    await act(async () => { view.rerenderWith({ thinkingLevel: 'xhigh', model: 'new' }) })
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
    openPicker()
    expect(screen.getByRole('menuitemradio', { name: 'High' })).toBeDisabled()
    await act(async () => { resolveNext({ levels: ['low', 'high', 'xhigh'], offMode: 'supported' }) })
    expect(trigger()).toHaveTextContent('XHigh')
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
  })

  it('能力未知时不添加未经确认的 Off 档', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high'], offMode: 'unknown' })
    await act(async () => { renderPicker({ thinkingLevel: 'high', model: 'unverified-off' }) })
    openPicker()
    expect(screen.queryByRole('menuitemradio', { name: 'Off' })).not.toBeInTheDocument()
    expect(screen.queryByRole('note')).not.toBeInTheDocument()
    expect(screen.queryByText('尚未确认此模型是否支持关闭思考。')).not.toBeInTheDocument()
  })

  it('胶囊显示当前代理的图标：内置是 Kivio 标志，Chat 用染色变体', async () => {
    await act(async () => { renderPicker() })
    expect(trigger().querySelector('img.kv-agent-picker__logo')).not.toBeNull()
    expect(trigger().querySelector('.kv-agent-picker__logo--chat')).toBeNull()
    // 代理图标 / 模型图标：有具体模型时才带分隔符。
    expect(trigger().querySelector('.kv-agent-picker__crumb-sep')).toHaveTextContent('/')
    document.body.innerHTML = ''
    await act(async () => { renderPicker({ model: '' }) })
    expect(trigger().querySelector('.kv-agent-picker__crumb-sep')).toBeNull()
    document.body.innerHTML = ''
    await act(async () => { renderPicker({ model: 'no-brand-model' }) })
    expect(trigger().querySelector('.kv-agent-picker__crumb-sep')).toBeNull()
    expect(trigger()).toHaveTextContent('no-brand-model')
    document.body.innerHTML = ''
    await act(async () => { renderPicker({ agentRuntime: { ...builtin, kind: 'chat' } }) })
    expect(trigger().querySelector('img.kv-agent-picker__logo--chat')).not.toBeNull()
  })

  it('滑杆：方向键吸附到相邻可用档', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high', 'max'], offMode: 'unsupported' })
    const onThinkingLevelChange = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange }) })
    openPicker()
    const low = screen.getByRole('menuitemradio', { name: 'Low' })
    expect(low).toHaveAttribute('aria-checked', 'true')
    fireEvent.keyDown(low, { key: 'ArrowRight' })
    expect(onThinkingLevelChange).toHaveBeenLastCalledWith('high')
  })

  it('保留 Max 档名，只翻译周围的说明', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'medium', 'high', 'max'], offMode: 'unsupported' })
    renderPicker({ thinkingLevel: 'max', model: 'stable-max' })
    await waitFor(() => expect(trigger()).toHaveAccessibleName(/思考等级：Max/))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    expect(track.previousElementSibling).toHaveTextContent('Max')
    expect(track.previousElementSibling).toHaveAttribute('title', '思考强度：Max')
    expect(screen.getByRole('menuitemradio', { name: 'Max' })).toHaveAttribute('aria-checked', 'true')
    expect(trigger()).not.toHaveTextContent('最大')
  })

  it('chooses the nearest level on a rail click without requiring the drag threshold', async () => {
    const save = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
    // A tap 60% of the way from Low to Medium should pick Medium.
    fireEvent.pointerDown(track, { button: 0, clientX: 172, pointerId: 1 })
    expect(track.previousElementSibling).toHaveTextContent('Medium')
    expect(save).not.toHaveBeenCalled()
    fireEvent.pointerUp(track, { clientX: 172, pointerId: 1 })
    expect(save.mock.calls).toEqual([['medium']])
  })

  it('preserves an off-centre grip, sampling layout only once per drag', async () => {
    const save = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    const knob = track.querySelector<HTMLElement>('.kv-effort__knob')!
    const progress = track.querySelector<HTMLElement>('.kv-effort__progress')!
    const position = () => Number(progress.style.getPropertyValue('--kv-effort-ratio'))
    const measure = vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(30, 0, 324, 30))
    vi.spyOn(knob, 'getBoundingClientRect').mockReturnValue(new DOMRect(130, 0, 24, 24))
    fireEvent.pointerDown(track, { button: 0, clientX: 152, pointerId: 1 })
    expect(position()).toBeCloseTo(1 / 3)
    fireEvent.pointerMove(track, { clientX: 200, pointerId: 1 })
    expect(position()).toBeCloseTo(148 / 300)
    fireEvent.pointerMove(track, { clientX: 250, pointerId: 2 })
    expect(position()).toBeCloseTo(148 / 300)
    fireEvent.pointerMove(track, { clientX: 206, pointerId: 1 })
    expect(track.previousElementSibling).toHaveTextContent('Low')
    fireEvent.pointerUp(track, { clientX: 232, pointerId: 1 })
    expect(measure).toHaveBeenCalledTimes(1)
    expect(save.mock.calls).toEqual([['medium']])
  })

  it('keeps a crossing when the pointer turns back within one browser frame', async () => {
    const save = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
    fireEvent.pointerDown(track, { button: 0, clientX: 112, pointerId: 1 })
    const move = new window.PointerEvent('pointermove', { bubbles: true, clientX: 260, pointerId: 1 })
    Object.defineProperty(move, 'getCoalescedEvents', { value: () => [{ clientX: 307 }, { clientX: 260 }] })
    fireEvent(track, move)
    expect(track.previousElementSibling).toHaveTextContent('High')
    fireEvent.pointerUp(track, { clientX: 260, pointerId: 1 })
    expect(save.mock.calls).toEqual([['high']])
  })

  it('makes short tracks easier to land on while preserving a neutral zone and cancelling lost grabs', async () => {
    const save = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 174, 30))
    fireEvent.pointerDown(track, { button: 0, clientX: 62, pointerId: 3 })
    fireEvent.pointerMove(track, { clientX: 89, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('Low')
    fireEvent.pointerMove(track, { clientX: 90, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('Medium')
    fireEvent.lostPointerCapture(track, { pointerId: 3 })
    fireEvent.pointerUp(track, { clientX: 90, pointerId: 3 })
    expect(track.previousElementSibling).toHaveTextContent('Low')
    expect(save).not.toHaveBeenCalled()
  })

  it('keeps the last reached stop through midpoints, reversals and a second grab', async () => {
    const save = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
    const move = (clientX: number, label: string) => {
      fireEvent.pointerMove(track, { clientX, pointerId: 2 })
      expect(track.previousElementSibling).toHaveTextContent(label)
    }
    fireEvent.pointerDown(track, { button: 0, clientX: 112, pointerId: 2 })
    move(60, 'Low')
    move(59, 'Low')
    fireEvent.pointerUp(track, { clientX: 59, pointerId: 2 })
    expect(save).not.toHaveBeenCalled()
    expect(track.querySelector<HTMLElement>('.kv-effort__progress')!.style.getPropertyValue('--kv-effort-ratio')).toBe(String(47 / 300))
    fireEvent.pointerDown(track, { button: 0, clientX: 33, pointerId: 2 })
    move(32, 'Off')
    move(66, 'Off')
    move(68, 'Low')
    move(166, 'Low')
    move(168, 'Medium')
    move(266, 'Medium')
    move(268, 'High')
    move(258, 'High')
    move(256, 'Medium')
    fireEvent.pointerUp(track, { clientX: 102, pointerId: 2 })
    expect(track.previousElementSibling).toHaveTextContent('Low')
    expect(save).not.toHaveBeenCalled()
  })

  it.each([324, 414])('captures before 86% and keeps the current effort when pausing at the midpoint on a %i px track', async width => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high', 'max'], offMode: 'supported' })
    const save = vi.fn()
    await act(async () => { renderPicker({ model: 'zones-' + width, thinkingLevel: 'low', onThinkingLevelChange: save }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, width, 30))
    const x = (step: number) => 12 + Math.round(step * (width - 24) / 3)
    const move = (step: number, label: string) => {
      fireEvent.pointerMove(track, { clientX: x(step), pointerId: 4 })
      expect(track.previousElementSibling).toHaveTextContent(label)
    }
    fireEvent.pointerDown(track, { button: 0, clientX: x(1), pointerId: 4 })
    move(1.5, 'Low')
    move(1.86, 'High')
    move(1.75, 'High')
    move(2.5, 'High')
    // Pause before releasing so CI load cannot turn the last move into a flick.
    const up = createEvent.pointerUp(track, { clientX: x(2.5), pointerId: 4 })
    Object.defineProperty(up, 'timeStamp', { value: up.timeStamp + 120 })
    fireEvent(track, up)
    expect(save.mock.calls).toEqual([['high']])
  })

  it('keeps the release animation mounted during a settings refresh before acknowledgement', async () => {
    const caps = { levels: ['low', 'high', 'max'], offMode: 'supported' }
    const publish = (revision: number) => vi.mocked(peekSettingsSnapshot)
      .mockReturnValue({ version: { epoch: 'effort', revision } } as ReturnType<typeof peekSettingsSnapshot>)
    publish(1)
    try {
      thinkingCapabilitiesForModel.mockResolvedValue(caps)
      const save = vi.fn()
      const view = renderPicker({ thinkingLevel: 'low', model: 'refresh-during-save', onThinkingLevelChange: save })
      await waitFor(() => expect(trigger()).toHaveTextContent('Low'))
      openPicker()
      const group = () => screen.getByRole('group', { name: '思考强度' })
      const track = group()
      const knob = () => group().querySelector<HTMLElement>('.kv-effort__knob')!
      const initial = knob()
      vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
      for (const [i, [from, stop, to, value, label]] of ([
        [112, 12, 22, 'off', 'Off'], [22, 212, 225, 'high', 'High'],
      ] as const).entries()) {
        fireEvent.pointerDown(track, { button: 0, clientX: from, pointerId: 3 })
        fireEvent.pointerMove(track, { clientX: stop, pointerId: 3 })
        fireEvent.pointerUp(track, { clientX: to, pointerId: 3 })
        const left = knob().style.left
        const stable = () => {
          expect(group().previousElementSibling).toHaveTextContent(label)
          expect(knob()).toBe(initial)
          expect(knob().style.left).toBe(left)
          expect(screen.getByRole('menuitemradio', { name: 'Max' })).toBeInTheDocument()
        }
        stable()
        let finish!: () => void
        thinkingCapabilitiesForModel.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(caps) }))
        publish(i + 2)
        view.rerenderWith({ thinkingLevel: i ? 'off' : 'low', deviceLabel: String(i) })
        expect(group()).toHaveAttribute('aria-busy', 'true')
        stable()
        await act(async () => { finish() })
        stable()
        view.rerenderWith({ thinkingLevel: value, deviceLabel: String(i) })
        stable()
      }
      expect(save.mock.calls).toEqual([['off'], ['high']])
    } finally {
      vi.mocked(peekSettingsSnapshot).mockReturnValue(null)
    }
  })

  it.each([true, false])('revalidates the gesture before submitting it when marks stay identical: %s', async unchanged => {
    const caps = { levels: ['low', 'high', 'max'], offMode: 'supported' }
    const save = vi.fn()
    const model = 'drag-during-refresh-' + unchanged
    thinkingCapabilitiesForModel.mockResolvedValue(caps)
    const view = renderPicker({ thinkingLevel: 'low', model, onThinkingLevelChange: save })
    await waitFor(() => expect(trigger()).toHaveTextContent('Low'))
    openPicker()
    const group = () => screen.getByRole('group', { name: '思考强度' })
    const track = group()
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
    let finish!: () => void
    thinkingCapabilitiesForModel.mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve(unchanged ? caps : { ...caps, levels: ['low', 'high'] })
    }))
    try {
      vi.mocked(peekSettingsSnapshot).mockReturnValue({ version: { epoch: model, revision: 2 } } as ReturnType<typeof peekSettingsSnapshot>)
      view.rerenderWith({ deviceLabel: 'Local' })
      expect(group()).toHaveAttribute('aria-busy', 'true')
      fireEvent.pointerDown(track, { button: 0, clientX: 112, pointerId: 5 })
      fireEvent.pointerMove(track, { clientX: 312, pointerId: 5 })
      fireEvent.pointerUp(track, { clientX: 299, pointerId: 5 })
      expect(group().previousElementSibling).toHaveTextContent('Max')
      expect(save).not.toHaveBeenCalled()
      await act(async () => { finish() })
      expect(group().previousElementSibling).toHaveTextContent(unchanged ? 'Max' : 'Low')
      expect(save.mock.calls).toEqual(unchanged ? [['max']] : [])
    } finally {
      vi.mocked(peekSettingsSnapshot).mockReturnValue(null)
    }
  })

  it('pulls the knob and fill back to High inside the midpoint deadband and the host replies mid-flight', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high', 'max'], offMode: 'supported' })
    const save = vi.fn()
    const view = renderPicker({ thinkingLevel: 'max', model: 'spring', onThinkingLevelChange: save })
    await waitFor(() => expect(trigger()).toHaveTextContent('Max'))
    let now = 100
    const frames = new Map<number, FrameRequestCallback>()
    let id = 0
    const width = vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(324)
    const clock = vi.spyOn(performance, 'now').mockImplementation(() => now)
    const schedule = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(fn => {
      frames.set(++id, fn)
      return id
    })
    const cancel = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(key => { frames.delete(key) })
    const paint = (ms: number) => act(() => {
      now += ms
      const updates = [...frames.values()]
      frames.clear()
      for (const callback of updates) callback(now)
    })
    try {
      openPicker()
      const track = screen.getByRole('group', { name: '思考强度' })
      vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
      const progress = track.querySelector<HTMLElement>('.kv-effort__progress')!
      const knob = track.querySelector<HTMLElement>('.kv-effort__knob')!
      const position = () => {
        const ratio = Number(progress.style.getPropertyValue('--kv-effort-ratio'))
        expect(knob.style.left).toContain(String(ratio).slice(0, 5))
        expect(track.previousElementSibling).toHaveTextContent('High')
        return ratio
      }
      fireEvent.pointerDown(track, { button: 0, pointerId: 9, clientX: 312 })
      fireEvent.pointerMove(track, { pointerId: 9, clientX: 212 })
      fireEvent.pointerMove(track, { pointerId: 9, clientX: 260 })
      fireEvent.pointerUp(track, { pointerId: 9, clientX: 264 })
      expect(position()).toBeCloseTo(0.84)
      paint(50)
      const halfway = position()
      expect(halfway).toBeCloseTo(0.742, 2)
      view.rerenderWith({ thinkingLevel: 'high' })
      expect(position()).toBe(halfway)
      paint(80)
      expect(position()).toBeLessThan(2 / 3)
      expect(position()).toBeGreaterThan(0.64)
      paint(200)
      expect(position()).toBe(2 / 3)
      fireEvent.pointerDown(track, { button: 0, pointerId: 10, clientX: 212 })
      fireEvent.pointerMove(track, { pointerId: 10, clientX: 102 })
      fireEvent.pointerCancel(track, { pointerId: 10 })
      expect(position()).toBeGreaterThan(0.30)
      expect(position()).toBeLessThan(0.312)
      paint(60)
      expect(position()).toBeGreaterThan(0.3)
      expect(position()).toBeLessThan(2 / 3)
      paint(280)
      expect(position()).toBe(2 / 3)
      expect(save.mock.calls).toEqual([['high']])
    } finally {
      view.unmount()
      width.mockRestore()
      clock.mockRestore()
      schedule.mockRestore()
      cancel.mockRestore()
    }
  })

  it('同档内连续跟手，松手时以最后坐标启动归位，父级确认不会改变起点', async () => {
    const onThinkingLevelChange = vi.fn()
    const view = renderPicker({ thinkingLevel: 'low', onThinkingLevelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('Low'))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 20))
    const ratio = () => Number(track.querySelector<HTMLElement>('.kv-effort__progress')?.style.getPropertyValue('--kv-effort-ratio'))
    fireEvent.pointerDown(track, { button: 0, clientX: 112, pointerId: 1 })
    fireEvent.pointerMove(track, { clientX: 124, pointerId: 1 })
    expect(ratio() * 300).toBeGreaterThanOrEqual(112 - 3.2)
    expect(ratio() * 300).toBeLessThan(112)
    fireEvent.pointerMove(track, { clientX: 143, pointerId: 1 })
    expect(ratio()).toBeCloseTo(131 / 300)
    fireEvent.pointerMove(track, { clientX: 212, pointerId: 1 })
    fireEvent.pointerUp(track, { clientX: 188, pointerId: 1 })
    const released = ratio()
    expect(released * 300).toBeGreaterThanOrEqual(176)
    expect(released * 300).toBeLessThanOrEqual(176 + 3.2)
    expect(onThinkingLevelChange).toHaveBeenCalledTimes(1)
    expect(onThinkingLevelChange).toHaveBeenCalledWith('medium')
    view.rerenderWith({ thinkingLevel: 'medium' })
    expect(ratio()).toBe(released)
    fireEvent.pointerDown(track, { button: 0, clientX: 188, pointerId: 2 })
    fireEvent.pointerMove(track, { clientX: 385, pointerId: 2 })
    expect(ratio()).toBe(1)
    fireEvent.pointerCancel(track, { pointerId: 2 })
    expect(track.previousElementSibling).toHaveTextContent('Medium')
    expect(ratio()).toBe(1)
    expect(onThinkingLevelChange).toHaveBeenCalledTimes(1)
    view.rerenderWith({ thinkingLevel: 'high' })
    expect(ratio()).toBe(1)
  })

  it('preserves the latest release sample while earlier writes resolve before the first paint', async () => {
    const pending: Array<() => void> = []
    const save = vi.fn(() => new Promise<void>(resolve => pending.push(resolve)))
    const view = renderPicker({ thinkingLevel: 'low', onThinkingLevelChange: save })
    await waitFor(() => expect(trigger()).toHaveTextContent('Low'))
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 324, 30))
    const knob = track.querySelector<HTMLElement>('.kv-effort__knob')!
    const dragTo = (x: number, via: number, to: number) => {
      fireEvent.pointerDown(track, { button: 0, pointerId: 7, clientX: x })
      fireEvent.pointerMove(track, { pointerId: 7, clientX: via })
      fireEvent.pointerUp(track, { pointerId: 7, clientX: to })
    }
    dragTo(112, 212, 201)
    const first = knob.style.left
    dragTo(201, 312, 287)
    const released = knob.style.left
    expect(released).not.toBe(first)
    expect(save.mock.calls).toHaveLength(2)
    await act(async () => { pending[0]() })
    view.rerenderWith({ thinkingLevel: 'medium' })
    expect(knob.style.left).toBe(released)
    expect(track.previousElementSibling).toHaveTextContent('High')
    await act(async () => { pending[1]() })
    view.rerenderWith({ thinkingLevel: 'high' })
    expect(knob.style.left).toBe(released)
  })

  it('滑杆拖动时只预览，松手才提交一次', async () => {
    const onThinkingLevelChange = vi.fn()
    await act(async () => { renderPicker({ thinkingLevel: 'low', onThinkingLevelChange }) })
    openPicker()
    const track = screen.getByRole('group', { name: '思考强度' })
    // 一行布局：档位名紧挨在轨道左边。
    expect(track.previousElementSibling).toHaveTextContent('Low')
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 324, bottom: 24, width: 324, height: 24, toJSON: () => ({}),
    })
    // 4 档（Off/Low/Medium/High）等距落在 12..312：拖到最右是 High。
    fireEvent.pointerDown(track, { button: 0, clientX: 112, pointerId: 1 })
    fireEvent.pointerMove(track, { clientX: 320, pointerId: 1 })
    expect(onThinkingLevelChange).not.toHaveBeenCalled()
    expect(within(track.parentElement!).getByText('High')).toBeInTheDocument()
    fireEvent.pointerUp(track, { clientX: 320, pointerId: 1 })
    expect(onThinkingLevelChange).toHaveBeenCalledTimes(1)
    expect(onThinkingLevelChange).toHaveBeenCalledWith('high')
  })

  it('搜索：有字时 Esc 先清空，回车选中高亮的首个结果', async () => {
    const onModelChange = vi.fn()
    renderPicker({ onModelChange })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const search = screen.getByRole('textbox')
    fireEvent.change(search, { target: { value: 'm2' } })
    fireEvent.keyDown(search, { key: 'Escape' })
    expect(search).toHaveValue('')
    expect(panel()).toBeInTheDocument()
    fireEvent.change(search, { target: { value: 'm2' } })
    // 中文输入法按回车上屏：WebKit 里 isComposing 已是 false，只有 keyCode 229，不能当成选中。
    fireEvent.keyDown(search, { key: 'Enter', keyCode: 229 })
    expect(onModelChange).not.toHaveBeenCalled()
    expect(panel()).toBeInTheDocument()
    fireEvent.keyDown(search, { key: 'Enter' })
    expect(onModelChange).toHaveBeenCalledWith('p1', 'm2')
  })

  it('方向键在模型行之间移动，不在每行的收藏星标上多停一步', async () => {
    renderPicker()
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const m1 = within(panel()).getByRole('button', { name: 'm1' })
    m1.focus()
    fireEvent.keyDown(m1, { key: 'ArrowDown' })
    expect(within(panel()).getByRole('button', { name: 'm2' })).toHaveFocus()
  })

  it('Esc 关闭已展开的弹层', async () => {
    renderPicker()
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    expect(panel()).toBeInTheDocument()
    act(() => { fireEvent.keyDown(window, { key: 'Escape' }) })
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })

  it('reuses confirmed external model catalog across conversations in the same project and previews across projects on the same host', async () => {
    const winSession = {}
    selectEnvironmentView('win', false, winSession)
    detectAgents.mockResolvedValue([{ id: 'codex', name: 'Codex', available: true }])
    detectModels.mockResolvedValueOnce({
      models: [{ id: 'gpt-5.3-codex', label: 'GPT-5.3 Codex' }],
      reasoningOptions: [{ id: 'high', label: 'High' }],
      source: 'probed',
    })
    const codexRuntime: AgentRuntimeConfig = {
      kind: 'external',
      externalAgentId: 'codex',
      externalModel: 'gpt-5.3-codex',
      externalReasoning: 'high',
    }
    const view = renderPicker({
      agentRuntime: codexRuntime,
      conversationId: 'conv-1',
      conversationProjectId: 'proj-shared',
      conversationWorktreePath: null,
    })
    try {
      await waitFor(() => expect(trigger()).toHaveTextContent('GPT-5.3 Codex'))
      expect(detectModels).toHaveBeenCalledTimes(1)

      // Switching to another conversation in the same project on the same host reuses the confirmed catalog without another RPC.
      view.rerenderWith({
        agentRuntime: codexRuntime,
        conversationId: 'conv-2',
        conversationProjectId: 'proj-shared',
        conversationWorktreePath: null,
      })
      await act(async () => {})
      expect(detectModels).toHaveBeenCalledTimes(1)
      expect(trigger()).toHaveTextContent('GPT-5.3 Codex')

      // Switching to a different project on the same host immediately previews the known host-agent catalog and skips snapshotOnly.
      detectModels.mockImplementationOnce(() => new Promise(() => {}))
      view.rerenderWith({
        agentRuntime: codexRuntime,
        conversationId: 'conv-3',
        conversationProjectId: 'proj-other',
        conversationWorktreePath: null,
      })
      openPicker()
      expect(panel()).toHaveTextContent('GPT-5.3 Codex')
      expect(detectModels).toHaveBeenCalledTimes(2)
      expect(detectModels.mock.calls[1]?.[3]).toBeUndefined()
    } finally {
      view.unmount()
      selectEnvironmentView('', true)
    }
  })

  it('reuses cached device CLI scan and thinking capabilities across device switches and conversations', async () => {
    const winSession = {}
    selectEnvironmentView('win', false, winSession)
    detectAgents.mockResolvedValue([{ id: 'claude', name: 'Windows Claude', available: true }])
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'medium', 'high'], offMode: 'supported' })
    const first = renderPicker({ conversationId: 'conv-1', providerId: 'p1', model: 'm1' })
    try {
      await waitFor(() => expect(trigger()).toHaveTextContent('High'))
      expect(detectAgents).toHaveBeenCalledTimes(1)
      expect(thinkingCapabilitiesForModel).toHaveBeenCalledTimes(1)

      // Same device, another conversation with the same builtin model: no duplicate RPCs.
      first.rerenderWith({ conversationId: 'conv-2', providerId: 'p1', model: 'm1' })
      await act(async () => {})
      expect(detectAgents).toHaveBeenCalledTimes(1)
      expect(thinkingCapabilitiesForModel).toHaveBeenCalledTimes(1)

      // Leave win -> mac -> return to the same live win session: cached scan & thinking capabilities stay warm.
      first.unmount()
      selectEnvironmentView('mac', true, {})
      selectEnvironmentView('win', false, winSession)
      const back = renderPicker({ conversationId: 'conv-2', providerId: 'p1', model: 'm1' })
      expect(trigger()).toHaveTextContent('High')
      await act(async () => {})
      expect(detectAgents).toHaveBeenCalledTimes(1)
      expect(thinkingCapabilitiesForModel).toHaveBeenCalledTimes(1)
      back.unmount()
    } finally {
      selectEnvironmentView('', true)
    }
  })

  it('completes the external CLI scan under React StrictMode and after unmounting mid-scan on a live session', async () => {
    const liveSession = {}
    selectEnvironmentView('local-win', true, liveSession)
    const installed = [
      { id: 'antigravity', name: 'Antigravity CLI', available: true, models: [] },
      { id: 'claude', name: 'Claude Code', available: true, models: [] },
      { id: 'codex', name: 'Codex CLI', available: true, models: [] },
    ]
    let resolveAborted!: (value: unknown[]) => void
    let resolveResumed!: (value: unknown[]) => void
    detectAgents
      .mockImplementationOnce(() => new Promise(resolve => { resolveAborted = resolve }))
      .mockImplementationOnce(() => new Promise(resolve => { resolveResumed = resolve }))

    // Direct non-StrictMode unmount mid-scan (e.g. pending/route transition on session > 0):
    // must re-fetch on remount rather than deadlocking in `loading`.
    const first = renderHook(() => useExternalAgents('c1', true, 'antigravity'))
    try {
      expect(detectAgents).toHaveBeenCalledTimes(1)
      expect(first.result.current.status).toBe('loading')
      first.unmount()

      const second = renderHook(() => useExternalAgents('c1', true, 'antigravity'))
      try {
        expect(detectAgents).toHaveBeenCalledTimes(2)
        await act(async () => {
          resolveAborted(installed)
          resolveResumed(installed)
        })
        await waitFor(() => expect(second.result.current.status).toBe('ready'))
        expect(second.result.current.availableAgents.map(a => a.id)).toEqual(['antigravity', 'claude', 'codex'])

        // Aborting a forced refresh mid-flight restores the confirmed list instead of stranding `loading`.
        detectAgents.mockReturnValueOnce(new Promise(() => {}))
        act(() => { second.result.current.retry() })
        expect(second.result.current.status).toBe('loading')
        second.unmount()

        const resumed = renderHook(() => useExternalAgents('c1', true, 'antigravity'))
        try {
          expect(resumed.result.current.status).toBe('ready')
          expect(resumed.result.current.availableAgents.map(a => a.id)).toEqual(['antigravity', 'claude', 'codex'])
        } finally {
          resumed.unmount()
        }
      } finally {
        second.unmount()
      }

      // Also verify React StrictMode double-mount on a fresh live session (session > 0).
      selectEnvironmentView('local-win-strict', true, {})
      let resolveStrict1!: (value: unknown[]) => void
      let resolveStrict2!: (value: unknown[]) => void
      detectAgents
        .mockImplementationOnce(() => new Promise(resolve => { resolveStrict1 = resolve }))
        .mockImplementationOnce(() => new Promise(resolve => { resolveStrict2 = resolve }))
      const strict = renderHook(() => useExternalAgents('c2', true, 'antigravity'), {
        wrapper: ({ children }) => <StrictMode>{children}</StrictMode>,
      })
      try {
        await act(async () => {
          resolveStrict1(installed)
          resolveStrict2?.(installed)
        })
        await waitFor(() => expect(strict.result.current.status).toBe('ready'))
        expect(strict.result.current.availableAgents.map(a => a.id)).toEqual(['antigravity', 'claude', 'codex'])
      } finally {
        strict.unmount()
      }
    } finally {
      first.unmount()
      selectEnvironmentView('', true)
    }
  })

  it('keeps the active external CLI visible and selected in the rail while availability scan is still pending', async () => {
    detectAgents.mockReturnValue(new Promise(() => {}))
    detectModels.mockResolvedValue({
      models: [{ id: 'gemini-4-neon', label: 'Gemini Neon' }],
      currentModel: 'gemini-4-neon',
      currentReasoning: 'high',
      reasoningOptions: [{ id: 'high', label: 'High' }],
      reasoningByModel: { 'gemini-4-neon': [{ id: 'high', label: 'High' }] },
      source: 'probed',
    })
    renderPicker({
      agentRuntime: {
        kind: 'external',
        externalAgentId: 'antigravity',
        externalModel: 'gemini-4-neon',
        externalReasoning: 'high',
      },
      conversationId: 'pending-scan-rail',
    })
    await waitFor(() => expect(trigger()).toHaveTextContent('Gemini Neon'))
    openPicker()
    const antigravityRadio = within(panel()).getByRole('radio', { name: 'Antigravity CLI' })
    expect(antigravityRadio).toHaveAttribute('aria-checked', 'true')
    expect(within(panel()).getByRole('radio', { name: 'Kivio Agent' })).toHaveAttribute('aria-checked', 'false')
    expect(within(panel()).getByRole('radio', { name: 'Kivio Chat' })).toHaveAttribute('aria-checked', 'false')
  })

  it('keeps the effort slider keyboard reachable when a stale Off level is unsupported', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high'], offMode: 'unsupported' })
    renderPicker({ thinkingLevel: 'off' })
    await waitFor(() => expect(thinkingCapabilitiesForModel).toHaveBeenCalled())
    openPicker()
    const dots = within(panel()).getAllByRole('menuitemradio')
    expect(dots[0]).toBeDisabled()
    expect(dots[0]).toHaveAttribute('tabindex', '-1')
    expect(dots[1]).not.toBeDisabled()
    expect(dots[1]).toHaveAttribute('tabindex', '0')
  })

  it('does not trigger a max-level splash burst when dragging away from max is cancelled', async () => {
    thinkingCapabilitiesForModel.mockResolvedValue({ levels: ['low', 'high'], offMode: 'unsupported' })
    renderPicker({ thinkingLevel: 'high' })
    await waitFor(() => expect(trigger()).toHaveTextContent('High'))
    openPicker()
    const track = within(panel()).getByRole('group', { name: '思考强度' })
    vi.spyOn(track, 'getBoundingClientRect').mockReturnValue(new DOMRect(100, 0, 200, 30))
    const splashRingBefore = track.querySelector('svg circle[stroke-width]')
    expect(splashRingBefore).toBeNull()

    fireEvent.pointerDown(track, { clientX: 280, pointerId: 1, button: 0 })
    fireEvent.pointerMove(track, { clientX: 120, pointerId: 1 })
    fireEvent.pointerCancel(track, { pointerId: 1 })
    expect(track.querySelector('svg circle[stroke-width]')).toBeNull()
  })
})
