import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { api, type ProviderConnection, type ProviderOAuthUsage, type Settings } from '../../api/tauri'
import { WorkspaceUsageSection, WorkspaceUsageSummary, type WorkspaceUsageSource } from './WorkspaceUsageSection'

const state = vi.hoisted(() => ({ settings: null as Settings | null, listeners: new Set<() => void>() }))
vi.mock('../../api/settingsCache', () => ({
  peekSettings: () => state.settings,
  getSettingsCached: async () => state.settings,
  subscribeSettings: (listener: () => void) => {
    state.listeners.add(listener)
    return () => state.listeners.delete(listener)
  },
}))
vi.mock('../../api/tauri', async importOriginal => {
  const actual = await importOriginal<typeof import('../../api/tauri')>()
  return { ...actual, api: { ...actual.api, providerConnectionUsage: vi.fn(), providerOAuthUsage: vi.fn() } }
})
vi.mock('../useChatCliAccountScope', () => ({ useChatCliAccountScope: () => null }))
vi.mock('../../api/useCliAccount', () => ({ useCliAccount: () => ({ account: null, error: null, loading: false }) }))

const source: WorkspaceUsageSource = {
  providerId: '', connectionId: null, externalAgentId: null, externalAccount: false, conversation: null,
}
const wallet = (amount: number, accountId?: string): ProviderOAuthUsage => ({
  plan: null, fetchedAt: 1700000000, scope: 'wallet', windows: [], accountId,
  balances: [{ label: 'Shared wallet', currency: 'USD', amount }],
})
const costs = (totalCost: number, accountId?: string): ProviderOAuthUsage => ({
  plan: null, fetchedAt: 1700000000, scope: 'key', windows: [], accountId, keyUsage: { totalCost, unit: 'USD' },
})
const unsupported: ProviderOAuthUsage = { plan: null, fetchedAt: 1700000000, windows: [], status: 'unsupported' }
let providerSerial = 0

function connection(id: string, label: string, opts: Partial<ProviderConnection> = {}): ProviderConnection {
  return {
    id, label, enabled: true, apiKey: 'fake-' + id, apiFormat: 'openai_chat', availableModels: [], enabledModels: [], ...opts,
  }
}

function setup(connections = [connection('a', 'Team A', { usageProvider: 'sub2api' })]) {
  const providerId = 'usage-test-' + ++providerSerial
  const provider: Settings['providers'][number] = {
    id: providerId, name: 'Test Provider', enabled: true, baseUrl: 'https://example.test/relay/v1beta', apiFormat: 'openai_chat',
    apiKeys: [], availableModels: [], enabledModels: [],
    connections,
    request: { proxyMode: 'direct', customHeaders: [], promptCacheRetention: 'short', cliIdentity: '', cliIdentityVersion: '' },
  }
  state.settings = { providers: [provider] } as Settings
  return { provider, source: { ...source, providerId, connectionId: 'a' } }
}

const query = vi.mocked(api.providerConnectionUsage)
let visibility: 'hidden' | 'visible' = 'visible'

