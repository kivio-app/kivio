import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { api, type ModelProvider, type ProviderOAuthUsage, type Settings } from '../api/tauri'
import { ProviderUsageCard, ProviderUsageSummary } from './ProviderUsageCard'
import { makeProvider } from './tabs/testFixtures'
vi.mock('../api/tauri', async () => {
  const actual = await vi.importActual<typeof import('../api/tauri')>('../api/tauri')
  return { ...actual, api: { ...actual.api, providerOAuthUsage: vi.fn(), providerConnectionUsage: vi.fn() } }
})
const state = vi.hoisted(() => ({ settings: null as Settings | null }))
vi.mock('../api/settingsCache', () => ({ peekSettings: () => state.settings, subscribeSettings: () => () => {} }))
const baseProvider = makeProvider()
const account = (credentialId: string): typeof baseProvider => ({
  ...baseProvider,
  request: { ...baseProvider.request, oauth: { provider: 'kimi', credentialId } },
})
const provider = account('first-account')
const usage: ProviderOAuthUsage = { plan: null, fetchedAt: 1700000000, windows: [{ label: 'Weekly', usedPercent: 75, used: 75, limit: 100, resetsAt: 1700600000 }] }
const keyReading: ProviderOAuthUsage = {
  plan: null, windows: [], scope: 'key', fetchedAt: 1700000000, keyUsage: { totalCost: 1, unit: 'USD' },
}
const walletReading: ProviderOAuthUsage = {
  ...keyReading, scope: 'wallet', balances: [{ label: 'Shared wallet', amount: 21.31557148, currency: 'USD' }],
  keyUsage: { totalCost: 9, unit: 'USD' },
}
function savedGateway(id: string, connections = ['oa', 'ds']) {
  const gateway = makeProvider({
    id, baseUrl: 'https://example.test/relay/v1', apiKeys: [],
    connections: connections.map(key => ({
      id: key, label: key.toUpperCase(), enabled: true, apiKey: `fake-${key}`,
      apiFormat: baseProvider.apiFormat, availableModels: [], enabledModels: [],
    })),
  })
  state.settings = { providers: [gateway] } as Settings
  return gateway
}

beforeEach(() => {
  state.settings = null
  vi.resetAllMocks()
  vi.mocked(api.providerOAuthUsage).mockResolvedValue(usage)
})
afterEach(() => {
  vi.useRealTimers()
})

