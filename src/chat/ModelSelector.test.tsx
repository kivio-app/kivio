import { useState } from 'react'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ModelSelector } from './ModelSelector'
import { MultiModelSelector } from './MultiModelSelector'
import { favKey } from './builtinModelCatalog'
import { conversationConnectionId } from './conversationFields'
import { modelPickerPosition } from './modelPickerPosition'
import type { ModelProvider, ProviderConnection, Settings } from '../api/tauri'
import type { ModelRef } from './types'

type PickerSettings = Pick<Settings, 'providers' | 'favoriteModels' | 'favoriteProviders'>

const store = vi.hoisted(() => ({
  settings: {} as PickerSettings,
  listeners: new Set<(next: PickerSettings) => void>(),
  update: vi.fn<(mutate: (settings: PickerSettings) => PickerSettings) => Promise<PickerSettings>>(),
  notifyError: vi.fn(),
}))
vi.mock('../api/settingsCache', () => ({
  peekSettings: () => store.settings,
  getSettingsCached: async () => store.settings,
  subscribeSettings: (listener: (next: PickerSettings) => void) => {
    store.listeners.add(listener)
    return () => store.listeners.delete(listener)
  },
  updateSettingsCached: store.update,
}))
vi.mock('../components/appNoticeStore', () => ({ notifyError: store.notifyError }))
vi.mock('../components/ModelIcon', () => ({ ModelIcon: () => null }))
vi.mock('../components/i18n', () => ({ useT: () => ({
  chatFavorite: '收藏', chatUnfavorite: '取消收藏', chatFavorites: '收藏模型', chatOpenProviders: '供应商',
  chatSearchModels: '搜索模型', chatNoMatchingModels: '没有匹配的模型', chatSelectModel: '选择模型',
  chatMessageSaveFailed: '保存失败', chatClearSearch: '清空搜索', chatMultiModelLabel: '多模型（{max}）',
  chatMultiModelHint: '已选 {n}/{max}', chatRemoveNamed: '移除 {name}', chatModelChipHint: '{model} · {provider}',
}) }))

const modelInfo = (models: string[]) => Object.fromEntries(models.map(model => [model, { supportsChat: true }]))

function provider(id: string, name: string, models: string[] = [], connections?: ProviderConnection[]): ModelProvider {
  return {
    id, name, enabled: true, enabledModels: models, availableModels: models, modelInfo: modelInfo(models),
    apiKeys: [], baseUrl: '', apiFormat: 'auto', request: { proxyMode: 'inherit', customHeaders: [], cliIdentity: '', promptCacheRetention: 'none', cliIdentityVersion: '' }, connections,
  }
}

function connection(id: string, label: string, models: string[]): ProviderConnection {
  return { id, label, enabled: true, apiKey: '', apiFormat: 'openai_chat',
    availableModels: models, enabledModelsConfigured: true, enabledModels: models, modelInfo: modelInfo(models) }
}

function publish(next: PickerSettings) {
  store.settings = next
  store.listeners.forEach(listener => listener(next))
  return next
}

beforeEach(() => {
  store.settings = { providers: [provider('provider', 'Provider', ['model-a', 'model-b'])], favoriteModels: [] } as PickerSettings
  store.update.mockReset().mockImplementation(async mutate => publish(mutate(store.settings)))
  store.notifyError.mockClear()
})
afterEach(cleanup)

it.each([false, true])('keeps a panel-hosted model menu accessible and commits a selection (inside dialog: %s)', async insideDialog => {
  function Panel() {
    const [model, setModel] = useState('model-a')
    return <section aria-label="翻译设置" style={{ overflow: 'hidden', height: 32 }}>
      <ModelSelector portal currentProviderId="provider" currentModel={model} onModelChange={(_, value) => setModel(value)} />
    </section>
  }
  render(insideDialog ? <dialog open><Panel /></dialog> : <Panel />)
  fireEvent.click(screen.getByRole('button', { name: 'model-a' }))
  const choice = await screen.findByRole('button', { name: 'model-b' })
  expect(screen.getByRole('region', { name: '翻译设置' })).not.toContainElement(choice)
  if (insideDialog) expect(screen.getByRole('dialog', { name: '' })).toContainElement(choice)
  fireEvent.click(choice)
  expect(screen.getByRole('button', { name: 'model-b' })).toHaveAttribute('aria-expanded', 'false')
  expect(screen.queryByRole('button', { name: 'model-a' })).not.toBeInTheDocument()
})

