import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'
import { ProviderModelsPicker, type ProviderModelsPickerLabels } from './ProviderModelsPicker'
import { makeProvider } from './tabs/testFixtures'
import { applyModelDatabaseSnapshot, getModelDatabaseSnapshot } from '../data/modelMatching'

vi.mock('../components/ModelIcon', () => ({
  ModelIcon: () => null,
}))

const originalCatalog = getModelDatabaseSnapshot()
beforeAll(() => applyModelDatabaseSnapshot({
  ...originalCatalog,
  revision: originalCatalog.revision + 1,
  database: {
    ...originalCatalog.database,
    'kimi-code/k3': { displayName: 'Fixture Standard' },
    'kimi-code/k3-256k': { displayName: 'Fixture Extended' },
  },
}))
afterAll(() => applyModelDatabaseSnapshot({
  ...originalCatalog,
  revision: getModelDatabaseSnapshot().revision + 1,
}))

const labels: ProviderModelsPickerLabels = {
  title: '模型',
  searchPlaceholder: '搜索模型 ID 或名称',
  fetchModels: '获取模型列表',
  fetching: '正在获取...',
  addModel: '添加',
  manualAddModel: '手动添加',
  noModels: '没有可用模型。点刷新重试，或手动添加。',
  noSearchResults: '没有匹配的模型',
  enabled: '已启用',
  addAllModels: '添加当前列表中的全部模型',
  close: '关闭',
}