describe('ProviderUsageCard', () => {
  it('only discovers custom wallet usage from the matching saved configuration', async () => {
    const gateway = { ...baseProvider, id: 'saved-gateway', baseUrl: 'https://example.test/relay/v1', apiKeys: ['saved-key'] }
    const draft = { ...gateway, baseUrl: 'https://unrelated.test/v1', apiKeys: ['draft-key'] }
    state.settings = { providers: [gateway] } as Settings
    vi.mocked(api.providerConnectionUsage).mockResolvedValue({
      ...usage, scope: 'wallet', windows: [], balances: [{ label: 'Shared wallet', amount: 21.31557148, currency: 'USD' }],
      keyUsage: { totalCost: 0.00123456, unit: 'USD' },
    })
    const view = render(<ProviderUsageCard provider={draft} lang="en" />)
    expect(api.providerConnectionUsage).not.toHaveBeenCalled()
    expect(api.providerOAuthUsage).not.toHaveBeenCalled()
    view.rerender(<ProviderUsageCard provider={gateway} lang="en" />)
    expect(await screen.findByText('Shared wallet balance $21.31557148')).toBeInTheDocument()
    expect(screen.getByText('This key total $0.00123456')).toBeInTheDocument()
    expect(api.providerConnectionUsage).toHaveBeenCalledWith(gateway.id, null)
    view.rerender(<ProviderUsageCard provider={draft} lang="en" />)
    expect(screen.queryByText('Shared wallet balance $21.31557148')).not.toBeInTheDocument()
    expect(api.providerConnectionUsage).toHaveBeenCalledTimes(1)
    expect(api.providerOAuthUsage).not.toHaveBeenCalled()
  })
  it('retries a timed-out wallet discovery with capped backoff and reuses the result when switching keys', async () => {
    vi.useFakeTimers()
    const gateway = savedGateway('wallet-backoff')
    const delays = [30_000, 60_000, 120_000, 240_000, 300_000, 300_000]
    const query = vi.mocked(api.providerConnectionUsage)
    let attempts = 0
    query.mockImplementation(async (_, id) => {
      if (id !== 'ds') return keyReading
      if (++attempts <= delays.length) throw new Error('timeout')
      return walletReading
    })
    const view = render(<ProviderUsageCard provider={gateway} connectionId="oa" lang="en" />)
    await act(async () => {})
    expect(screen.getByText('This key total $1.00')).toBeInTheDocument()
    for (const [index, delay] of delays.entries()) {
      await act(async () => vi.advanceTimersByTimeAsync(delay - 1))
      expect(attempts).toBe(index + 1)
      await act(async () => vi.advanceTimersByTimeAsync(1))
      expect(attempts).toBe(index + 2)
    }
    expect(screen.getByText('Wallet source DS')).toBeInTheDocument()
    expect(screen.getByText('Shared wallet balance $21.31557148')).toBeInTheDocument()
    expect(screen.queryByText('This key total $9.00')).not.toBeInTheDocument()
    const calls = query.mock.calls.length
    view.rerender(<ProviderUsageCard provider={gateway} connectionId="ds" lang="en" />)
    expect(screen.getByText('This key total $9.00')).toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(calls)
  })

  it('manually rediscovers failed neighbors in series without rechecking known non-wallet or denied sources', async () => {
    const gateway = savedGateway('wallet-manual', ['oa', 'quota', 'denied', 'disabled', 'other', 'slow', 'ds'])
    const query = vi.mocked(api.providerConnectionUsage)
    const key = { ...keyReading, accountId: 'team' }
    let finish!: (data: ProviderOAuthUsage) => void
    let retry = false
    query.mockImplementation(async (_, id): Promise<ProviderOAuthUsage> => {
      if (id === 'denied') return { ...walletReading, accountId: 'team', balances: [], status: 'unauthorized' }
      if (id === 'disabled') return { ...walletReading, accountId: 'team', balances: [], accountStatus: 'disabled' }
      if (id === 'other') return { ...walletReading, accountId: 'another' }
      if (id === 'slow') {
        if (!retry) throw new Error('timeout')
        return new Promise<ProviderOAuthUsage>(resolve => { finish = resolve })
      }
      if (id === 'ds') return { ...walletReading, accountId: 'team', balances: retry ? walletReading.balances : undefined }
      return key
    })
    render(<ProviderUsageCard provider={gateway} connectionId="oa" lang="en" />)
    await act(async () => {})
    expect(query).toHaveBeenCalledTimes(7)
    expect(screen.getByText('Shared wallet balance --')).toBeInTheDocument()
    expect(screen.queryByText(/Shared wallet balance \$/)).not.toBeInTheDocument()
    retry = true
    query.mockClear()
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Refresh' })) })
    expect(query.mock.calls.map(([, id]) => id)).toEqual(['oa', 'slow'])
    await act(async () => finish(key))
    expect(query.mock.calls.map(([, id]) => id)).toEqual(['oa', 'slow', 'ds'])
    expect(screen.getByText('Shared wallet balance $21.31557148')).toBeInTheDocument()
    expect(screen.queryByText(/Wallet source/)).not.toBeInTheDocument()
  })

  it.each(['timeout', 'empty wallet'] as const)('keeps the wallet timestamp and stale notice after a %s until recovery', async failure => {
    const gateway = savedGateway('wallet-time-' + failure)
    const query = vi.mocked(api.providerConnectionUsage)
    const freshKey = { ...keyReading, fetchedAt: keyReading.fetchedAt + 120 }
    const time = (data: ProviderOAuthUsage) => new Date(data.fetchedAt * 1000).toLocaleTimeString()
    query.mockResolvedValueOnce(keyReading).mockResolvedValueOnce(walletReading).mockResolvedValueOnce(freshKey)
    if (failure === 'timeout') query.mockRejectedValueOnce(new Error('timeout'))
    else query.mockResolvedValueOnce({ ...walletReading, fetchedAt: freshKey.fetchedAt, balances: [] })
    render(<ProviderUsageCard provider={gateway} connectionId="oa" lang="zh" />)
    await screen.findByText('钱包来源 DS')
    const refresh = screen.getByRole('button', { name: '刷新' })
    await act(async () => { fireEvent.click(refresh) })
    expect(screen.getByText(/当前 Key 配额/)).toHaveTextContent(time(freshKey))
    expect(screen.getByText(/账户共享钱包/)).toHaveTextContent(time(walletReading))
    expect(screen.getByText(/账户共享钱包/)).not.toHaveTextContent(time(freshKey))
    expect(screen.getByText(/刷新失败，显示上次有效读数/)).toBeInTheDocument()
    const last = screen.getByText('共享钱包余额 US$21.31557148')
    expect(last).toHaveClass('text-muted-foreground')
    expect(last.querySelector('sup')).toHaveTextContent('*')
    expect(last.title).toContain(new Date(walletReading.fetchedAt * 1000).toLocaleString('zh'))
    let finish!: (data: ProviderOAuthUsage) => void
    query.mockResolvedValueOnce(freshKey).mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    await act(async () => { fireEvent.click(refresh) })
    expect(screen.getByText(/刷新失败，显示上次有效读数/)).toBeInTheDocument()
    expect(screen.getByText('*').tagName).toBe('SUP')
    const recovered = { ...walletReading, fetchedAt: freshKey.fetchedAt + 30 }
    await act(async () => finish(recovered))
    expect(screen.getByText(/账户共享钱包/)).toHaveTextContent(time(recovered))
    expect(screen.queryByText(/刷新失败/)).not.toBeInTheDocument()
    expect(screen.queryByText('*')).not.toBeInTheDocument()
  })

  it('loads Antigravity quota groups and preserves zero remaining', async () => {
    vi.mocked(api.providerOAuthUsage).mockResolvedValue({ ...usage, windows: [{ ...usage.windows[0], label: 'Gemini · Weekly', usedPercent: 100, used: null, limit: null, resetsAt: null, resetHint: 'Resets every week' }] })
    render(<ProviderUsageCard provider={{ ...provider, request: { ...provider.request, oauth: { provider: 'antigravity', credentialId: 'agy' } } }} lang="zh" />)
    expect(await screen.findByText('剩余 0%')).toBeInTheDocument()
    expect(screen.getByText('Resets every week')).toBeInTheDocument()
    expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '0')
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(1)
  })

  it('loads account limits and shows remaining rather than used percent', async () => {
    const view = render(<ProviderUsageCard provider={provider} lang="zh" />)
    expect(await screen.findByText('剩余 25%')).toBeInTheDocument()
    expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '25')
    view.unmount()
    render(<ProviderUsageCard provider={provider} lang="zh" />)
    expect(screen.getByText('剩余 25%')).toBeInTheDocument()
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(1)
  })
  it('shows unavailable data and errors without a misleading full bar', async () => {
    vi.mocked(api.providerOAuthUsage).mockResolvedValue({ ...usage, windows: [{ ...usage.windows[0], usedPercent: null, used: null }] })
    render(<ProviderUsageCard provider={account('no-percent')} lang="zh" />)
    expect(await screen.findByText('暂无比例')).toBeInTheDocument()
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
    vi.mocked(api.providerOAuthUsage).mockRejectedValue(new Error('network'))
    fireEvent.click(screen.getByRole('button', { name: '刷新' }))
    expect(screen.getByText('暂无比例')).toBeInTheDocument()
    expect(await screen.findByRole('alert')).toHaveTextContent('暂时无法获取')
    expect(screen.getByText('暂无比例')).toBeInTheDocument()
  })
  it('scopes snapshots and late refreshes to the credential that requested them', async () => {
    const first = account('original-account')
    const second = account('replacement-account')
    const view = render(<ProviderUsageCard provider={first} lang="zh" />)
    expect(await screen.findByText('剩余 25%')).toBeInTheDocument()

    let finish: (result: ProviderOAuthUsage) => void = () => {}
    vi.mocked(api.providerOAuthUsage)
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
      .mockResolvedValueOnce({ ...usage, windows: [{ ...usage.windows[0], usedPercent: 10 }] })
    fireEvent.click(screen.getByRole('button', { name: '刷新' }))
    expect(screen.getByText('剩余 25%')).toBeInTheDocument()
    view.rerender(<ProviderUsageCard provider={second} lang="zh" />)
    expect(screen.queryByText('剩余 25%')).not.toBeInTheDocument()
    expect(await screen.findByText('剩余 90%')).toBeInTheDocument()
    await act(async () => finish({ ...usage, windows: [{ ...usage.windows[0], usedPercent: 60 }] }))
    expect(screen.getByText('剩余 90%')).toBeInTheDocument()
  })
  it.each([
    ['endpoints', provider => ({ ...provider, baseUrl: `${provider.baseUrl}/relay` })],
    ['proxy modes', provider => ({ ...provider, request: { ...provider.request, proxyMode: 'direct' } })],
  ] satisfies [string, (provider: ModelProvider) => ModelProvider][])('keeps separate snapshots when the same credential uses different %s', async (change, update) => {
    const direct = account(`shared-account-${change}`)
    const proxied = update(direct)
    const view = render(<ProviderUsageCard provider={direct} lang="zh" />)
    expect(await screen.findByText('剩余 25%')).toBeInTheDocument()

    let finishDirect: (result: ProviderOAuthUsage) => void = () => {}
    vi.mocked(api.providerOAuthUsage)
      .mockImplementationOnce(() => new Promise(resolve => { finishDirect = resolve }))
      .mockResolvedValueOnce({ ...usage, windows: [{ ...usage.windows[0], usedPercent: 10 }] })
    fireEvent.click(screen.getByRole('button', { name: '刷新' }))
    view.rerender(<ProviderUsageCard provider={proxied} lang="zh" />)
    expect(screen.queryByText('剩余 25%')).not.toBeInTheDocument()
    expect(await screen.findByText('剩余 90%')).toBeInTheDocument()

    await act(async () => finishDirect({ ...usage, windows: [{ ...usage.windows[0], usedPercent: 60 }] }))
    expect(screen.getByText('剩余 90%')).toBeInTheDocument()
    view.rerender(<ProviderUsageCard provider={direct} lang="zh" />)
    expect(screen.getByText('剩余 40%')).toBeInTheDocument()
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(3)
  })
  it('reads GLM Coding Plan quota with the selected API key', async () => {
    vi.mocked(api.providerOAuthUsage).mockResolvedValue({ plan: 'Lite', fetchedAt: 1700000000, windows: [
      { label: '5h', usedPercent: 20, used: null, limit: null, resetsAt: null },
      { label: 'MCP · Monthly', usedPercent: 4, used: 4, limit: 100, resetsAt: null },
    ] })
    const glm = { ...baseProvider, baseUrl: 'https://open.bigmodel.cn/api/coding/paas/v4', apiKeys: ['first', 'second'], disabledKeyIndices: [0] }
    const view = render(<ProviderUsageCard provider={glm} lang="zh" />)
    expect(await screen.findByText('5 小时额度')).toBeInTheDocument()
    expect(screen.getByText('MCP 每月额度')).toBeInTheDocument()
    expect(screen.getByText('Lite')).toBeInTheDocument()
    view.rerender(<ProviderUsageCard provider={{ ...glm, disabledKeyIndices: [] }} lang="zh" />)
    await screen.findByText('5 小时额度')
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(2)
    view.unmount()
    render(<ProviderUsageSummary provider={{ ...glm, disabledKeyIndices: [] }} lang="zh" />)
    expect(screen.getByText('剩余 80%')).toBeInTheDocument()
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(2)
  })
  it('skips pay-as-you-go GLM endpoints and providers without a key', () => {
    render(<>
      <ProviderUsageCard provider={{ ...baseProvider, baseUrl: 'https://open.bigmodel.cn/api/paas/v4', apiKeys: ['key'] }} lang="zh" />
      <ProviderUsageSummary provider={{ ...baseProvider, baseUrl: 'https://api.z.ai/api/coding/paas/v4', apiKeys: [' '] }} lang="zh" />
    </>)
    expect(api.providerOAuthUsage).not.toHaveBeenCalled()
  })
  it('never fetches unsupported or disconnected accounts and ignores stale responses', async () => {
    let finish!: (result: ProviderOAuthUsage) => void
    vi.mocked(api.providerOAuthUsage).mockImplementation(() => new Promise(resolve => { finish = resolve }))
    const view = render(<ProviderUsageCard provider={account('disconnected-account')} lang="zh" />)
    view.rerender(<ProviderUsageCard provider={{ ...provider, request: { ...provider.request, oauth: { provider: 'chatgpt' } } }} lang="zh" />)
    await act(async () => finish(usage))
    expect(screen.queryByRole('region')).not.toBeInTheDocument()
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(1)
    view.rerender(<ProviderUsageCard provider={{ ...provider, request: { ...provider.request, oauth: { provider: 'antigravity' } } }} lang="zh" />)
    expect(api.providerOAuthUsage).toHaveBeenCalledTimes(1)
  })
})
