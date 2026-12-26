import { act, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import * as settingsCache from '../api/settingsCache'
import { makeProvider, makeSettings } from '../settings/tabs/testFixtures'
import { MessageList, type MessageListProps } from './MessageList'
import { favKey } from './builtinModelCatalog'
import { beginGroup, resetGroups } from './groupStreamingStore'

afterEach(() => {
  act(() => resetGroups())
  vi.restoreAllMocks()
})

it('单答按会话来源标记占用，弹窗内从收藏换同名模型时传递另一把 Key', async () => {
  const provider = makeProvider({ connections: ['a', 'b'].map(id => ({
    id, label: 'Shared', enabled: true, apiKey: '', apiFormat: 'openai_chat',
    enabledModels: ['M'], availableModels: ['M'], enabledModelsConfigured: true,
    modelInfo: { M: { supportsChat: true } },
  })) })
  const settings = makeSettings({ providers: [provider], favoriteModels: [favKey(provider.id, 'M', 'a')] })
  vi.spyOn(settingsCache, 'peekSettings').mockReturnValue(settings)
  vi.spyOn(settingsCache, 'getSettingsCached').mockResolvedValue(settings)
  const onReplyWithModel = vi.fn().mockResolvedValue(undefined)
  const props: MessageListProps = {
    conversationId: 'reply', sessionProviderId: provider.id, sessionModel: 'M', onReplyWithModel,
    messages: [
      { id: 'question', role: 'user', content: '提问', timestamp: 1 },
      { id: 'answer', role: 'assistant', content: '回答', timestamp: 2 },
    ],
  }
  const list = (id?: string) => <dialog open aria-label="会话"><MessageList {...props} sessionConnectionId={id} /></dialog>
  const { rerender } = render(list())
  expect(screen.queryByText('@M')).toBeNull()
  const trigger = screen.getByRole('button', { name: '换模型回答' })
  fireEvent.click(trigger)
  const dialog = within(screen.getByRole('dialog', { name: '会话' }))
  const picker = within(dialog.getByRole('dialog', { name: '换模型回答' }))
  expect(await picker.findByRole('button', { name: 'M Shared (Key 1)' })).toBeDisabled()
  expect(picker.getByRole('button', { name: 'M Shared (Key 2)' })).toBeEnabled()
  rerender(list('b'))
  expect(picker.getByRole('button', { name: 'M Shared (Key 2)' })).toBeDisabled()
  fireEvent.click(picker.getByRole('button', { name: 'M OpenAI · Shared (Key 1)' }))
  expect(onReplyWithModel).toHaveBeenCalledWith('answer', provider.id, 'M', 'a')
  expect(dialog.queryByRole('dialog', { name: '换模型回答' })).toBeNull()
  expect(trigger).toHaveFocus()
})

it('实时多答标签保留同名模型的不同来源', () => {
  beginGroup('live', 'g', [
    { providerId: 'p', model: 'M', connectionId: 'key-a' },
    { providerId: 'p', model: 'M', connectionId: 'key-b' },
  ])
  render(<MessageList conversationId="live" messages={[
    { id: 'question', role: 'user', content: '提问', group_id: 'g', timestamp: 1 },
  ]} />)
  expect(screen.getByTitle('M | p | key-a')).toHaveTextContent('@M')
  expect(screen.getByTitle('M | p | key-b')).toHaveTextContent('@M')
})

it('多答重开后仍按历史消息的连接标注同名模型', () => {
  render(<MessageList conversationId="reopened" messages={[
    { id: 'question', role: 'user', content: '提问', group_id: 'g', timestamp: 1 },
    { id: 'a', role: 'assistant', content: '回答 A', group_id: 'g', provider_id: 'p', model: 'M', connection_id: 'key-a', timestamp: 2 },
    { id: 'b', role: 'assistant', content: '回答 B', group_id: 'g', providerId: 'p', model: 'M', connectionId: 'key-b', timestamp: 3 },
  ]} />)
  for (const source of ['key-a', 'key-b']) {
    const labels = screen.getAllByTitle(`M | p | ${source}`)
    expect(labels).toHaveLength(2)
    expect(labels[0]).toHaveTextContent('@M')
    expect(labels[1]).toHaveTextContent(`M · ${source}`)
  }
})

it('多答流只替换来源时也会更新标签', () => {
  const start = (connectionId: string) => beginGroup('switch', 'g', [
    { providerId: 'p', model: 'M', connectionId },
    { providerId: 'p', model: 'M', connectionId: 'key-b' },
  ])
  start('key-a')
  render(<MessageList conversationId="switch" messages={[
    { id: 'question', role: 'user', content: '提问', group_id: 'g', timestamp: 1 },
  ]} />)
  act(() => start('key-c'))
  expect(screen.queryByTitle('M | p | key-a')).toBeNull()
  expect(screen.getByTitle('M | p | key-c')).toHaveTextContent('@M')
})