beforeEach(() => {
  query.mockReset()
  vi.mocked(api.providerOAuthUsage).mockReset()
  visibility = 'visible'
  vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibility)
})
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('workspace usage', () => {
  it('deduplicates summary and details, refreshes them together and never totals shared wallets', async () => {
    const { source } = setup()
    query.mockResolvedValueOnce(wallet(12)).mockResolvedValueOnce(wallet(14))
    render(<>
      <div data-testid="summary"><WorkspaceUsageSummary source={source} active lang="en" /></div>
      <div data-testid="detail"><WorkspaceUsageSection source={source} active lang="en" /></div>
    </>)
    const summary = within(screen.getByTestId('summary'))
    const detail = within(screen.getByTestId('detail'))
    expect(await summary.findByText('Wallet US$12.0')).toBeInTheDocument()
    expect(detail.getByText('Shared wallet balance $12.00')).toBeInTheDocument()
    expect(detail.getByText('Test Provider · Team A')).toBeInTheDocument()
    expect(detail.getByText('Shared account wallet')).toBeInTheDocument()
    expect(query.mock.calls).toEqual([[source.providerId, 'a']])
    fireEvent.click(detail.getByRole('button', { name: 'Refresh usage' }))
    expect(await summary.findByText('Wallet US$14.0')).toBeInTheDocument()
    expect(detail.getByText('Shared wallet balance $14.00')).toBeInTheDocument()
    expect(query.mock.calls).toEqual([[source.providerId, 'a'], [source.providerId, 'a']])
    expect(api.providerOAuthUsage).not.toHaveBeenCalled()
  })

  it('drops late and cached readings when the selected connection or its configured key changes', async () => {
    const { source, provider } = setup([
      connection('a', 'Team A'), connection('b', 'Team B', { baseUrl: 'https://example.test/isolated/v1' }),
    ])
    let resolveA!: (value: ProviderOAuthUsage) => void
    let resolveB!: (value: ProviderOAuthUsage) => void
    query.mockImplementationOnce(() => new Promise(resolve => { resolveA = resolve }))
      .mockResolvedValueOnce(wallet(0))
      .mockImplementationOnce(() => new Promise(resolve => { resolveB = resolve }))
    const view = render(<WorkspaceUsageSection source={source} active lang="en" />)
    await waitFor(() => expect(query).toHaveBeenCalledWith(source.providerId, 'a'))
    view.rerender(<WorkspaceUsageSection source={{ ...source, connectionId: 'b' }} active lang="en" />)
    expect(await screen.findByText('Shared wallet balance $0.00')).toBeInTheDocument()
    await act(async () => resolveA(wallet(98)))
    expect(screen.queryByText('Shared wallet balance $98.00')).not.toBeInTheDocument()

    const next = (provider.connections ?? []).map(item => item.id === 'b' ? { ...item, apiKey: 'fake-rotated-b' } : item)
    act(() => {
      state.settings = { providers: [{ ...provider, connections: next }] } as Settings
      state.listeners.forEach(notify => notify())
    })
    expect(screen.queryByText('Shared wallet balance $0.00')).not.toBeInTheDocument()
    await waitFor(() => expect(query).toHaveBeenCalledTimes(3))
    await act(async () => resolveB(wallet(6)))
    expect(screen.getByText('Test Provider · Team B')).toBeInTheDocument()
    expect(screen.getByText('Shared wallet balance $6.00')).toBeInTheDocument()
  })

  it('keeps a visible wallet while loading and after a failed first request, without confusing zero with no data', async () => {
    const { source } = setup([connection('a', 'OA')])
    let fail!: (error: Error) => void
    query.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject })).mockResolvedValueOnce(wallet(0))
    render(<>
      <WorkspaceUsageSummary source={source} active lang="zh" />
      <WorkspaceUsageSection source={source} active lang="zh" />
    </>)
    expect(screen.getByText('钱包 ···')).toBeInTheDocument()
    expect(screen.getByText('共享钱包余额 ···')).toBeInTheDocument()
    await act(async () => fail(new Error('offline')))
    expect(screen.getByText('钱包 --')).toBeInTheDocument()
    expect(screen.getByText('共享钱包余额 --')).toBeInTheDocument()
    expect(screen.queryByText(/US\$0/)).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: '刷新用量' }))
    expect(await screen.findByText('钱包 US$0.0')).toBeInTheDocument()
    expect(screen.queryByText('*')).not.toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(2)
  })

  it.each(['unsupported', 'unauthorized'] as const)('keeps a wallet placeholder for unconfirmed %s gateways and skips invalid connections', async status => {
    const { source } = setup([connection('a', 'OA'), connection('b', 'Disabled', { enabled: false })])
    query.mockResolvedValue({ ...unsupported, status })
    const view = render(<WorkspaceUsageSection source={source} active lang="en" />)
    await waitFor(() => expect(query.mock.calls).toEqual([[source.providerId, 'a']]))
    expect(await screen.findByText('Shared wallet balance --')).toBeInTheDocument()
    expect(screen.queryByText('This source does not support usage queries')).not.toBeInTheDocument()
    expect(screen.queryByText('Usage access was denied for this source')).not.toBeInTheDocument()
    view.rerender(<WorkspaceUsageSection source={{ ...source, connectionId: 'missing' }} active lang="en" />)
    expect(screen.getByText('The selected connection is unavailable')).toBeInTheDocument()
    view.rerender(<WorkspaceUsageSection source={{ ...source, connectionId: 'b' }} active lang="en" />)
    expect(screen.getByText('The selected connection is unavailable')).toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(1)
  })

  it.each([null, 'sub2api'] as const)('shows DS wallet before selecting DS with legacy source hint %s', async hint => {
    const { source } = setup([
      connection('a', 'OA'),
      connection('b', 'Claude', { apiFormat: 'anthropic_messages', baseUrl: 'https://example.test/relay/v1/messages' }),
      connection('c', 'DS', { usageProvider: hint }),
    ])
    query.mockImplementation(async (_provider, id) => id === 'c'
      ? { ...wallet(21.31557148), keyUsage: { totalCost: 0.00009874, unit: 'USD' } }
      : costs(id === 'a' ? 0.01234567 : 0.00043567))
    const show = (connectionId: string) => <>
      <WorkspaceUsageSummary source={{ ...source, connectionId }} active lang="en" />
      <WorkspaceUsageSection source={{ ...source, connectionId }} active lang="en" />
    </>
    const view = render(show('a'))
    expect(await screen.findByText('Wallet US$21.3 · DS')).toBeInTheDocument()
    expect(screen.getByText('Shared wallet balance $21.31557148')).toBeInTheDocument()
    expect(screen.getByText('This key total $0.01234567')).toBeInTheDocument()
    expect(screen.queryByText('This key total $0.00009874')).not.toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(3)
    view.rerender(show('b'))
    expect(screen.getByText('Wallet US$21.3 · DS')).toBeInTheDocument()
    expect(screen.getByText('This key total $0.00043567')).toBeInTheDocument()
    view.rerender(show('c'))
    expect(screen.getByText('Wallet US$21.3 · DS')).toBeInTheDocument()
    expect(screen.getByText('This key total $0.00009874')).toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(3)
  })

  it('keeps the last shared balance marked before its source when both requests fail, but not after access is revoked', async () => {
    const { source } = setup([connection('a', 'OA'), connection('b', 'DS')])
    let offline = false
    let denied = false
    query.mockImplementation(async (_, id) => {
      if (denied && id === 'a') return { ...unsupported, status: 'unauthorized' }
      if (offline) throw new Error('offline')
      return id === 'a' ? costs(0.01) : wallet(21.3)
    })
    render(<>
      <WorkspaceUsageSummary source={source} active lang="zh" />
      <WorkspaceUsageSection source={source} active lang="zh" />
    </>)
    expect(await screen.findByText('钱包 US$21.3 · DS')).toBeInTheDocument()
    const refresh = screen.getByRole('button', { name: '刷新用量' })
    offline = true
    await act(async () => { fireEvent.click(refresh) })
    const last = screen.getByText('钱包 US$21.3 · DS')
    expect(last).toHaveTextContent('钱包 US$21.3* · DS')
    expect(last).toHaveClass('text-muted-foreground')
    expect(screen.getByText('共享钱包余额 US$21.30').querySelector('sup')).toHaveTextContent('*')
    denied = true
    await act(async () => { fireEvent.click(refresh) })
    expect(screen.getByText('钱包 --')).toBeInTheDocument()
    expect(screen.queryByText(/US\$21/)).not.toBeInTheDocument()
    expect(screen.getByText('无权查询此来源的额度', { selector: 'p' })).toBeInTheDocument()
  })

  it('uses explicit account identity to associate a wallet and respects denied or exhausted keys', async () => {
    const { source } = setup([
      connection('a', 'OA'), connection('b', 'DS'), connection('c', 'Separate account'),
      connection('d', 'Denied'), connection('e', 'Exhausted'),
    ])
    query.mockImplementation(async (_provider, id) => {
      if (id === 'b') return wallet(21.35, 'same')
      if (id === 'c') return costs(0.01, 'other')
      if (id === 'd') return { ...unsupported, status: 'unauthorized' }
      if (id === 'e') return { ...costs(0.02, 'same'), accountStatus: 'exhausted' }
      return costs(0.01, 'same')
    })
    const show = (connectionId: string) => <WorkspaceUsageSummary source={{ ...source, connectionId }} active lang="en" />
    const view = render(show('a'))
    expect(await screen.findByText('Wallet US$21.4')).toBeInTheDocument()
    await waitFor(() => expect(query).toHaveBeenCalledTimes(5))
    view.rerender(show('c'))
    expect(screen.queryByText('Wallet US$21.4')).not.toBeInTheDocument()
    view.rerender(show('d'))
    expect(screen.getByText('Usage access was denied for this source')).toBeInTheDocument()
    expect(screen.queryByText('Wallet US$21.4')).not.toBeInTheDocument()
    view.rerender(show('e'))
    expect(screen.getByText('Quota exhausted')).toBeInTheDocument()
    expect(screen.queryByText('Wallet US$21.4')).not.toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(5)
  })

  it('retries an empty neighboring wallet in the foreground and keeps its last zero balance until recovery', async () => {
    vi.useFakeTimers()
    const { source } = setup([connection('a', 'OA'), connection('b', 'DS')])
    const zero = wallet(0, 'same')
    const empty = { ...zero, balances: [], fetchedAt: zero.fetchedAt + 60 }
    const recovered = { ...wallet(7, 'same'), fetchedAt: zero.fetchedAt + 90 }
    let response: ProviderOAuthUsage = empty
    query.mockImplementation(async (_, id) => id === 'a' ? costs(0.01, 'same') : response)
    const walletCalls = () => query.mock.calls.filter(([, id]) => id === 'b').length
    render(<>
      <WorkspaceUsageSummary source={source} active lang="en" />
      <WorkspaceUsageSection source={source} active lang="en" />
    </>)
    await act(async () => {})
    expect(screen.getByText('Wallet --')).toBeInTheDocument()
    expect(screen.getByText('Shared wallet balance --')).toBeInTheDocument()
    expect(walletCalls()).toBe(1)

    response = zero
    await act(async () => vi.advanceTimersByTimeAsync(29_999))
    expect(walletCalls()).toBe(1)
    await act(async () => vi.advanceTimersByTimeAsync(1))
    expect(walletCalls()).toBe(2)
    expect(screen.getByText('Wallet US$0.0')).toHaveClass('text-foreground')

    response = empty
    await act(async () => vi.advanceTimersByTimeAsync(60_000))
    expect(walletCalls()).toBe(3)
    const last = screen.getByText('Wallet US$0.0')
    expect(last).toHaveClass('text-muted-foreground')
    expect(last.querySelector('sup')).toHaveTextContent('*')
    expect(last.title).toContain(new Date(zero.fetchedAt * 1000).toLocaleString('en'))
    expect(last.title).not.toContain(new Date(empty.fetchedAt * 1000).toLocaleString('en'))
    expect(screen.getByText('Shared wallet balance $0.00').querySelector('sup')).toHaveTextContent('*')

    visibility = 'hidden'
    fireEvent(document, new Event('visibilitychange'))
    response = recovered
    await act(async () => vi.advanceTimersByTimeAsync(31_000))
    expect(walletCalls()).toBe(3)
    visibility = 'visible'
    await act(async () => { fireEvent(document, new Event('visibilitychange')) })
    expect(walletCalls()).toBe(4)
    const fresh = screen.getByText('Wallet US$7.0')
    expect(fresh).toHaveClass('text-foreground')
    expect(fresh.title).toContain(new Date(recovered.fetchedAt * 1000).toLocaleString('en'))
    expect(screen.getByText('Shared wallet balance $7.00')).toBeInTheDocument()
    expect(screen.queryByText('*')).not.toBeInTheDocument()
  })

  it.each([
    ['a different account', { accountId: 'other' }],
    ['denied access', { status: 'unauthorized' }],
    ['a disabled account', { accountStatus: 'disabled' }],
  ] satisfies [string, Partial<ProviderOAuthUsage>][])('clears the previous wallet for empty responses reporting %s', async (_, next) => {
    const { source } = setup([connection('a', 'OA'), connection('b', 'DS')])
    let response = wallet(12, 'same')
    query.mockImplementation(async (_, id) => id === 'a' ? costs(0.01, 'same') : response)
    render(<WorkspaceUsageSection source={source} active lang="en" />)
    expect(await screen.findByText('Shared wallet balance $12.00')).toBeInTheDocument()

    const refresh = screen.getByRole('button', { name: 'Refresh usage' })
    response = { ...response, balances: [], ...next }
    await act(async () => { fireEvent.click(refresh) })
    expect(screen.getByText('Shared wallet balance --')).toBeInTheDocument()
    expect(screen.queryByText('Shared wallet balance $12.00')).not.toBeInTheDocument()
    expect(query.mock.calls.filter(([, id]) => id === 'b')).toHaveLength(2)

    response = { ...wallet(12, 'same'), balances: [] }
    await act(async () => { fireEvent.click(refresh) })
    expect(screen.getByText('Shared wallet balance --')).toBeInTheDocument()
    expect(screen.queryByText('Shared wallet balance $12.00')).not.toBeInTheDocument()
    expect(query.mock.calls.filter(([, id]) => id === 'b')).toHaveLength('accountId' in next ? 3 : 2)
  })

  it.each([64, 65, 66])('keeps current Key and wallet readings stable while probing %s same-gateway connections', async count => {
    const neighbors = Array.from({ length: count - 1 }, (_, index) => connection(`neighbor-${index}`, `Neighbor ${index}`))
    const { provider, source } = setup([connection('a', 'Current key'), ...neighbors])
    const walletId = neighbors[neighbors.length - 1].id
    const queried = new Set<string | null>()
    query.mockImplementation(async (_provider, id) => {
      // 若出现重复查询就停在等待状态，让界面断言稳定复现身份被逐出的故障。
      if (queried.has(id)) return new Promise(() => {})
      queried.add(id)
      return id === walletId ? wallet(24, 'shared') : costs(id === 'a' ? 0.42 : 9, 'shared')
    })
    const show = (connectionId: string) => <>
      <WorkspaceUsageSummary source={{ ...source, connectionId }} active lang="en" />
      <WorkspaceUsageSection source={{ ...source, connectionId }} active lang="en" />
    </>
    const view = render(show('a'))
    expect(await screen.findByText('Wallet US$24.0')).toBeInTheDocument()
    expect(screen.getByText('This key total $0.42')).toBeInTheDocument()
    act(() => {
      state.settings = { providers: [{ ...provider, name: 'Renamed provider' }] } as Settings
      state.listeners.forEach(notify => notify())
    })
    view.rerender(show(walletId))
    expect(screen.getByText('Wallet US$24.0')).toBeInTheDocument()
    view.rerender(show('a'))
    expect(screen.getByText('This key total $0.42')).toBeInTheDocument()
    expect(query.mock.calls.map(([, id]) => id)).toEqual(['a', ...neighbors.map(item => item.id)])
    view.unmount()
    fireEvent.focus(window)
    fireEvent(document, new Event('visibilitychange'))
    expect(query).toHaveBeenCalledTimes(count)
  })

  it('never merges identical amounts on the same gateway or probes other endpoints and providers', async () => {
    const { source, provider } = setup([
      connection('a', 'OA'), connection('b', 'Team A'), connection('c', 'Team B'),
      connection('d', 'Different upstream', { baseUrl: 'https://example.test/another-tenant/v1' }),
    ])
    state.settings = { providers: [provider, { ...provider, id: 'other-provider' }] } as Settings
    query.mockImplementation(async (_provider, id) => id === 'a' ? costs(0.01) : wallet(21.31557148))
    const view = render(<WorkspaceUsageSummary source={source} active lang="en" />)
    await waitFor(() => expect(query.mock.calls.map(([, id]) => id)).toEqual(['a', 'b', 'c']))
    await act(async () => {})
    expect(screen.queryByText(/Wallet US\$21/)).not.toBeInTheDocument()
    expect(screen.getByText('Wallet --')).toBeInTheDocument()
    view.rerender(<WorkspaceUsageSummary source={{ ...source, connectionId: 'c' }} active lang="en" />)
    expect(screen.getByText('Wallet US$21.3 · Team B')).toBeInTheDocument()
    expect(query.mock.calls.every(([id]) => id === source.providerId)).toBe(true)
  })

  it.each([
    ['unsupported', 'This source does not support usage queries'],
    ['unauthorized', 'Usage access was denied for this source'],
  ] as const)('displays %s separately from an unknown amount', async (status, message) => {
    const { source } = setup()
    query.mockResolvedValueOnce({ plan: null, fetchedAt: 1700000000, windows: [], status })
    render(<WorkspaceUsageSection source={source} active lang="en" />)
    expect(await screen.findByText(message)).toBeInTheDocument()
    expect(screen.queryByText('No quota data returned by the provider')).not.toBeInTheDocument()
  })

  it('shows the billing scope, currency and Key costs without inventing missing usage', async () => {
    const { source } = setup()
    query.mockResolvedValueOnce({
      plan: 'Pro', fetchedAt: 1700000000, scope: 'subscription', accountStatus: 'expired', expiresAt: 1690000000,
      windows: [{ label: 'Weekly', usedPercent: null, used: null, limit: 50, resetsAt: null, unit: 'USD' }],
      keyUsage: { unit: 'USD', todayCost: 0, totalCost: 1.25 },
    })
    render(<WorkspaceUsageSection source={source} active lang="en" />)
    expect(await screen.findByText('Shared subscription quota · Pro · Expired')).toBeInTheDocument()
    expect(screen.getByText('Limit $50.00')).toBeInTheDocument()
    expect(screen.getByText('This key today $0.00')).toBeInTheDocument()
    expect(screen.getByText('This key total $1.25')).toBeInTheDocument()
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
  })

  it('refreshes expired readings only in the foreground and backs off failed requests', async () => {
    vi.useFakeTimers()
    const { source } = setup()
    query.mockResolvedValueOnce(wallet(10)).mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce(wallet(11))
    render(<WorkspaceUsageSummary source={source} active lang="en" />)
    await act(async () => {})
    expect(screen.getByText('Wallet US$10.0')).toBeInTheDocument()
    visibility = 'hidden'
    fireEvent(document, new Event('visibilitychange'))
    await act(async () => vi.advanceTimersByTimeAsync(61_000))
    expect(query).toHaveBeenCalledTimes(1)
    visibility = 'visible'
    await act(async () => { fireEvent(document, new Event('visibilitychange')) })
    const last = screen.getByText('Wallet US$10.0')
    expect(last).toHaveClass('text-muted-foreground')
    expect(last.querySelector('sup')).toHaveTextContent('*')
    expect(last.title).toContain(new Date(wallet(10).fetchedAt * 1000).toLocaleString('en'))
    expect(last.title).toContain('last successful reading')
    fireEvent.focus(window)
    await act(async () => vi.advanceTimersByTimeAsync(29_999))
    expect(query).toHaveBeenCalledTimes(2)
    await act(async () => vi.advanceTimersByTimeAsync(1))
    expect(screen.getByText('Wallet US$11.0')).toBeInTheDocument()
    expect(screen.queryByText('*')).not.toBeInTheDocument()
    expect(query).toHaveBeenCalledTimes(3)
  })
})
