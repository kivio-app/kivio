// @vitest-environment jsdom
import { act, renderHook } from '@testing-library/react'
import { getComposerDraft, setComposerDraft } from '../composerDraft'
import { describe, expect, it } from 'vitest'
import { createChatExecutionOwner } from '../chatExecutionOwner'
import { isPersistentDraft, hasPersistentRequest, persistentRestriction, useComposerMode } from './persistentMode'

describe('useComposerMode', () => {
  it('disarms the picker on navigation, incompatible modes and mirrors the goal alias', () => {
    const a = { id: 'persistent-first', available: true }
    const { result, rerender } = renderHook(
      ({ id, available }) => useComposerMode(id, undefined, available, false), { initialProps: a })
    act(() => result.current.persistent!.toggle())
    expect(result.current.persistent?.selected).toBe(true)
    rerender({ ...a, id: 'persistent-second' })
    expect(result.current.persistent?.selected).toBe(false)
    rerender(a)
    expect(result.current.persistent?.selected).toBe(false)
    act(() => result.current.persistent!.toggle())
    rerender({ ...a, available: false })
    expect(result.current.persistent).toBeUndefined()
    rerender(a)
    expect(result.current.persistent?.selected).toBe(false)
    act(() => setComposerDraft(a.id, { input: '/goal check', quotes: [], attachments: [] }))
    expect(result.current.persistent).toMatchObject({ active: true, selected: false })
    act(() => result.current.persistent!.toggle())
    expect(getComposerDraft(a.id)?.input).toBe('check')
  })

  it('follows an uncommitted request across chats and restores normal effort after settlement', () => {
    const owner = createChatExecutionOwner()
    const a = 'persistent-running'
    const b = 'persistent-idle'
    const stored = [{ id: 'old', role: 'user' as const, content: 'previous turn', timestamp: 1 }]
    const { result, rerender } = renderHook((id: string) => useComposerMode(
      id, undefined, true, owner.snapshot(id).inFlight && hasPersistentRequest(owner.overlayMessages(id, stored)),
      undefined, owner.snapshot(id).startedAt,
    ), { initialProps: a })
    act(() => result.current.persistent!.toggle())
    act(() => {
      owner.begin({ conversationId: a, kind: 'send', startedAt: 100,
        optimistic: { content: '/persistent check', attachments: [] } })
      result.current.persistent!.onSent()
    })
    expect(result.current.persistent).toMatchObject({ active: true, running: true, selected: false })
    rerender(b)
    expect(result.current.persistent?.active).toBe(false)
    rerender(a)
    expect(result.current.persistent?.running).toBe(true)
    expect(result.current.persistent?.startedAt).toBe(100)
    owner.observe({ kind: 'drop', conversationId: a })
    rerender(a)
    expect(result.current.persistent).toMatchObject({ active: false, running: false, selected: false })
    stored[0].content = '/persistent old'
    owner.begin({ conversationId: a, kind: 'send', startedAt: 200,
      optimistic: { content: 'ordinary turn', attachments: [] } })
    rerender(a)
    expect(result.current.persistent?.active).toBe(false)
    owner.observe({ kind: 'drop', conversationId: a })
  })

  it('keeps a restricted picker visible and never arms a send in Plan mode', () => {
    const { result, rerender } = renderHook((plan: boolean) => useComposerMode(
      'persistent-restrict', undefined, true, false, persistentRestriction(plan, 1),
    ), { initialProps: false })
    act(() => result.current.persistent!.toggle())
    rerender(true)
    expect(result.current.persistent).toMatchObject({ active: false, selected: false, restriction: 'chatPersistentPlan' })
    act(() => result.current.persistent!.toggle())
    rerender(false)
    expect(result.current.persistent?.selected).toBe(false)
    expect(result.current.persistent?.restriction).toBeUndefined()
    expect(persistentRestriction(true, 1)).toBe('chatPersistentPlan')
    expect(persistentRestriction(false, 2)).toBe('chatPersistentMultiple')
  })

  it('mirrors a typed command and removes only the prefix, preserving image positions and quotes', () => {
    const id = 'persistent-explicit'
    const prefix = '  /Persistent  '
    setComposerDraft(id, { input: prefix + 'verify', quotes: ['quoted'],
      attachments: [{ id: 'file', type: 'image', path: 'picture.png', name: 'picture.png', offset: prefix.length + 2 }] })
    const { result } = renderHook(() => useComposerMode(id, undefined, true, false))
    expect(result.current.persistent).toMatchObject({ active: true, selected: false })
    act(() => result.current.persistent!.toggle())
    expect(result.current.persistent?.active).toBe(false)
    expect(getComposerDraft(id)).toMatchObject({ input: 'verify', quotes: ['quoted'], attachments: [{ offset: 2 }] })
  })
})

it.each(['explain /goal please', '/goals x', '/goal/example', '> /goal task', '`/goal task`', 'https://host/goal'])('leaves literal %s alone', text => {
  expect(isPersistentDraft(text)).toBe(false)
})
