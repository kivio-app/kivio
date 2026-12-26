import { fireEvent, screen } from '@testing-library/react'
import { expect, it, vi } from 'vitest'
import type { KnowledgeBaseConfig, ModelProvider } from '../api/tauri'
import { render } from '../test/renderWithNotices'
import { RetrievalPanel } from './RetrievalPanel'

it('keeps the model ID and source when changing the rerank connection', () => {
  const model = 'shared-rerank'
  const connections = ['first', 'second'].map((id) => ({
    id, label: id, apiKey: 'test-key', enabled: true, apiFormat: 'openai_chat',
    availableModels: [model], enabledModels: [model],
  }))
  const providers = [{ id: 'p', name: 'Provider', enabledModels: [model], connections }] as ModelProvider[]
  const config: KnowledgeBaseConfig = {
    hybridEnabled: true, weightVector: 1, weightKeyword: 1, topK: 5, chunkTokens: 480,
    rerankProviderId: 'p', rerankModel: model, candidateK: 60, rerankTopK: 20, minScore: 0,
  }
  const onChange = vi.fn()
  render(<RetrievalPanel lang="en" config={config} providers={providers} onChange={onChange} />)

  fireEvent.click(screen.getByRole('button', { name: 'Rerank model' }))
  expect(screen.getByRole('option', { name: 'Provider (first) - shared-rerank' })).toBeInTheDocument()
  fireEvent.click(screen.getByRole('option', { name: 'Provider (second) - shared-rerank' }))
  expect(onChange).toHaveBeenCalledWith({ ...config, rerankConnectionId: 'second' })
})
