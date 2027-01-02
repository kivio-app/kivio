import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { BotItem, BotSummary } from '../../api/botContracts'
import { isMutatingRpcCommand } from '../../api/remoteBridge'
import { api } from '../../api/tauri'
import * as appNoticeStore from '../../components/appNoticeStore'
import * as dialogQueue from '../../components/dialogQueue'
import { chatApi } from '../api'
import { BotChatsPanel } from './BotChatsPanel'
import { BotItemsPanel } from './BotItemsPanel'
import { setBotsSnapshotLocal } from './botsStore'

vi.mock('../../api/tauri', () => ({
  isTauriRuntime: vi.fn(() => true),
  api: {
    onChatConversationsChanged: vi.fn(async () => () => {}),
    onBotDirectMessageChanged: vi.fn(async () => () => {}),
    onAutomationChanged: vi.fn(async () => () => {}),
    onAutomationRun: vi.fn(async () => () => {}),
    botDirectContacts: vi.fn(async () => []),
    botsGetSnapshot: vi.fn(async () => ({ bots: [] })),
    botsOpenHomeChat: vi.fn(),
    botsNewHomeChat: vi.fn(),
    botsCreateTopicChat: vi.fn(),
    botsListItems: vi.fn(async () => []),
    botsGetItemDetail: vi.fn(async () => ({ item: null, events: [] })),
    botsSaveItem: vi.fn(),
    botsCommentItem: vi.fn(),
    botsAnswerNeedsYou: vi.fn(),
    botsMarkItemsSeen: vi.fn(async () => ({ success: true })),
    botsUpdate: vi.fn(),
    automationList: vi.fn(async () => []),
    openLocalFile: vi.fn(async () => {}),
  },
}))

vi.mock('../api', () => ({
  chatApi: {
    getBotConversations: vi.fn(async () => []),
    updateConversation: vi.fn(async () => ({})),
    deleteConversation: vi.fn(async () => []),
  },
}))

vi.mock('../scheduledTasks/useScheduledTasks', () => ({
  useScheduledTasks: () => ({ tasks: [], runs: [] }),
}))

const sampleBot: BotSummary = {
  id: 'bot_1',
  slug: 'chief',
  name: '首席助理',
  avatar: { kind: 'mascot', id: 'seahorse' },
  color: '#1d6bf0',
  homeConversationId: 'conv_home_1',
  runtime: {
    followDefault: true,
    agentRuntime: { kind: 'builtin' },
  },
  inheritGlobalL1: true,
  paused: false,
  firstRun: false,
  tidyUp: {
    enabled: true,
    every: 'night',
    consecutiveFailures: 0,
  },
  itemsStaleDays: 3,
  itemsSeenEventId: 0,
  sortOrder: 0,
  createdAt: 1700000000,
  updatedAt: 1700000000,
  homePath: '/tmp/bots/chief',
  needsYouCount: 0,
  workingCount: 1,
  waitingCount: 0,
  unseenItemActivity: false,
}

const sampleOpenItem: BotItem = {
  uid: 'item_1',
  number: 7,
  ownerBotId: 'bot_1',
  conversationId: 'conv_home_1',
  title: '整理季度复盘',
  description: '汇总各产品线关键指标',
  doneMeans: '输出一页摘要',
  status: 'working',
  version: 3,
  lastEventId: 10,
  lastActivityAt: 1700000100,
  createdAt: 1700000000,
  updatedAt: 1700000100,
  links: [],
}

const sampleClosedItem: BotItem = {
  ...sampleOpenItem,
  uid: 'item_2',
  number: 8,
  title: '核对历史账单',
  status: 'done',
  closeNote: '旧结项说明',
  version: 5,
  closedAt: 1700000200,
}

