import { useLayoutEffect, useState, type CSSProperties, type RefObject } from 'react'

type Direction = 'up' | 'down'

/** 优先沿调用方要求的方向展开，空间不足时择较宽裕的一侧，上下均保留视口边距。 */
export function modelPickerPosition(
  anchor: Pick<DOMRect, 'left' | 'top' | 'bottom'>,
  viewportWidth: number,
  viewportHeight: number,
  direction: Direction,
  fixed: boolean,
  withAgentRail = false,
): CSSProperties {
  const edge = 8
  // 模型区宽 380px，合一选择器额外留出 CSS 中 54px 的代理栏。
  const width = Math.max(0, Math.min(380 + (withAgentRail ? 54 : 0), viewportWidth - 2 * edge))
  const topSpace = anchor.top - 2 * edge
  const bottomSpace = viewportHeight - anchor.bottom - 2 * edge
  const upwards = direction === 'up'
    ? topSpace >= 320 || topSpace >= bottomSpace
    : bottomSpace < 320 && topSpace > bottomSpace
  const maxHeight = Math.max(0, Math.min(700, upwards ? topSpace : bottomSpace))
  const left = Math.max(edge, Math.min(anchor.left, viewportWidth - width - edge))
  return {
    width,
    left: fixed ? left : left - anchor.left,
    ...(upwards ? { bottom: fixed ? viewportHeight - anchor.top + edge : 'calc(100% + 8px)' }
      : { top: fixed ? anchor.bottom + edge : 'calc(100% + 8px)' }),
    ['--chat-popover-origin' as string]: upwards ? 'bottom left' : 'top left',
    maxHeight,
  }
}

export function useModelPickerPosition(
  open: boolean,
  anchorRef: RefObject<HTMLElement | null>,
  menuRef: RefObject<HTMLElement | null>,
  direction: Direction,
  fixed: boolean,
  withAgentRail = false,
) {
  const [position, setPosition] = useState<CSSProperties>()
  useLayoutEffect(() => {
    if (!open) return
    const anchor = anchorRef.current
    if (!anchor) return
    const measure = () => setPosition(modelPickerPosition(
      anchor.getBoundingClientRect(), window.innerWidth, window.innerHeight, direction, fixed, withAgentRail,
    ))
    const onScroll = (event: Event) => {
      if (!(event.target instanceof Node) || !menuRef.current?.contains(event.target)) measure()
    }
    const observer = new ResizeObserver(measure)
    observer.observe(anchor)
    const pane = anchor.closest('.chat-main-pane, .chat-titlebar-strip-content')
    if (pane) observer.observe(pane)
    measure()
    window.addEventListener('resize', measure)
    window.addEventListener('scroll', onScroll, true)
    return () => {
      observer.disconnect()
      window.removeEventListener('resize', measure)
      window.removeEventListener('scroll', onScroll, true)
    }
  }, [open, anchorRef, menuRef, direction, fixed, withAgentRail])
  return position
}