it('filters a long model list from the search box and picks the first match on Enter', async () => {
  const models = Array.from({ length: 9 }, (_, i) => `model-${i}`).concat('special-model')
  store.settings.providers = [provider('provider', 'Provider', models)]
  const onModelChange = vi.fn()
  render(<ModelSelector currentProviderId="provider" currentModel="model-0" onModelChange={onModelChange} />)
  fireEvent.click(screen.getByRole('button', { name: 'model-0' }))
  const search = await screen.findByRole('textbox', { name: '搜索模型' })
  expect(screen.getByRole('button', { name: 'model-0', current: true })).toBeInTheDocument()
  fireEvent.change(search, { target: { value: 'SPECIAL' } })
  expect(screen.queryByRole('button', { name: 'model-3' })).not.toBeInTheDocument()
  fireEvent.keyDown(search, { key: 'Enter' })
  expect(onModelChange).toHaveBeenCalledWith('provider', 'special-model')
})

it('hides the search box for a short model list', async () => {
  render(<ModelSelector currentProviderId="provider" currentModel="model-a" onModelChange={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: 'model-a' }))
  await screen.findByRole('button', { name: 'model-b' })
  expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
})

function providerSample() {
  return [
    provider('alpha', 'Alpha', [], [
      connection('alpha-1', 'Shared', ['sample:chat', 'two-in-name']),
      connection('alpha-2', 'Shared', ['sample:chat', 'exclusive']),
    ]),
    provider('beta', 'Beta', [], [connection('beta-1', '', ['sample:chat'])]),
  ]
}

it('marks the same connection in the menu as a legacy single reply and never borrows a multi-reply column', () => {
  const providers = providerSample()
  store.settings.providers = providers
  const chat = { provider_id: 'alpha', model: 'sample:chat' }
  const a = { ...chat, connection_id: 'alpha-1' }
  const b = { ...chat, connectionId: 'alpha-2' }
  const current = conversationConnectionId({ ...chat, reply_models: [b] }, providers)
  expect(current).toBe('alpha-2')
  expect(conversationConnectionId({ ...a, replyModels: [b] }, providers)).toBe('alpha-1')
  expect(conversationConnectionId({ ...chat, reply_models: [b, a] }, providers)).toBe('alpha-1')
  expect(conversationConnectionId({ ...chat, reply_models: [{ ...b, model: 'exclusive' }] }, providers)).toBe('alpha-1')
  expect(conversationConnectionId({ ...chat, connectionId: 'deleted' }, providers)).toBe('deleted')
  render(<ModelSelector currentProviderId={chat.provider_id} currentConnectionId={current} currentModel={chat.model} onModelChange={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: 'sample:chat', expanded: false }))
  expect(screen.getByRole('button', { name: 'sample:chat Shared (Key 2)', current: true })).toBeInTheDocument()
})

function openSample(onModelChange = vi.fn()) {
  render(<ModelSelector currentProviderId="alpha" currentConnectionId="alpha-2" currentModel="sample:chat" onModelChange={onModelChange} />)
  fireEvent.click(screen.getByRole('button', { name: 'sample:chat', expanded: false }))
  return onModelChange
}