describe('ProviderModelsPicker', () => {
  it('searches Kimi OAuth display names while adding the original ID', async () => {
    const onAdd = vi.fn()
    const user = userEvent.setup()
    render(<ProviderModelsPicker provider={makeProvider({ baseUrl: 'https://api.kimi.com/coding/v1', availableModels: ['k3', 'k3-256k'], enabledModels: [], enabledModelsConfigured: true })} lang="zh" labels={labels} fetching={false} onClose={() => {}} onFetch={() => {}} onAdd={onAdd} onAddAll={() => {}} onRemove={() => {}} />)
    await user.type(screen.getByPlaceholderText(labels.searchPlaceholder), 'Fixture Extended')
    expect(screen.getByText('Fixture Extended')).toBeInTheDocument()
    expect(screen.queryByText('Fixture Standard')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: '添加 k3-256k' }))
    expect(onAdd).toHaveBeenCalledWith('k3-256k', undefined)
  })

  it('resolves the database name from the Key endpoint and keeps a manual entry on its original Key during refresh', async () => {
    const user = userEvent.setup()
    const onAdd = vi.fn()
    const onFetch = vi.fn()
    const provider = makeProvider({
      connections: [
        { id: 'main', label: 'Main', apiKey: 'a', enabled: true, apiFormat: 'auto', availableModels: [], enabledModels: [] },
        { id: 'other', label: 'Other', apiKey: 'b', enabled: true, apiFormat: 'auto', baseUrl: 'https://api.kimi.com/coding/v1',
          availableModels: ['k3-256k'], enabledModels: [], enabledModelsConfigured: true },
      ],
    })
    const props = { provider, labels, lang: 'zh' as const, fetching: true, onClose: vi.fn(), onAdd, onFetch, onAddAll: vi.fn(), onRemove: vi.fn() }
    const { rerender } = render(<ProviderModelsPicker {...props} />)
    expect(screen.getByText('Fixture Extended')).toHaveAttribute('title', 'k3-256k')
    const manual = screen.getByRole('button', { name: labels.manualAddModel })
    await user.click(manual)
    const field = screen.getByRole('textbox', { name: labels.manualAddModel })
    expect(field).toHaveFocus()
    await user.type(field, 'new-chat')
    await user.click(screen.getByRole('checkbox', { name: '确认支持对话' }))
    // 先前为空的首个来源返回目录，不能把正在输入的模型改投到它名下。
    const updated = { ...provider, connections: provider.connections?.map(row => row.id === 'main'
      ? { ...row, availableModels: ['another-model'] } : row) }
    rerender(<ProviderModelsPicker {...props} provider={updated} fetching={false} />)
    expect(screen.getByRole('button', { name: '模型来源' })).toHaveTextContent('Other')
    await user.click(screen.getByRole('button', { name: labels.addModel }))
    expect(onAdd).toHaveBeenCalledWith('new-chat', 'other', true)
    expect(onFetch).toHaveBeenCalledTimes(1)
    expect(manual).toHaveFocus()
  })

  it('opens by refreshing even when cached models already exist', () => {
    const onFetch = vi.fn()
    render(
      <ProviderModelsPicker
        provider={makeProvider({
          availableModels: ['deepseek-v4-flash', 'deepseek-v4-pro'],
          enabledModels: ['deepseek-v4-flash'],
        })}
        lang="zh"
        labels={labels}
        fetching={false}
        onClose={() => {}}
        onFetch={onFetch}
        onAdd={() => {}}
        onAddAll={() => {}}
        onRemove={() => {}}
      />,
    )
    expect(onFetch).toHaveBeenCalledTimes(1)
    expect(screen.getByText('deepseek-v4-flash')).toBeTruthy()
  })


  it('keeps manually enabled models visible after a catalog replacement', () => {
    render(
      <ProviderModelsPicker
        provider={makeProvider({
          availableModels: ['deepseek-v4-pro'],
          enabledModels: ['retired-model', 'deepseek-v4-pro'],
        })}
        lang="zh"
        labels={labels}
        fetching={false}
        onClose={() => {}}
        onFetch={() => {}}
        onAdd={() => {}}
        onAddAll={() => {}}
        onRemove={() => {}}
      />,
    )
    expect(screen.getByText('deepseek-v4-pro')).toBeTruthy()
    expect(screen.getByText('retired-model')).toBeInTheDocument()
  })

  it('adds a typed model from the compact manual row', async () => {
    const user = userEvent.setup()
    const onAdd = vi.fn()
    render(
      <ProviderModelsPicker
        provider={makeProvider({ availableModels: [], enabledModels: [] })}
        lang="zh"
        labels={labels}
        fetching={false}
        onClose={() => {}}
        onFetch={() => {}}
        onAdd={onAdd}
        onAddAll={() => {}}
        onRemove={() => {}}
      />,
    )
    await user.click(screen.getByRole('button', { name: '手动添加' }))
    await user.type(screen.getByPlaceholderText('手动添加'), 'my-custom-model')
    await user.click(screen.getByRole('button', { name: '添加' }))
    expect(onAdd).toHaveBeenCalledWith('my-custom-model', undefined, false)
  })

  it('shows effective protocols per Key and model while preserving failures, collapse and search', async () => {
    const user = userEvent.setup()
    render(
      <ProviderModelsPicker
        provider={makeProvider({
          availableModels: ['gpt-4o', 'gemini-model', 'cloud-model'],
          enabledModels: [],
          connections: [
            {
              id: 'openai-connection',
              label: 'OpenAI',
              apiKey: 'sk-openai',
              baseUrl: null,
              availableModels: ['gpt-4o', 'gemini-model'],
              enabledModels: [],
              enabled: true,
              apiFormat: 'auto',
              modelInfo: {
                'gpt-4o': { protocolHint: 'openai_responses' },
                'gemini-model': { protocolHint: 'gemini' },
              },
            },
            {
              id: 'cloud-connection',
              label: 'Cloud',
              apiKey: 'sk-cloud',
              baseUrl: null,
              availableModels: ['cloud-model'],
              enabledModels: [],
              enabled: true,
              apiFormat: 'openai_chat',
              modelOverrides: {},
            },
          ],
        })}
        lang="zh"
        labels={labels}
        fetching={false}
        getStatus={id => id === 'openai-connection'
          ? { kind: 'ready', count: 2 }
          : { kind: 'failed', message: '无法获取 Cloud 的模型' }}
        onClose={() => {}}
        onFetch={() => {}}
        onAdd={() => {}}
        onAddAll={() => {}}
        onRemove={() => {}}
      />,
    )

    expect(screen.getByText('OpenAI')).toBeInTheDocument()
    expect(screen.getByText('Cloud')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /OpenAI.*自动 · 多协议/ })).toBeVisible()
    const gptRow = screen.getAllByRole('listitem').find(row => within(row).queryByText('gpt-4o'))!
    const geminiRow = screen.getAllByRole('listitem').find(row => within(row).queryByText('gemini-model'))!
    expect(within(gptRow).getByText('OpenAI Responses')).toBeVisible()
    expect(within(geminiRow).getByText('Gemini')).toBeVisible()
    expect(screen.queryByText(/已获取/)).not.toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('无法获取 Cloud 的模型')

    await user.click(screen.getByRole('button', { name: /Cloud.*手动 · OpenAI Chat/ }))
    expect(screen.getByText('cloud-model')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /OpenAI.*自动 · 多协议/ }))
    expect(screen.queryByText('gpt-4o')).not.toBeInTheDocument()
    expect(screen.getByText('cloud-model')).toBeInTheDocument()

    await user.type(screen.getByRole('textbox', { name: labels.searchPlaceholder }), 'gpt-4o')
    expect(screen.getByText('gpt-4o')).toBeVisible()
    expect(screen.queryByText('gemini-model')).not.toBeInTheDocument()
    expect(screen.queryByText('cloud-model')).not.toBeInTheDocument()
  })
})
