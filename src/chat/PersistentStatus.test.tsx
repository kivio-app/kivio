// @vitest-environment jsdom
import { act, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LangContext, ensureLocale } from '../components/i18n'
import { PersistentStatus } from './PersistentStatus'

describe('PersistentStatus', () => {
  afterEach(() => { vi.useRealTimers() })

  it('counts from the actual start across minutes and hours, including time spent away', () => {
    vi.useFakeTimers()
    vi.setSystemTime(100_000)
    const view = render(<PersistentStatus startedAt={41_000} />)
    expect(screen.getByText('处理中')).toBeVisible()
    const mark = view.container.querySelector('.kv-persistent-mark')!
    expect(mark).toHaveAttribute('aria-hidden', 'true')
    expect(mark.querySelector('.kv-persistent-mark__orbit')).not.toBeNull()
    expect(screen.queryByRole('button')).toBeNull()
    expect(screen.queryByText('持续处理中')).toBeNull()
    expect(screen.getByRole('timer')).toHaveTextContent('59秒')
    act(() => { vi.advanceTimersByTime(1000) })
    expect(screen.getByRole('timer')).toHaveTextContent('1分钟0秒')
    expect(view.container.querySelector('.kv-persistent-mark')).toBe(mark)
    view.unmount()
    expect(vi.getTimerCount()).toBe(0)
    vi.setSystemTime(41_000 + 12_842_000)
    const back = render(<PersistentStatus startedAt={41_000} />)
    expect(screen.getByRole('timer')).toHaveTextContent('3小时34分钟2秒')
    back.rerender(<PersistentStatus startedAt={41_000} cancelling />)
    expect(screen.getByText('正在停止')).toBeVisible()
    expect(back.container.querySelector('.kv-persistent-mark')).not.toBeNull()
    expect(back.container.querySelector('.kv-persistent-mark__orbit')).toBeNull()
  })

  it('uses localized elapsed time and never displays a negative or invented duration', async () => {
    await ensureLocale('en')
    vi.useFakeTimers()
    vi.setSystemTime(2000)
    const view = render(<LangContext.Provider value="en"><PersistentStatus startedAt={2500} /></LangContext.Provider>)
    expect(screen.getByText('Processing')).toBeVisible()
    expect(screen.getByRole('timer')).toHaveTextContent('0s')
    act(() => { vi.advanceTimersByTime(3_602_000) })
    expect(screen.getByRole('timer')).toHaveTextContent('1h0m1s')
    view.rerender(<PersistentStatus />)
    expect(screen.queryByRole('timer')).toBeNull()
    expect(vi.getTimerCount()).toBe(0)
  })
})