it('shows each source directly under its provider and searches collapsed providers by note or exact Key number', () => {
  store.settings.providers = providerSample()
  const select = openSample()
  const current = screen.getByRole('button', { name: 'sample:chat Shared (Key 2)', current: true })
  expect(current).toBeInTheDocument()
  const alpha = within(screen.getByRole('group', { name: 'Alpha' }))
  expect(alpha.queryByRole('group')).not.toBeInTheDocument()
  expect(alpha.getByRole('button', { name: 'sample:chat Shared (Key 1)' })).toBeInTheDocument()
  fireEvent.click(alpha.getByRole('button', { name: 'Alpha', expanded: true }))
  expect(alpha.queryByRole('button', { name: 'sample:chat Shared (Key 1)' })).not.toBeInTheDocument()
  const beta = within(screen.getByRole('group', { name: 'Beta' }))
  fireEvent.click(beta.getByRole('button', { name: 'Beta', expanded: false }))
  expect(beta.getByRole('button', { name: 'sample:chat Key 1' })).toBeInTheDocument()
  const search = screen.getByRole('textbox', { name: '搜索模型' })
  fireEvent.change(search, { target: { value: 'Beta Key 1' } })
  expect(screen.getByRole('button', { name: 'sample:chat Beta · Key 1' })).toBeInTheDocument()
  fireEvent.change(search, { target: { value: 'Alpha Shared Key2' } })
  expect(screen.getByRole('button', { name: 'sample:chat Alpha · Shared (Key 2)' })).toBeInTheDocument()
  expect(screen.queryByRole('button', { name: 'sample:chat Alpha · Shared (Key 1)' })).not.toBeInTheDocument()
  fireEvent.change(search, { target: { value: 'Key 2 exclusive' } })
  search.focus()
  fireEvent.keyDown(search, { key: 'ArrowDown' })
  expect(screen.getByRole('button', { name: 'exclusive Alpha · Shared (Key 2)' })).toHaveFocus()
  fireEvent.keyDown(search, { key: 'Enter' })
  expect(select).toHaveBeenCalledWith('alpha', 'exclusive', 'alpha-2')
})

it('stores all three same-name model sources independently from the provider shortcut', async () => {
  store.settings.providers = providerSample()
  const select = openSample()
  fireEvent.click(screen.getByRole('button', { name: '收藏 · Alpha', pressed: false }))
  const shortcut = within(screen.getByRole('group', { name: '收藏模型 · 供应商' })).getByRole('button', { name: 'Alpha' })
  const heading = within(screen.getByRole('group', { name: 'Alpha' })).getByRole('button', { name: 'Alpha', expanded: true })
  fireEvent.click(heading)
  fireEvent.click(shortcut)
  expect(heading).toHaveAttribute('aria-expanded', 'true')
  expect(heading).toHaveFocus()
  expect(select).not.toHaveBeenCalled()

  const search = screen.getByRole('textbox')
  fireEvent.change(search, { target: { value: 'sample:chat' } })
  const expected = ['alpha-1', 'alpha-2', 'beta-1'].map(id => favKey(id.split('-')[0], 'sample:chat', id))
  const favoriteButtons = screen.getAllByRole('button', { name: /^收藏 · sample:chat/, pressed: false })
  expect(favoriteButtons).toHaveLength(3)
  favoriteButtons.forEach(button => fireEvent.click(button))
  await waitFor(() => expect(store.settings.favoriteModels).toEqual(expected))
  expect(store.settings.favoriteProviders).toEqual(['alpha'])

  fireEvent.keyDown(search, { key: 'Escape' })
  fireEvent.click(screen.getByRole('button', { name: '取消收藏 · Alpha', pressed: true }))
  await waitFor(() => expect(store.settings.favoriteProviders).toEqual([]))
  expect(store.settings.favoriteModels).toEqual(expected)

  const initial = store.settings.providers[0].connections!
  act(() => publish({ ...store.settings, providers: [
    { ...store.settings.providers[0], connections: [{ ...initial[1], label: 'Renamed' }, initial[0]] },
    store.settings.providers[1],
  ] }))
  const favorites = within(screen.getByRole('group', { name: '收藏模型' }))
  fireEvent.click(favorites.getByRole('button', { name: 'sample:chat Alpha · Renamed' }))
  expect(select).toHaveBeenCalledWith('alpha', 'sample:chat', 'alpha-2')
})

