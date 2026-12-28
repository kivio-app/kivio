import { useState } from 'react'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { api, type Settings } from '../api/tauri'
import { i18n } from '../components/i18n'
import { makeProvider, makeSettings } from '../settings/tabs/testFixtures'
import { ProviderSetupPanel } from './ProviderSetupPanel'
import { HotkeyStep } from './steps/HotkeyStep'
import { DoneStep } from './steps/DoneStep'
import { isProviderModelBindingUsable, validateProviderStep } from './validation'

vi.mock('../api/tauri', async () => {
  const actual = await vi.importActual<typeof import('../api/tauri')>('../api/tauri')
  return { ...actual, api: {
    ...actual.api,
    providerOAuthChatGPTAccounts: vi.fn(),
    fetchModelCatalog: vi.fn(async () => ({
      models: ['plan-model'], displayNames: { 'plan-model': 'Plan Model' }, capabilities: {},
      modelInfo: { 'plan-model': { purpose: 'chat', supportsChat: true, advertisedProtocols: ['openai_responses'] } },
    })),
    providerOAuthStart: vi.fn(async () => ({ loginId: 'login', userCode: '', verificationUrl: '', interval: 3, expiresAt: 1900000000 })),
    providerOAuthPoll: vi.fn(async () => ({ status: 'authorized', interval: 3, auth: { provider: 'chatgpt', credentialId: 'credential' } })),
    providerOAuthCancel: vi.fn(async () => {}),
    providerOAuthAccount: vi.fn(async () => ({ email: null, name: null, accountId: 'account' })),
    openExternal: vi.fn(async () => {}),
    testProviderConnection: vi.fn(async () => ({ success: true })),
  } }
})

afterEach(() => { vi.useRealTimers(); vi.clearAllMocks() })