describe('Step 1B Bot lifecycle UI & contracts', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    setBotsSnapshotLocal({ bots: [sampleBot] })
    vi.mocked(api.botsGetSnapshot).mockResolvedValue({ bots: [sampleBot] })
    vi.mocked(chatApi.getBotConversations).mockResolvedValue([
      {
        id: 'conv_home_1',
        title: '首席助理',
        updated_at: 1700000100,
        created_at: 1700000000,
        message_count: 4,
        bot_id: 'bot_1',
      } as never,
      {
        id: 'conv_topic_1',
        title: '专项调研',
        updated_at: 1700000200,
        created_at: 1700000050,
        message_count: 2,
        bot_id: 'bot_1',
      } as never,
    ])
  })

  it('classifies bots_new_home_chat as a mutating Remote Web RPC command', () => {
    expect(isMutatingRpcCommand('bots_new_home_chat')).toBe(true)
  })

  it('rotates Home Chat after confirmation in BotChatsPanel and opens the new home conversation', async () => {
    const confirmSpy = vi.spyOn(dialogQueue, 'confirmDialog').mockResolvedValueOnce(false).mockResolvedValueOnce(true)
    const onOpen = vi.fn()
    vi.mocked(api.botsNewHomeChat).mockResolvedValue({
      conversation: { id: 'conv_home_2', title: '首席助理', bot_id: 'bot_1' },
    })

    render(
      <BotChatsPanel
        botId="bot_1"
        active
        currentConversationId="conv_home_1"
        lang="zh"
        onOpenConversation={onOpen}
      />,
    )

    const newHomeBtn = await screen.findByRole('button', { name: '开启新主对话' })

    // Cancelled confirmation must not call botsNewHomeChat
    fireEvent.click(newHomeBtn)
    await waitFor(() => expect(confirmSpy).toHaveBeenCalledTimes(1))
    expect(api.botsNewHomeChat).not.toHaveBeenCalled()

    // Accepted confirmation calls botsNewHomeChat and navigates to new home chat
    fireEvent.click(newHomeBtn)
    await waitFor(() => expect(api.botsNewHomeChat).toHaveBeenCalledWith('bot_1'))
    expect(confirmSpy).toHaveBeenLastCalledWith(expect.objectContaining({
      message: expect.stringContaining('定时任务'),
    }))
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith('conv_home_2'))

    confirmSpy.mockRestore()
  })

  it('archives and deletes topic chats in BotChatsPanel and falls back to Home Chat when active topic is removed', async () => {
    const confirmSpy = vi.spyOn(dialogQueue, 'confirmDialog').mockResolvedValue(true)
    const onOpen = vi.fn()

    render(
      <BotChatsPanel
        botId="bot_1"
        active
        currentConversationId="conv_topic_1"
        lang="zh"
        onOpenConversation={onOpen}
      />,
    )

    expect(await screen.findByRole('button', { name: '专项调研' })).toBeInTheDocument()

    // Archive active topic -> updates conversation archived=true and falls back to Home Chat
    fireEvent.click(screen.getByRole('button', { name: '归档子话题' }))
    await waitFor(() => {
      expect(chatApi.updateConversation).toHaveBeenCalledWith('conv_topic_1', { archived: true })
    })
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith('conv_home_1'))

    // Delete topic -> confirms danger dialog and deletes conversation
    onOpen.mockClear()
    fireEvent.click(screen.getByRole('button', { name: '删除子话题' }))
    await waitFor(() => {
      expect(confirmSpy).toHaveBeenCalledWith(expect.objectContaining({ danger: true }))
      expect(chatApi.deleteConversation).toHaveBeenCalledWith('conv_topic_1')
    })
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith('conv_home_1'))

    confirmSpy.mockRestore()
  })

  it('surfaces conversation loading failures via notifyError instead of swallowing them silently', async () => {
    const notifySpy = vi.spyOn(appNoticeStore, 'notifyError').mockImplementation(() => {})
    vi.mocked(chatApi.getBotConversations).mockRejectedValueOnce(new Error('SQLite 读取失败'))

    render(<BotChatsPanel botId="bot_1" active currentConversationId={null} lang="zh" />)

    await waitFor(() => {
      expect(notifySpy).toHaveBeenCalledWith(expect.stringContaining('SQLite 读取失败'))
    })
    notifySpy.mockRestore()
  })

  it('supports inline editing of title, doneMeans, description, and closeNote in BotItemsPanel', async () => {
    vi.mocked(api.botsListItems).mockImplementation(async (_botId, includeClosed) =>
      includeClosed ? [sampleClosedItem] : [sampleOpenItem],
    )
    vi.mocked(api.botsGetItemDetail).mockImplementation(async (_botId, num) => ({
      item: num === 8 ? sampleClosedItem : sampleOpenItem,
      events: [],
    }))
    vi.mocked(api.botsSaveItem).mockResolvedValue({
      ...sampleOpenItem,
      title: '更新后的季度复盘',
      doneMeans: '含风险清单',
      description: '补充研发与增长指标',
      version: 4,
    })

    render(<BotItemsPanel botId="bot_1" active lang="zh" />)

    // Expand open item and edit title / doneMeans / description
    fireEvent.click(await screen.findByText('整理季度复盘'))
    fireEvent.click(await screen.findByRole('button', { name: '编辑事项' }))

    fireEvent.change(screen.getByDisplayValue('整理季度复盘'), {
      target: { value: '更新后的季度复盘' },
    })
    fireEvent.change(screen.getByDisplayValue('输出一页摘要'), {
      target: { value: '含风险清单' },
    })
    fireEvent.change(screen.getByDisplayValue('汇总各产品线关键指标'), {
      target: { value: '补充研发与增长指标' },
    })

    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    await waitFor(() => {
      expect(api.botsSaveItem).toHaveBeenCalledWith('bot_1', {
        number: 7,
        title: '更新后的季度复盘',
        doneMeans: '含风险清单',
        description: '补充研发与增长指标',
        expectedVersion: 3,
      })
    })

    // Return from the item detail before opening the home page actions.
    fireEvent.click(screen.getByRole('button', { name: '主页' }))

    // Switch to closed items and verify closeNote inline editing
    fireEvent.click(screen.getByRole('button', { name: '更多操作' }))
    fireEvent.click(await screen.findByRole('menuitem', { name: '查看已完结事项' }))
    fireEvent.click(await screen.findByText('核对历史账单'))
    fireEvent.click(await screen.findByRole('button', { name: '编辑事项' }))

    fireEvent.change(screen.getByDisplayValue('旧结项说明'), {
      target: { value: '已全部对平并归档' },
    })
    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    await waitFor(() => {
      expect(api.botsSaveItem).toHaveBeenCalledWith('bot_1', {
        number: 8,
        title: '核对历史账单',
        doneMeans: '输出一页摘要',
        description: '汇总各产品线关键指标',
        closeNote: '已全部对平并归档',
        expectedVersion: 5,
      })
    })
  })
})