it('rolls back a failed provider write while a queued model favorite still saves', async () => {
  store.settings.providers = providerSample()
  let rejectSave!: (reason: unknown) => void
  store.update.mockImplementationOnce(() => new Promise((_, reject) => { rejectSave = reject }))
  openSample()
  fireEvent.click(screen.getByRole('button', { name: '收藏 · Alpha', pressed: false }))
  expect(screen.getByRole('button', { name: '取消收藏 · Alpha', pressed: true })).toBeInTheDocument()
  fireEvent.click(screen.getByRole('button', { name: '收藏 · sample:chat · Shared (Key 2)', pressed: false }))
  await waitFor(() => expect(store.update).toHaveBeenCalledTimes(1))
  await act(async () => { rejectSave(new Error('write failed')) })
  expect(screen.getByRole('button', { name: '收藏 · Alpha', pressed: false })).toBeInTheDocument()
  expect(store.settings.favoriteProviders ?? []).toEqual([])
  expect(store.settings.favoriteModels).toEqual([favKey('alpha', 'sample:chat', 'alpha-2')])
  expect(store.notifyError).toHaveBeenCalledWith('保存失败')
  cleanup()
  openSample()
  expect(within(screen.getByRole('group', { name: '收藏模型' })).getByRole('button', { name: 'sample:chat Alpha · Shared (Key 2)' })).toBeInTheDocument()
})

it('tracks the 4 → 5 → 4 → 0 search candidates without reviving cleared or non-chat models through favorites', () => {
  const selected = connection('source', 'Individual', ['chat-one', 'chat-two', 'chat-three', 'chat-four'])
  selected.availableModels = [...selected.availableModels, 'Sonnet', 'embedding']
  selected.modelInfo = { ...selected.modelInfo, Sonnet: { supportsChat: true }, embedding: { supportsChat: false } }
  const set = (enabledModels: string[]) => act(() => publish({ ...store.settings, providers: [
    provider('alpha', 'Alpha', [], [{ ...selected, enabledModels }]),
  ] }))
  store.settings.favoriteModels = [favKey('alpha', 'Sonnet', 'source')]
  const four = selected.enabledModels
  set(four)
  openSample()
  const search = screen.getByRole('textbox')
  fireEvent.change(search, { target: { value: 'Alpha' } })
  const candidates = () => screen.queryAllByRole('button', { name: /^(chat-\w+|Sonnet|embedding) Alpha · Individual$/ })
  expect(candidates()).toHaveLength(4)
  set([...four, 'Sonnet', 'embedding'])
  expect(candidates()).toHaveLength(5)
  set(four)
  expect(candidates()).toHaveLength(4)
  set([])
  expect(candidates()).toHaveLength(0)
  fireEvent.change(search, { target: { value: 'Sonnet' } })
  expect(screen.getByText('没有匹配的模型')).toBeInTheDocument()
  fireEvent.keyDown(search, { key: 'Escape' })
  expect(screen.queryByRole('group', { name: '收藏模型' })).not.toBeInTheDocument()
})

it('keeps unavailable explicit favorites off an identically named source and preserves old single-Key favorites', async () => {
  const [alpha, beta] = providerSample()
  alpha.connections![1].enabled = false
  store.settings.providers = [alpha, beta]
  store.settings.favoriteModels = [favKey('alpha', 'sample:chat', 'alpha-2'), 'beta:sample:chat']
  const select = openSample()
  const favorites = within(screen.getByRole('group', { name: '收藏模型' }))
  expect(favorites.queryByRole('button', { name: /sample:chat Alpha/ })).not.toBeInTheDocument()
  expect(favorites.getByRole('button', { name: 'sample:chat Beta · Key 1' })).toBeInTheDocument()
  fireEvent.click(favorites.getByRole('button', { name: '取消收藏 · sample:chat · Beta · Key 1' }))
  await waitFor(() => expect(store.settings.favoriteModels).toEqual([favKey('alpha', 'sample:chat', 'alpha-2')]))
  fireEvent.click(within(screen.getByRole('group', { name: 'Beta' })).getByRole('button', { name: 'Beta' }))
  fireEvent.click(screen.getByRole('button', { name: 'sample:chat Key 1' }))
  expect(select).toHaveBeenCalledWith('beta', 'sample:chat', 'beta-1')
})