describe('onboarding matches current capabilities', () => {
  it.each([[0], [0, 1]].map(disabledKeyIndices => ({ disabledKeyIndices })))(
    'tests the replacement key while preserving other key choices ($disabledKeyIndices)',
    async ({ disabledKeyIndices }) => {
      let latest = makeSettings({ providers: [makeProvider({
        apiKeys: ['sk-disabled', 'sk-backup'], disabledKeyIndices,
      })] })
      function Setup() {
        const [settings, setSettings] = useState(latest)
        return <ProviderSetupPanel t={i18n.zh} lang="zh" settings={settings} onChange={next => {
          setSettings(prev => {
            const resolved = typeof next === 'function' ? next(prev) : next
            latest = resolved
            return resolved
          })
        }} />
      }
      render(<Setup />)
      const test = screen.getByRole('button', { name: '测试连接' })
      expect(test).toBeDisabled()
      const key = screen.getByLabelText(i18n.zh.onboardingProviderApiKey)
      expect(key).toHaveAttribute('placeholder', 'sk-...')
      expect(key).toHaveAttribute('type', 'password')
      expect(screen.getByRole('button', { name: i18n.zh.onboardingProviderProtocol })).toBeEnabled()
      fireEvent.change(key, { target: { value: 'sk-replacement' } })
      expect(test).toBeEnabled()
      expect(latest.providers[0].apiKeys).toEqual(['sk-replacement', 'sk-backup'])
      expect(latest.providers[0].disabledKeyIndices).toEqual(disabledKeyIndices.filter(index => index !== 0))
      await act(async () => { fireEvent.click(test) })
      expect(api.testProviderConnection).toHaveBeenCalledWith('p1', expect.objectContaining({
        apiKeys: ['sk-replacement'], disabledKeyIndices: [],
      }))
    },
  )

  it('authorizes an OAuth preset and tests with the unsaved credential reference', async () => {
    vi.useFakeTimers()
    let latest = makeSettings()
    vi.mocked(api.providerOAuthChatGPTAccounts).mockResolvedValueOnce([]).mockResolvedValue([
      { credentialId: 'credential', clientId: 'client', subject: 'subject', email: 'person@example.test', connected: true, planEnabled: true },
    ])
    function Setup() {
      const [settings, setSettings] = useState(latest)
      latest = settings
      return <ProviderSetupPanel t={i18n.zh} lang="zh" settings={settings} onChange={setSettings} />
    }
    render(<Setup />)
    fireEvent.click(screen.getByRole('button', { name: 'ChatGPT 登录' }))
    await act(async () => {})
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '使用 ChatGPT 登录' })) })
    expect(api.openExternal).not.toHaveBeenCalled()
    expect(screen.getByText(/请在浏览器中完成 ChatGPT 授权/)).toBeInTheDocument()
    await act(async () => { await vi.advanceTimersByTimeAsync(3000) })
    expect(screen.getByText(/当前账号 · person@example.test/)).toBeInTheDocument()
    expect(validateProviderStep(latest).ok).toBe(false)
    expect(api.fetchModelCatalog).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({
      baseUrl: 'https://api.openai.com/v1', request: expect.objectContaining({ oauth: { provider: 'chatgpt', credentialId: 'credential' } }),
    }))
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '管理 ChatGPT 用量 ↗' })) })
    expect(api.openExternal).toHaveBeenCalledWith('https://chatgpt.com/settings/usage')
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '选择模型' })) })
    expect(within(screen.getByRole('dialog')).getByText('Plan Model')).toBeInTheDocument()
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: '添加 plan-model' }))
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: '关闭' }))
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '测试连接' })) })
    expect(api.testProviderConnection).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({
      request: expect.objectContaining({ oauth: { provider: 'chatgpt', credentialId: 'credential' } }),
      apiFormat: 'openai_responses',
      apiKeys: [], model: 'plan-model', advertisedProtocols: ['openai_responses'],
    }))
    expect(latest.defaultModels.chat).toEqual({ providerId: latest.providers[0].id, model: 'plan-model' })
    expect(validateProviderStep(latest).ok).toBe(true)
  })

  it('keeps same-name selections separate when both catalogs finish after a user edit', async () => {
    let finish!: () => void
    const pending = new Promise<void>(resolve => { finish = resolve })
    const refresh: typeof api.fetchModelCatalog = async (_, input) => {
      await pending
      return { models: ['shared', `new-${input?.connectionId}`], capabilities: {}, modelInfo: {
        shared: { supportsChat: true, verifiedProtocol: input?.connectionId === 'a' ? 'gemini' : 'openai_responses' },
      } }
    }
    vi.mocked(api.fetchModelCatalog).mockImplementationOnce(refresh).mockImplementationOnce(refresh)
    const provider = makeProvider({
      apiKeys: ['fixture-a', 'fixture-b'],
      connections: ['a', 'b'].map(id => ({
        id, label: '', apiKey: `fixture-${id}`, enabled: true, apiFormat: 'auto', availableModels: ['shared'],
        enabledModels: id === 'a' ? ['shared'] : [], enabledModelsConfigured: true, modelInfo: { shared: { supportsChat: true } },
      })),
    })
    let latest = makeSettings({ providers: [provider] })
    function Setup() {
      const [settings, setSettings] = useState(latest)
      latest = settings
      return <ProviderSetupPanel t={i18n.zh} lang="zh" settings={settings} onChange={setSettings} />
    }
    render(<Setup />)
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: /选择模型/ })) })
    expect(api.fetchModelCatalog).toHaveBeenCalledTimes(2)
    const first = within(screen.getByRole('region', { name: 'Key 1' }))
    const second = within(screen.getByRole('region', { name: 'Key 2' }))
    fireEvent.click(first.getByRole('button', { name: '移除 shared' }))
    fireEvent.click(second.getByRole('button', { name: /^Key 2 自动/ }))
    fireEvent.click(second.getByRole('button', { name: '添加 shared' }))
    await act(async () => { finish() })
    expect(first.getByRole('button', { name: '添加 shared' })).toBeEnabled()
    expect(second.getByRole('button', { name: '移除 shared' })).toBeEnabled()
    expect(first.getByText('Gemini')).toBeVisible()
    expect(second.getByText('OpenAI Responses')).toBeVisible()
    expect(latest.providers[0].connections?.map(row => row.enabledModels)).toEqual([[], ['shared']])
    expect(latest.defaultModels.chat).toEqual({ providerId: provider.id, model: 'shared', connectionId: 'b' })
    expect(api.fetchModelCatalog).toHaveBeenCalledTimes(2)
  })

  it('keeps catalog, manual selection, tests and the Chat default scoped to each Key', async () => {
    const chatInfo = { purpose: 'chat', supportsChat: true }
    const fetchCatalog: typeof api.fetchModelCatalog = async (_id, input): ReturnType<typeof api.fetchModelCatalog> => input?.apiKeys.includes('key-b')
      ? { models: ['shared-chat', 'embedding-b'], displayNames: {}, capabilities: {}, modelInfo: {
        'shared-chat': { ...chatInfo, advertisedProtocols: ['anthropic_messages'], capabilities: { vision: true } },
        'embedding-b': { supportsChat: false, purpose: 'embedding' },
      } }
      : { models: ['shared-chat'], displayNames: {}, capabilities: {}, modelInfo: { 'shared-chat': chatInfo } }
    vi.mocked(api.fetchModelCatalog)
      .mockImplementationOnce(fetchCatalog).mockImplementationOnce(fetchCatalog)
      .mockImplementationOnce(fetchCatalog).mockImplementationOnce(fetchCatalog)
    let latest = makeSettings({
      providers: [makeProvider({ apiKeys: ['key-a'], enabledModels: [], availableModels: [], enabledModelsConfigured: true })],
      screenshotTranslation: { ...makeSettings().screenshotTranslation, providerId: '', model: '' },
    })
    function Setup() {
      const [settings, setSettings] = useState(latest)
      latest = settings
      return <ProviderSetupPanel t={i18n.zh} lang="zh" settings={settings} onChange={setSettings} />
    }
    render(<Setup />)
    fireEvent.click(screen.getByRole('button', { name: '管理多个 Key' }))
    fireEvent.click(screen.getByRole('button', { name: '添加 Key' }))
    fireEvent.change(screen.getByLabelText('Key 2', { selector: 'input' }), { target: { value: 'key-b' } })
    fireEvent.click(screen.getByRole('button', { name: '更多 Key 2' }))
    const advanced = within(screen.getByRole('dialog', { name: 'Key 2 · 高级设置' }))
    fireEvent.change(advanced.getByRole('textbox', { name: '独立地址' }), { target: { value: 'https://backup.example.test' } })
    fireEvent.click(advanced.getByRole('button', { name: '关闭' }))
    fireEvent.click(screen.getByRole('button', { name: 'Key 2 协议' }))
    fireEvent.click(screen.getByRole('option', { name: '手动 · Anthropic Messages' }))
    const [a, b] = latest.providers[0].connections!

    fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
    const picker = within(screen.getByRole('dialog', { name: '选择模型' }))
    await waitFor(() => expect(latest.providers[0].connections?.map(connection => connection.availableModels))
      .toEqual([['shared-chat'], ['shared-chat', 'embedding-b']]))
    expect(api.fetchModelCatalog).toHaveBeenCalledWith('p1', expect.objectContaining({ connectionId: a.id, apiKeys: ['key-a'] }))
    expect(api.fetchModelCatalog).toHaveBeenCalledWith('p1', expect.objectContaining({
      connectionId: b.id, apiKeys: ['key-b'], baseUrl: 'https://backup.example.test', apiFormat: 'anthropic_messages',
    }))

    const group = (name: RegExp) => within(picker.getByRole('button', { name }).closest('section')!)
    const aGroup = group(/^Key 1 手动 · OpenAI Chat/)
    const bGroup = group(/^Key 2 手动 · Anthropic Messages/)
    fireEvent.click(aGroup.getByRole('button', { name: '添加 shared-chat' }))
    expect(latest.defaultModels.chat).toEqual({ providerId: 'p1', model: 'shared-chat', connectionId: a.id })
    expect(latest.screenshotTranslation.model).toBe('')
    expect(latest.lens.model).toBeUndefined()
    fireEvent.click(bGroup.getByRole('button', { name: /^Key 2 手动 · Anthropic Messages/ }))
    fireEvent.click(bGroup.getByRole('button', { name: '添加当前列表中的全部模型 · Key 2' }))
    expect(latest.providers[0].connections?.map(connection => connection.enabledModels))
      .toEqual([['shared-chat'], ['embedding-b', 'shared-chat']])
    expect(latest.screenshotTranslation).toMatchObject({ providerId: 'p1', model: 'shared-chat', connectionId: b.id })
    expect(latest.lens).toMatchObject({ providerId: 'p1', model: 'shared-chat', connectionId: b.id })

    fireEvent.click(picker.getByRole('button', { name: '手动添加' }))
    fireEvent.click(picker.getByRole('button', { name: '模型来源' }))
    fireEvent.click(screen.getByRole('option', { name: 'Key 2' }))
    fireEvent.change(picker.getByRole('textbox', { name: '手动添加' }), { target: { value: 'manual-b' } })
    fireEvent.click(picker.getByRole('button', { name: i18n.zh.addModel }))
    expect(latest.providers[0].connections?.map(connection => connection.enabledModels.includes('manual-b'))).toEqual([false, true])
    fireEvent.click(picker.getByRole('button', { name: '关闭' }))
    const chat = screen.getByRole('button', { name: i18n.zh.onboardingProviderChatModel })
    fireEvent.click(chat)
    expect(screen.queryByRole('option', { name: /embedding-b|manual-b/ })).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('option', { name: /Key 2.*shared-chat/ }))
    expect(latest.defaultModels.chat).toEqual({ providerId: 'p1', model: 'shared-chat', connectionId: b.id })

    fireEvent.click(screen.getByRole('button', { name: '测试连接' }))
    const tests = within(screen.getByRole('dialog', { name: '测试模型' }))
    expect(tests.queryByRole('checkbox', { name: /embedding-b|manual-b/ })).not.toBeInTheDocument()
    fireEvent.click(tests.getByRole('checkbox', { name: 'shared-chat · Key 1' }))
    await act(async () => { fireEvent.click(tests.getByRole('button', { name: '开始测试' })) })
    expect(api.testProviderConnection).toHaveBeenCalledTimes(1)
    expect(api.testProviderConnection).toHaveBeenCalledWith('p1', expect.objectContaining({
      connectionId: b.id, apiKeys: ['key-b'], baseUrl: 'https://backup.example.test', apiFormat: 'anthropic_messages', model: 'shared-chat',
    }))
    fireEvent.click(tests.getAllByRole('button', { name: '关闭' })[0])

    vi.mocked(api.testProviderConnection).mockClear()
    fireEvent.click(screen.getByRole('switch', { name: '启用 Key 1' }))
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '测试连接' })) })
    expect(api.testProviderConnection).toHaveBeenCalledWith('p1', expect.objectContaining({
      connectionId: b.id, model: 'shared-chat', advertisedProtocols: ['anthropic_messages'],
    }))

    await act(async () => { fireEvent.click(screen.getByRole('button', { name: /选择模型/ })) })
    const reopened = within(screen.getByRole('dialog', { name: '选择模型' }))
    fireEvent.click(reopened.getByRole('button', { name: '确认支持对话 manual-b' }))
    expect(latest.providers[0].connections?.[1].modelOverrides?.['manual-b']?.supportsChat).toBe(true)
    expect(isProviderModelBindingUsable(latest, 'p1', 'manual-b', b.id)).toBe(true)
    expect(isProviderModelBindingUsable(latest, 'p1', 'manual-b', a.id)).toBe(false)
    fireEvent.click(reopened.getByRole('button', { name: '移除 shared-chat' }))
    expect(validateProviderStep(latest).ok).toBe(false)
    fireEvent.click(reopened.getByRole('button', { name: '移除 embedding-b' }))
    fireEvent.click(reopened.getByRole('button', { name: '移除 manual-b' }))
    await act(async () => { fireEvent.click(reopened.getByRole('button', { name: '获取模型列表 · Key 2' })) })
    expect(latest.providers[0].connections?.[1].enabledModels).toEqual([])
    expect(latest.providers[0].connections?.[1].enabledModelsConfigured).toBe(true)
    expect(reopened.getByRole('button', { name: '添加 shared-chat' })).toBeInTheDocument()
    expect(latest.defaultModels.chat).toEqual({ providerId: '', model: '' })
  })

  it('records the chat shortcut and keeps explicitly cleared shortcuts empty', () => {
    let latest: Settings = makeSettings({ closeChatHotkey: '' })
    function Setup() {
      const [settings, setSettings] = useState(latest)
      return <HotkeyStep t={i18n.zh} settings={settings} onChange={next => { latest = next; setSettings(next) }} />
    }
    render(<Setup />)
    const row = screen.getByText(i18n.zh.chatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    fireEvent.click(within(row).getByRole('button', { name: i18n.zh.hotkeyRecord }))
    fireEvent.keyDown(window, { key: 'u', code: 'KeyU', ctrlKey: true, shiftKey: true })
    expect(latest.chatHotkey).toBe('CommandOrControl+Shift+U')
    expect(latest.closeChatHotkey).toBe('')
    const closeField = screen.getByText(i18n.zh.closeChatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    expect(within(closeField).queryByRole('button', { name: i18n.zh.hotkeyClear })).not.toBeInTheDocument()
    fireEvent.click(within(row).getByRole('button', { name: i18n.zh.hotkeyClear }))
    expect(latest.chatHotkey).toBe('')
    expect(within(row).queryByRole('button', { name: i18n.zh.hotkeyClear })).not.toBeInTheDocument()
  })

  it('cancels recording on Escape without binding bare Esc to chat shortcuts', () => {
    let latest: Settings = makeSettings({
      chatHotkey: 'CommandOrControl+Shift+K',
      closeChatHotkey: 'CommandOrControl+Shift+W',
    })
    function Setup() {
      const [settings, setSettings] = useState(latest)
      return <HotkeyStep t={i18n.zh} settings={settings} onChange={next => { latest = next; setSettings(next) }} />
    }
    render(<Setup />)
    const chatRow = screen.getByText(i18n.zh.chatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    fireEvent.click(within(chatRow).getByRole('button', { name: i18n.zh.hotkeyRecord }))
    expect(within(chatRow).getByRole('button', { name: i18n.zh.hotkeyRecording })).toBeInTheDocument()
    fireEvent.keyDown(window, { key: 'Escape', code: 'Escape' })
    expect(latest.chatHotkey).toBe('CommandOrControl+Shift+K')
    expect(within(chatRow).getByRole('button', { name: i18n.zh.hotkeyRecord })).toBeInTheDocument()

    const closeRow = screen.getByText(i18n.zh.closeChatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    fireEvent.click(within(closeRow).getByRole('button', { name: i18n.zh.hotkeyRecord }))
    fireEvent.keyDown(window, { key: 'Escape', code: 'Escape' })
    expect(latest.closeChatHotkey).toBe('CommandOrControl+Shift+W')
    expect(within(closeRow).getByRole('button', { name: i18n.zh.hotkeyRecord })).toBeInTheDocument()
  })

  it('flags duplicate chat open/close hotkeys and ignores empty pairs', () => {
    const { rerender } = render(
      <HotkeyStep
        t={i18n.zh}
        settings={makeSettings({ chatHotkey: 'CommandOrControl+Shift+K', closeChatHotkey: 'CommandOrControl+Shift+K' })}
        onChange={vi.fn()}
      />,
    )
    const chatRow = screen.getByText(i18n.zh.chatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    const closeRow = screen.getByText(i18n.zh.closeChatHotkeyLabel, { selector: '.onboarding-field-label' }).closest('.onboarding-form-row') as HTMLElement
    expect(within(chatRow).getByText(i18n.zh.hotkeyConflictWith.replace('{partner}', i18n.zh.hotkeyScopeCloseChat))).toBeInTheDocument()
    expect(within(closeRow).getByText(i18n.zh.hotkeyConflictWith.replace('{partner}', i18n.zh.hotkeyScopeChat))).toBeInTheDocument()

    rerender(
      <HotkeyStep
        t={i18n.zh}
        settings={makeSettings({ chatHotkey: '', closeChatHotkey: '' })}
        onChange={vi.fn()}
      />,
    )
    expect(within(chatRow).queryByText(i18n.zh.hotkeyConflictWith.replace('{partner}', i18n.zh.hotkeyScopeCloseChat))).toBeNull()
    expect(within(closeRow).queryByText(i18n.zh.hotkeyConflictWith.replace('{partner}', i18n.zh.hotkeyScopeChat))).toBeNull()
  })

  it('rebinds defaultModels.chat automatically when replacing a removed model', async () => {
    vi.mocked(api.fetchModelCatalog).mockResolvedValueOnce({
      models: ['model-a', 'model-b'],
      displayNames: {},
      capabilities: {},
      modelInfo: { 'model-a': { purpose: 'chat', supportsChat: true }, 'model-b': { purpose: 'chat', supportsChat: true } },
    })
    let latest: Settings = makeSettings({
      providers: [makeProvider({ availableModels: ['model-a', 'model-b'], enabledModels: ['model-a'] })],
      defaultModels: {
        ...makeSettings().defaultModels,
        chat: { providerId: 'p1', model: 'model-a' },
      },
      chatProviderId: 'p1',
      chatModel: 'model-a',
    })
    function Setup() {
      const [settings, setSettings] = useState(latest)
      return (
        <ProviderSetupPanel
          t={i18n.zh}
          lang="zh"
          settings={settings}
          onChange={next => {
            setSettings(prev => {
              const resolved = typeof next === 'function' ? next(prev) : next
              latest = resolved
              return resolved
            })
          }}
        />
      )
    }
    render(<Setup />)
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: /选择模型/ })) })
    const dialog = screen.getByRole('dialog')
    fireEvent.click(within(dialog).getByRole('button', { name: '移除 model-a' }))
    expect(latest.defaultModels.chat.model).toBe('')
    fireEvent.click(within(dialog).getByRole('button', { name: '添加 model-b' }))
    expect(latest.defaultModels.chat).toEqual({ providerId: 'p1', model: 'model-b' })
    expect(latest.chatProviderId).toBe('p1')
    expect(latest.chatModel).toBe('model-b')
    expect(validateProviderStep(latest).ok).toBe(true)
  })

  it('reports chat search as enabled even when Lens search is off', () => {
    const settings = makeSettings({ providers: [makeProvider()] })
    settings.lens.webSearch = { enabled: false, provider: 'tavily', tavilyApiKey: 'key', exaApiKey: '', maxResults: 5, searchDepth: 'basic' }
    render(<DoneStep t={i18n.zh} lang="zh" settings={settings} />)
    const summary = within(screen.getByText(i18n.zh.onboardingDoneSectionModels).closest('.ob-block') as HTMLElement)
    const chatRow = summary.getByText(`${i18n.zh.webSearchChatSection} · ${i18n.zh.onboardingDoneWebSearch}`).closest('.onboarding-summary-row') as HTMLElement
    expect(within(chatRow).getByText(i18n.zh.enabled)).toBeInTheDocument()
    expect(summary.queryByText(`${i18n.zh.webSearchLensSection} · ${i18n.zh.onboardingDoneWebSearch}`)).toBeNull()
  })

  it('matches test feedback by provider id across cloned provider objects and ignores stale test responses after switching providers', async () => {
    let resolveTest!: (res: { success: boolean; error?: string }) => void
    vi.mocked(api.testProviderConnection).mockImplementationOnce(
      () => new Promise((resolve) => { resolveTest = resolve }),
    )

    const p1 = makeProvider({ id: 'p1', name: 'Provider One', apiKeys: ['sk-one'] })
    const p2 = makeProvider({ id: 'p2', name: 'Provider Two', apiKeys: ['sk-two'] })
    function Setup() {
      const [settings, setSettings] = useState(makeSettings({ providers: [p1, p2] }))
      return (
        <>
          <button
            type="button"
            onClick={() => setSettings((prev) => ({
              ...prev,
              providers: prev.providers.map((item) => ({ ...item })),
            }))}
          >
            Clone providers
          </button>
          <ProviderSetupPanel t={i18n.zh} lang="zh" settings={settings} onChange={setSettings} />
        </>
      )
    }

    render(<Setup />)
    fireEvent.click(screen.getByRole('button', { name: '测试连接' }))
    // Switch to p2 while p1's test is still in flight
    fireEvent.click(screen.getByRole('button', { name: 'Provider Two' }))
    await act(async () => { resolveTest({ success: true }) })
    expect(screen.queryByText(i18n.zh.connectionOk)).toBeNull()

    // Now test p2, then clone providers (changing object references) — feedback must remain visible
    vi.mocked(api.testProviderConnection).mockResolvedValueOnce({ success: true })
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: '测试连接' })) })
    expect(screen.getByText(i18n.zh.connectionOk)).toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'Clone providers' }))
    expect(screen.getByText(i18n.zh.connectionOk)).toBeInTheDocument()
  })
})
