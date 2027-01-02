// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  canUseHostDialogs: vi.fn(() => true),
  isRemoteWebSession: vi.fn(() => false),
  invokeEntity: vi.fn(),
  chatReadLocalAttachment: vi.fn(),
  chatSavePastedImage: vi.fn(),
  chatSavePastedAttachment: vi.fn(),
  openDataUrlFile: vi.fn(),
  openChatImageViewer: vi.fn(),
}))

vi.mock('../api/environmentIpc', () => ({
  canUseHostDialogs: () => mocks.canUseHostDialogs(),
  invokeEntity: (...args: unknown[]) => mocks.invokeEntity(...args),
}))

vi.mock('../api/remoteBridge', () => ({
  isRemoteWebSession: () => mocks.isRemoteWebSession(),
}))

vi.mock('../api/tauri', () => ({
  isTauriRuntime: () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window,
  api: {
    chatReadLocalAttachment: (...args: unknown[]) => mocks.chatReadLocalAttachment(...args),
    chatSavePastedImage: (...args: unknown[]) => mocks.chatSavePastedImage(...args),
    chatSavePastedAttachment: (...args: unknown[]) => mocks.chatSavePastedAttachment(...args),
    openDataUrlFile: (...args: unknown[]) => mocks.openDataUrlFile(...args),
  },
}))

vi.mock('./imageViewer', () => ({
  openChatImageViewer: (...args: unknown[]) => mocks.openChatImageViewer(...args),
}))

import {
  isDesktopViewingRemote,
  isViewingRemoteEnvironment,
  openRemoteFileOnViewer,
  uploadLocalPathsToActiveHost,
} from './remoteFileTransfer'

describe('remoteFileTransfer', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
    mocks.canUseHostDialogs.mockReturnValue(true)
    mocks.isRemoteWebSession.mockReturnValue(false)
  })

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  it('detects local vs desktop-viewing-remote vs remote-web states', () => {
    expect(isViewingRemoteEnvironment()).toBe(false)
    expect(isDesktopViewingRemote()).toBe(false)

    mocks.canUseHostDialogs.mockReturnValue(false)
    expect(isViewingRemoteEnvironment()).toBe(true)
    expect(isDesktopViewingRemote()).toBe(true)

    mocks.isRemoteWebSession.mockReturnValue(true)
    expect(isViewingRemoteEnvironment()).toBe(true)
    expect(isDesktopViewingRemote()).toBe(false)
  })

  it('reads local image and file bytes on desktop and uploads them to the remote host', async () => {
    mocks.chatReadLocalAttachment
      .mockResolvedValueOnce({ success: true, data: 'data:image/png;base64,iVBORw0K' })
      .mockResolvedValueOnce({ success: true, data: 'data:application/pdf;base64,JVBERi0x' })
    mocks.chatSavePastedImage.mockResolvedValue({
      success: true,
      name: 'shot.png',
      path: '/tmp/kivio-chat-paste/paste-1-shot.png',
    })
    mocks.chatSavePastedAttachment.mockResolvedValue({
      success: true,
      name: 'report.pdf',
      path: '/tmp/kivio-chat-paste/paste-2-report.pdf',
    })

    const uploaded = await uploadLocalPathsToActiveHost([
      'C:\\Users\\demo\\Pictures\\shot.png',
      'C:\\Users\\demo\\Documents\\report.pdf',
    ])

    expect(mocks.chatReadLocalAttachment).toHaveBeenCalledWith('C:\\Users\\demo\\Pictures\\shot.png')
    expect(mocks.chatSavePastedImage).toHaveBeenCalledWith('shot.png', 'image/png', 'iVBORw0K')
    expect(mocks.chatSavePastedAttachment).toHaveBeenCalledWith('report.pdf', 'JVBERi0x')
    expect(uploaded).toMatchObject([
      { type: 'image', name: 'shot.png', path: '/tmp/kivio-chat-paste/paste-1-shot.png' },
      { type: 'file', name: 'report.pdf', path: '/tmp/kivio-chat-paste/paste-2-report.pdf' },
    ])
  })

  it('opens remote images in the built-in image viewer without calling open_local_file', async () => {
    mocks.canUseHostDialogs.mockReturnValue(false)
    mocks.invokeEntity.mockResolvedValue({
      success: true,
      data: 'data:image/png;base64,iVBORw0K',
    })

    await openRemoteFileOnViewer({
      path: 'charts/plot.png',
      conversationId: 'conv-remote-1',
    })

    expect(mocks.invokeEntity).toHaveBeenCalledWith('chat_read_attachment', {
      conversationId: 'conv-remote-1',
      path: 'charts/plot.png',
      workspaceRelative: true,
    })
    expect(mocks.openChatImageViewer).toHaveBeenCalledWith({
      src: 'data:image/png;base64,iVBORw0K',
      alt: 'plot.png',
      name: 'plot.png',
    })
    expect(mocks.openDataUrlFile).not.toHaveBeenCalled()
  })

  it('downloads remote documents and opens them on the local desktop host via openDataUrlFile', async () => {
    mocks.canUseHostDialogs.mockReturnValue(false)
    mocks.invokeEntity.mockResolvedValue({
      success: true,
      data: 'data:application/pdf;base64,JVBERi0x',
    })

    await openRemoteFileOnViewer({
      path: '/remote/work/summary.pdf',
      conversationId: 'conv-remote-1',
    })

    expect(mocks.invokeEntity).toHaveBeenCalledWith('chat_read_attachment', {
      conversationId: 'conv-remote-1',
      path: '/remote/work/summary.pdf',
    })
    expect(mocks.openDataUrlFile).toHaveBeenCalledWith(
      'summary.pdf',
      'data:application/pdf;base64,JVBERi0x',
    )
  })
})
