import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { api } from '../../api/tauri'
import { environmentView, selectEnvironmentView } from '../../api/environmentView'
import { ChatMarkdown } from '../ChatMarkdown'
import { dockApi } from '../dock/api'
import { onDockPreviewRequest } from '../dock/dockPreview'
import { AnswerFilePaths } from './localLink'

const entry = (path: string) => ({ path, kind: 'file' as const, hidden: false })
const name = '示例项目_说明.md'
const nested = '资料 甲/' + name
const mention = '`' + name + '`'
const open = vi.fn(() => true)
let unsubscribe: () => void

beforeEach(() => {
  unsubscribe = onDockPreviewRequest(open)
  vi.spyOn(api, 'openLocalFile').mockResolvedValue()
  vi.spyOn(api, 'revealLocalFile').mockResolvedValue()
  vi.spyOn(dockApi, 'resolveCwd').mockResolvedValue('C:/项目')
  vi.spyOn(dockApi, 'fsList').mockResolvedValue({ entries: [], hasMore: false })
  vi.spyOn(dockApi, 'fsSearch').mockResolvedValue({ entries: [entry(nested)], truncated: false })
})
afterEach(() => {
  unsubscribe()
  open.mockClear()
  vi.restoreAllMocks()
})

describe('chat file links', () => {
  it('looks up a bare name only on activation and preserves its line and conversation', async () => {
    vi.mocked(dockApi.fsSearch).mockResolvedValue({ truncated: false, entries: [
      entry('old-' + name), entry(name + '.bak'), entry('../' + name), entry('/tmp/' + name),
      entry('D:/other/' + name), { ...entry('folder/' + name), kind: 'dir' },
      { ...entry('.cache/' + name), hidden: true }, entry(nested),
    ] })
    render(<ChatMarkdown content={'[交接单](' + name + '#L42)'} conversationId="conv" />)
    const link = screen.getByRole('link', { name: /交接单/ })
    act(() => link.focus())
    expect(dockApi.resolveCwd).not.toHaveBeenCalled()
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name }))
    await waitFor(() => expect(open).toHaveBeenCalledWith(nested, { line: 42, conversationId: 'conv' }))
    expect(dockApi.resolveCwd).toHaveBeenCalledWith('conv')
    expect(dockApi.fsSearch).toHaveBeenCalledWith('C:/项目', name)
    expect(api.openLocalFile).not.toHaveBeenCalled()
  })

  it('respects the root file without a recursive search', async () => {
    vi.mocked(dockApi.fsList).mockResolvedValue({ entries: [entry(name)], hasMore: false })
    render(<ChatMarkdown content={mention} conversationId="conv" />)
    fireEvent.click(screen.getByText(name))
    await waitFor(() => expect(open).toHaveBeenCalledWith(name, expect.anything()))
    expect(dockApi.fsSearch).not.toHaveBeenCalled()
  })

  it('uses the chosen path for system-open and show-in-folder', async () => {
    vi.mocked(dockApi.fsSearch).mockResolvedValue({ entries: [entry('docs/报告.PDF')], truncated: false })
    render(<ChatMarkdown content="`报告.pdf`" conversationId="conv" />)
    fireEvent.click(screen.getByText('报告.pdf'))
    await waitFor(() => expect(api.openLocalFile).toHaveBeenCalledWith('docs/报告.PDF', 'conv'))
    fireEvent.contextMenu(screen.getByText('报告.pdf'))
    fireEvent.click(screen.getByRole('menuitem', { name: '打开所在位置' }))
    await waitFor(() => expect(api.revealLocalFile).toHaveBeenCalledWith('docs/报告.PDF', 'conv'))
    expect(open).not.toHaveBeenCalled()
  })

  it('does not guess between same-name files or incomplete search results', async () => {
    const other = '资料 乙/' + name
    vi.mocked(dockApi.fsSearch)
      .mockResolvedValueOnce({ entries: [entry(nested), entry(other)], truncated: false })
      .mockResolvedValueOnce({ entries: [entry(nested)], truncated: true })
    render(<ChatMarkdown content={mention} conversationId="conv" />)
    fireEvent.click(screen.getByText(name))
    const dialog = await screen.findByRole('dialog', { name: '选择文件' })
    expect(open).not.toHaveBeenCalled()
    fireEvent.click(within(dialog).getByText(other))
    expect(open).toHaveBeenCalledWith(other, expect.anything())
    fireEvent.click(screen.getByText(name))
    fireEvent.click(await screen.findByText('取消'))
    expect(open).toHaveBeenCalledOnce()
  })

  it('prefers completed tool paths and preserves explicit paths', () => {
    render(<AnswerFilePaths.Provider value={new Map([[name, [nested, 'other/' + name]]])}>
      <ChatMarkdown content={mention + ' [指定](docs/' + name + ')'} conversationId="conv" />
    </AnswerFilePaths.Provider>)
    fireEvent.click(screen.getByText(name))
    expect(open).not.toHaveBeenCalled()
    fireEvent.click(screen.getByText(nested))
    expect(open).toHaveBeenCalledWith(nested, expect.anything())
    fireEvent.keyDown(screen.getByRole('link', { name: /指定/ }), { key: 'Enter' })
    expect(open).toHaveBeenCalledWith('docs/' + name, expect.anything())
    expect(dockApi.resolveCwd).not.toHaveBeenCalled()
  })

  it('keeps the original path when the workspace cannot resolve a name', async () => {
    vi.mocked(dockApi.fsSearch).mockRejectedValueOnce(new Error('unavailable'))
      .mockResolvedValueOnce({ entries: [], truncated: false })
    render(<ChatMarkdown content={mention} conversationId="conv" />)
    for (const count of [1, 2]) {
      fireEvent.click(screen.getByText(name))
      await waitFor(() => expect(open).toHaveBeenCalledTimes(count))
      expect(open).toHaveBeenLastCalledWith(name, expect.anything())
    }
  })

  it('discards a late lookup after switching conversations', async () => {
    let finish!: (value: Awaited<ReturnType<typeof dockApi.fsSearch>>) => void
    vi.mocked(dockApi.fsSearch).mockImplementation(() => new Promise(resolve => { finish = resolve }))
    const view = render(<ChatMarkdown content={mention} conversationId="first" />)
    fireEvent.click(screen.getByText(name))
    await waitFor(() => expect(dockApi.fsSearch).toHaveBeenCalled())
    view.rerender(<ChatMarkdown content={mention} conversationId="second" />)
    await act(async () => finish({ entries: [entry(nested)], truncated: false }))
    expect(open).not.toHaveBeenCalled()
    expect(api.openLocalFile).not.toHaveBeenCalled()
  })

  it('does not carry a pending lookup across a device switch, even when switching back', async () => {
    const owner = environmentView()
    const { container } = render(<ChatMarkdown content={mention} conversationId="conv" />)
    await act(async () => {
      fireEvent.click(container.querySelector('[data-file-mention]')!)
      selectEnvironmentView('other-host')
      selectEnvironmentView(owner.environmentId, owner.primaryLocal)
    })
    expect(dockApi.fsList).not.toHaveBeenCalled()
    expect(open).not.toHaveBeenCalled()
    expect(api.openLocalFile).not.toHaveBeenCalled()
  })

  it.each(['C:/', '/', '//server/share'])('does not run a recursive search at %s', async root => {
    vi.mocked(dockApi.resolveCwd).mockResolvedValue(root)
    render(<ChatMarkdown content={mention} conversationId="conv" />)
    fireEvent.click(screen.getByText(name))
    await waitFor(() => expect(open).toHaveBeenCalledWith(name, expect.anything()))
    expect(dockApi.fsSearch).not.toHaveBeenCalled()
  })
})
