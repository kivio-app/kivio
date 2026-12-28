import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { api } from '../api/tauri'
import { ProviderModelTestModal } from './ProviderModelTestModal'
import { MODEL_TEST_CONCURRENCY } from '../components/providerModelTestPool'
import { makeProvider } from './tabs/testFixtures'
import { createProviderRequestDraft } from './public/providerDraft'

vi.mock('../api/tauri', async importOriginal => ({
  ...await importOriginal<typeof import('../api/tauri')>(),
  api: {
    testProviderConnection: vi.fn(),
  },
}))

vi.mock('../components/ModelIcon', () => ({
  ModelIcon: () => null,
}))

describe('ProviderModelTestModal', () => {
  it('does not fire every selected model at once', async () => {
    const user = userEvent.setup()
    let inflight = 0
    let peak = 0
    vi.mocked(api.testProviderConnection).mockImplementation(async () => {
      inflight += 1
      peak = Math.max(peak, inflight)
      await new Promise((r) => setTimeout(r, 20))
      inflight -= 1
      return { success: true }
    })

    const models = Array.from({ length: 14 }, (_, i) => `m${i}`)
    render(
      <ProviderModelTestModal
        provider={makeProvider({
          enabledModels: models,
          modelInfo: Object.fromEntries(models.map(model => [model, { supportsChat: true }])),
        })}
        lang="zh"
        onClose={() => {}}
      />,
    )

    await user.click(screen.getByRole('button', { name: /开始测试/ }))
    await waitFor(() => {
      expect(api.testProviderConnection).toHaveBeenCalledTimes(14)
    })
    expect(peak).toBeLessThanOrEqual(MODEL_TEST_CONCURRENCY)
    expect(peak).toBeGreaterThan(1)
  })

  it('sends each refreshed protocol metadata for the same unsaved auto connection', async () => {
    vi.mocked(api.testProviderConnection).mockClear().mockResolvedValue({ success: true })
    const user = userEvent.setup()
    render(<ProviderModelTestModal provider={makeProvider({
      modelInfo: { 'gemini-chat': { supportsChat: true, advertisedProtocols: ['gemini'] } },
      connections: [{
        id: 'draft', label: '', apiKey: 'fixture-draft', apiFormat: 'auto', enabled: true,
        availableModels: ['gemini-chat', 'gateway-reasoning', 'gateway-plain'],
        enabledModels: ['gemini-chat', 'gateway-reasoning', 'gateway-plain'],
        modelInfo: {
          'gemini-chat': { supportsChat: true, advertisedProtocols: ['openai_chat'] },
          'gateway-reasoning': { supportsChat: true, advertisedProtocols: ['openai_responses'] },
          'gateway-plain': { supportsChat: true },
        },
      }],
    })} lang="zh" onClose={() => {}} />)

    await user.click(screen.getByRole('button', { name: '开始测试' }))
    expect(api.testProviderConnection).toHaveBeenCalledTimes(3)
    for (const [model, advertisedProtocols] of [
      ['gemini-chat', ['openai_chat']],
      ['gateway-reasoning', ['openai_responses']],
      ['gateway-plain', undefined],
    ] as const) {
      expect(api.testProviderConnection).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({
        model, advertisedProtocols, connectionId: 'draft', apiFormat: 'auto', apiKeys: ['fixture-draft'],
      }))
    }
  })

  it('tests the OAuth directory as one source after switching from API keys', async () => {
    vi.mocked(api.testProviderConnection).mockClear().mockResolvedValue({ success: true })
    const user = userEvent.setup()
    render(<ProviderModelTestModal provider={makeProvider({
      enabledModels: ['oauth-model'],
      modelInfo: { 'oauth-model': { supportsChat: true } },
      request: createProviderRequestDraft('chatgpt'),
      connections: [{
        id: 'old-key', label: '', apiKey: 'fixture-old', apiFormat: 'openai_chat', enabled: true,
        availableModels: ['old-model'], enabledModels: ['old-model'],
        modelInfo: { 'old-model': { supportsChat: true } },
      }],
    })} lang="zh" onClose={() => {}} />)

    expect(screen.queryByRole('checkbox', { name: /old-model/ })).toBeNull()
    await user.click(screen.getByRole('button', { name: '开始测试' }))
    expect(api.testProviderConnection).toHaveBeenCalledTimes(1)
    expect(api.testProviderConnection).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({
      model: 'oauth-model', connectionId: undefined,
    }))
  })

  it('tests same-name models against their own unsaved protocol, address and key', async () => {
    vi.mocked(api.testProviderConnection).mockClear().mockResolvedValue({ success: true })
    const user = userEvent.setup()
    render(<ProviderModelTestModal provider={makeProvider({ connections: [
      { id: 'a', label: 'Team A', apiKey: 'fixture-a', apiFormat: 'openai_chat', enabled: true,
        availableModels: ['shared'], enabledModels: ['shared'], modelInfo: { shared: { supportsChat: true } } },
      { id: 'b', label: 'Team B', apiKey: 'fixture-b', apiFormat: 'gemini', enabled: true,
        baseUrl: 'https://team-b.test', availableModels: ['shared'], enabledModels: ['shared'],
        modelInfo: { shared: { supportsChat: true } } },
    ] })} lang="zh" onClose={() => {}} />)

    await user.click(screen.getByRole('checkbox', { name: 'shared · Team A' }))
    await user.click(screen.getByRole('button', { name: '开始测试' }))
    expect(api.testProviderConnection).toHaveBeenCalledTimes(1)
    expect(api.testProviderConnection).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({
      connectionId: 'b', apiFormat: 'gemini', apiKeys: ['fixture-b'], baseUrl: 'https://team-b.test', model: 'shared',
    }))
  })

})
