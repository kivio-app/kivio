import { useState } from 'react'
import { fireEvent, render, screen, within } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import type { BotRuntimeSelection } from '../../api/botContracts'
import type { ModelProvider } from '../../api/tauri'
import { BotRuntimeFields } from './BotRuntimeFields'

vi.mock('../../api/settingsCache', async importOriginal => ({
  ...await importOriginal<typeof import('../../api/settingsCache')>(),
  peekSettings: () => ({ providers: [provider] }),
  subscribeSettings: () => () => undefined,
}))
vi.mock('../api', async importOriginal => ({
  ...await importOriginal<typeof import('../api')>(),
  chatApi: { detectExternalAgents: vi.fn().mockResolvedValue([]) },
}))

const provider: ModelProvider = {
  id: 'provider', name: 'Provider', enabled: true, availableModels: [], enabledModels: [],
  apiKeys: [], baseUrl: '', apiFormat: 'openai_chat',
  request: { proxyMode: 'inherit', customHeaders: [], cliIdentity: '', promptCacheRetention: 'none', cliIdentityVersion: '' },
  connections: ['First', 'Second'].map(label => ({
    id: label.toLowerCase(), label, enabled: true, apiKey: '', apiFormat: 'openai_chat',
    availableModels: ['shared-model'], enabledModels: ['shared-model'], enabledModelsConfigured: true,
    modelInfo: { 'shared-model': { supportsChat: true } },
  })),
}

it('displays and updates the pinned Bot source when two Keys expose the same model', () => {
  const saved = vi.fn()
  function Editor() {
    const [runtime, setRuntime] = useState<BotRuntimeSelection>({
      followDefault: false, agentRuntime: { kind: 'builtin' }, providerId: 'provider',
      model: 'shared-model', connectionId: 'second',
    })
    return <BotRuntimeFields value={runtime} label="Bot model" onChange={selection => {
      saved(selection)
      setRuntime(selection)
    }} />
  }

  render(<Editor />)
  const trigger = screen.getByRole('button', { name: 'Bot model' })
  expect(trigger).toHaveTextContent('shared-model · Second')
  fireEvent.click(trigger)
  const models = within(screen.getByRole('group', { name: provider.name }))
  expect(models.getByRole('button', { name: 'shared-model Second', current: true })).toBeInTheDocument()
  fireEvent.click(models.getByRole('button', { name: 'shared-model First' }))
  expect(saved).toHaveBeenLastCalledWith(expect.objectContaining({
    providerId: 'provider', model: 'shared-model', connectionId: 'first',
  }))
  expect(trigger).toHaveTextContent('shared-model · First')

  fireEvent.click(trigger)
  fireEvent.click(screen.getByRole('button', { name: 'Kivio 默认模型' }))
  expect(saved).toHaveBeenLastCalledWith(expect.objectContaining({
    followDefault: false, providerId: null, model: null, connectionId: null,
  }))
})