it('multi-model selection can add and remove matching model names from different sources', () => {
  store.settings.providers = providerSample()
  function Multi() {
    const [value, setValue] = useState<ModelRef[]>([{ provider_id: 'alpha', model: 'sample:chat' }])
    return <MultiModelSelector value={value} onChange={setValue} />
  }
  render(<Multi />)
  fireEvent.click(screen.getByRole('button', { name: '多模型（4）' }))
  const alpha = within(screen.getByRole('group', { name: 'Alpha' }))
  const first = alpha.getByRole('button', { name: 'sample:chat Shared (Key 1)', pressed: true })
  const second = alpha.getByRole('button', { name: 'sample:chat Shared (Key 2)', pressed: false })
  fireEvent.click(second)
  expect(screen.getByText('已选 2/4')).toBeInTheDocument()
  expect(second).toHaveAttribute('aria-pressed', 'true')
  fireEvent.click(first)
  expect(screen.getByText('已选 1/4')).toBeInTheDocument()
  expect(first).toHaveAttribute('aria-pressed', 'false')
  expect(second).toHaveAttribute('aria-pressed', 'true')
})

it('caps the model pane width, leaves room for the agent rail and flips above a low anchor', () => {
  const anchor = { left: 1200, top: 45, bottom: 77 }
  const wide = modelPickerPosition(anchor, 1440, 1000, 'down', true)
  expect(wide).toMatchObject({ width: 380, left: 1052, top: 85, maxHeight: 700 })
  const withRail = modelPickerPosition(anchor, 1440, 1000, 'down', true, true)
  expect(withRail).toMatchObject({ width: 434, left: 998, top: 85, maxHeight: 700 })
  expect(withRail).not.toHaveProperty('height')
  const narrow = modelPickerPosition({ left: 160, top: 305, bottom: 335 }, 280, 370, 'down', true)
  expect(narrow).toMatchObject({ width: 264, left: 8, bottom: 73, maxHeight: 289 })
})

it('restores a failed model removal without altering existing provider favorites', async () => {
  store.settings.providers = providerSample()
  store.settings.favoriteProviders = ['beta']
  store.settings.favoriteModels = [favKey('alpha', 'sample:chat', 'alpha-2')]
  store.update.mockRejectedValueOnce(new Error('write failed'))
  openSample()
  const favorite = within(screen.getByRole('group', { name: '收藏模型' }))
  fireEvent.click(favorite.getByRole('button', { name: '取消收藏 · sample:chat · Alpha · Shared (Key 2)' }))
  expect(screen.queryByRole('group', { name: '收藏模型' })).not.toBeInTheDocument()
  await waitFor(() => expect(screen.getByRole('group', { name: '收藏模型' })).toBeInTheDocument())
  expect(store.settings.favoriteProviders).toEqual(['beta'])
  expect(store.settings.favoriteModels).toEqual([favKey('alpha', 'sample:chat', 'alpha-2')])
  expect(store.notifyError).toHaveBeenCalledWith('保存失败')
})

it('没有选中模型时不把供应商的第一个模型显示为当前选择', () => {
  render(<ModelSelector currentProviderId="provider" currentModel="" onModelChange={vi.fn()} />)
  fireEvent.click(screen.getByRole('button', { name: '选择模型' }))
  expect(screen.getByRole('button', { name: 'model-a' })).not.toHaveAttribute('aria-current')
})

it('多答兼容驼峰来源，满四个时仍可从收藏移除准确的 Key', () => {
  store.settings.providers = providerSample()
  store.settings.favoriteModels = [favKey('alpha', 'sample:chat', 'alpha-2')]
  const value = [
    { provider_id: 'alpha', model: 'sample:chat', connectionId: 'alpha-2' },
    { provider_id: 'alpha', model: 'two-in-name', connection_id: 'alpha-1' },
    { provider_id: 'alpha', model: 'exclusive', connection_id: 'alpha-2' },
    { provider_id: 'beta', model: 'sample:chat', connection_id: 'beta-1' },
  ]
  const change = vi.fn()
  render(<MultiModelSelector value={value} onChange={change} />)
  expect(screen.getByRole('button', { name: '移除 sample:chat · Alpha · Shared (Key 2)' })).toBeVisible()
  fireEvent.click(screen.getByRole('button', { name: '多模型（4）' }))
  expect(screen.getByRole('button', { name: 'sample:chat Shared (Key 1)', pressed: false })).toBeDisabled()
  fireEvent.click(screen.getByRole('button', { name: 'sample:chat Alpha · Shared (Key 2)', pressed: true }))
  expect(change).toHaveBeenCalledWith(value.slice(1))
})
