import { act, fireEvent, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ConversationLoadingState } from './ConversationLoadingState'

describe('ConversationLoadingState', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  it('keeps the previous conversation visible for fast loads, then covers it with the logo', () => {
    const { container } = render(<ConversationLoadingState />)
    act(() => { vi.advanceTimersByTime(399) })
    expect(container.querySelector('.chat-conversation-loading')).toBeNull()
    act(() => { vi.advanceTimersByTime(1) })
    expect(container.querySelector('.chat-conversation-loading .kv-stream-dot-logo')).not.toBeNull()
  })

  it('explains a long wait without covering a retained conversation', () => {
    const cold = render(<ConversationLoadingState />)
    act(() => { vi.advanceTimersByTime(2000) })
    const hint = cold.getByText('正在等待设备响应…')
    expect(hint).toBeVisible()
    // Detach the delayed hint from flex flow so appearing at 2s never shifts the centered logo upward.
    expect(hint).toHaveClass('absolute')
    cold.unmount()
    const preview = render(<ConversationLoadingState retained />)
    act(() => { vi.advanceTimersByTime(159) })
    expect(preview.container.querySelector('.chat-sync-pill')).toBeNull()
    act(() => { vi.advanceTimersByTime(1) })
    expect(preview.container.querySelector('.chat-conversation-loading')).toBeNull()
    expect(preview.container.querySelector('.chat-sync-pill__arc')).not.toBeNull()
    expect(preview.getByText('Syncing…')).toBeVisible()
    preview.unmount()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('shows the paused sync pill immediately when retry is offered', () => {
    const onRetry = vi.fn()
    const preview = render(<ConversationLoadingState retained onRetry={onRetry} />)
    expect(preview.getByText('Sync paused')).toBeVisible()
    fireEvent.click(preview.getByRole('button', { name: 'Retry' }))
    expect(onRetry).toHaveBeenCalledOnce()
    preview.unmount()
  })

  it('renders connecting, reconnecting, and offline states in the top capsule pill', () => {
    const connecting = render(<ConversationLoadingState retained status="connecting" />)
    act(() => { vi.advanceTimersByTime(160) })
    expect(connecting.getByText('Connecting…')).toBeVisible()
    connecting.unmount()

    const reconnecting = render(<ConversationLoadingState retained status="reconnecting" />)
    act(() => { vi.advanceTimersByTime(160) })
    expect(reconnecting.getByText('Reconnecting…')).toBeVisible()
    reconnecting.unmount()

    const onReconnect = vi.fn()
    const offline = render(<ConversationLoadingState retained status="offline" onRetry={onReconnect} />)
    expect(offline.getByText('Offline')).toBeVisible()
    fireEvent.click(offline.getByRole('button', { name: 'Reconnect' }))
    expect(onReconnect).toHaveBeenCalledOnce()
    offline.unmount()
  })

  it('never covers the list when the load finishes before the delay', () => {
    const { container, unmount } = render(<ConversationLoadingState />)
    unmount()
    act(() => { vi.advanceTimersByTime(1000) })
    expect(container.querySelector('.chat-conversation-loading')).toBeNull()
  })
})
