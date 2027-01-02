import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react'
import { EffortMotion, type EffortTarget } from './effortMotion'
import { stepPosition, trackInset } from './effortAppearance'
import { createEffortSurface } from './effortSurface'

type Props = {
  ratio: number
  mark: number
  level?: string
  stops: readonly { ratio: number; disabled: boolean }[]
  effortEnd: number
  knobIcon?: ReactNode
  held: boolean
  automatic: boolean
  knobRef: RefObject<HTMLSpanElement>
}

export function EffortTrack({ ratio, mark, level, stops, held, automatic, effortEnd, knobRef, knobIcon }: Props) {
  const host = useRef<HTMLSpanElement>(null)
  const canvas = useRef<HTMLCanvasElement>(null)
  const target = useRef<EffortTarget>({ ratio, held, reduced: false })
  const [motion] = useState(() => new EffortMotion(target.current))
  const state = useRef({ level, automatic, effortEnd, position: mark })
  const redraw = useRef<(at?: number) => void>(() => {})
  const hasRail = stops.some(s => s.ratio <= effortEnd)

  // Only pointer release, a new selection or re-grabbing can change the
  // spring. Resizes, theme changes and late provider replies cannot reset it.
  useLayoutEffect(() => {
    const before = target.current
    const from = before.held ? ratio : state.current.position
    const width = Math.max(0, (host.current?.clientWidth ?? 0) - 2 * trackInset)
    const release = !held && !before.reduced && !automatic && (before.held || before.ratio !== mark) && from !== mark
      ? { from, at: performance.now(), distancePx: Math.abs(mark - from) * width } : undefined
    target.current = { ratio: held ? ratio : mark, held, release, reduced: before.reduced }
    Object.assign(state.current, { level, automatic, effortEnd })
    redraw.current(release?.at)
  }, [ratio, mark, held, automatic, level, effortEnd])

  useLayoutEffect(() => {
    const root = host.current
    const layer = canvas.current
    if (!root || !layer) return
    const media = window.matchMedia?.('(prefers-reduced-motion: reduce)')
    let surface: ReturnType<typeof createEffortSurface> = null
    let width = root.clientWidth
    let handle = 0
    let timer = 0
    let dark = !!root.closest('.dark')
    let activeUntil = 0
    const stop = () => {
      cancelAnimationFrame(handle)
      window.clearTimeout(timer)
    }
    const draw = (now: number) => {
      const t = target.current
      const view = state.current
      // With no measured rail, preserve the release sample until the first
      // visible frame. Settings updates must not advance an invisible spring.
      const frame = motion.frame(t, width || !t.release ? now : t.release.at)
      view.position = frame.ratio
      const ratio = frame.ratio
      root.style.setProperty('--kv-effort-ratio', String(ratio))
      root.style.setProperty('--kv-effort-fill', stepPosition(Math.min(view.effortEnd, ratio)))
      if (knobRef.current) {
        knobRef.current.style.left = stepPosition(ratio)
        knobRef.current.style.transform = `translate(-50%, -50%) scale(${1 + 0.024 * frame.press + 0.022 * frame.squeeze})`
      }
      const render = hasRail && width > 2 * trackInset && !view.automatic ? surface : null
      render?.paint(frame, width, view.effortEnd, view.level, t.reduced, dark)
      root.classList.toggle('has-material', !!render)
      if (!width || document.hidden || t.reduced) return
      if (t.held || now < activeUntil) handle = requestAnimationFrame(draw)
      else if (render && view.level !== 'off') {
        timer = window.setTimeout(() => { handle = requestAnimationFrame(draw) }, 22)
      }
    }
    const refresh = (now = performance.now()) => {
      stop()
      activeUntil = now + 360
      draw(now)
    }
    redraw.current = refresh
    const resize = () => { width = root.clientWidth; refresh() }
    const settings = () => {
      dark = !!root.closest('.dark')
      target.current.reduced = !!media?.matches
      if (target.current.reduced) target.current.release = undefined
      refresh()
    }
    const lost = (event: Event) => {
      event.preventDefault()
      surface = null
      refresh()
    }
    const restore = () => {
      surface = createEffortSurface(layer)
      settings()
    }
    layer.addEventListener('webglcontextlost', lost)
    layer.addEventListener('webglcontextrestored', restore)
    restore()
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(resize) : null
    observer?.observe(root)
    const theme = new MutationObserver(() => {
      if (dark !== !!root.closest('.dark')) settings()
    })
    theme.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] })
    media?.addEventListener?.('change', settings)
    document.addEventListener('visibilitychange', settings)
    window.addEventListener('resize', resize)
    return () => {
      stop()
      redraw.current = () => {}
      observer?.disconnect()
      theme.disconnect()
      media?.removeEventListener?.('change', settings)
      document.removeEventListener('visibilitychange', settings)
      window.removeEventListener('resize', resize)
      layer.removeEventListener('webglcontextlost', lost)
      layer.removeEventListener('webglcontextrestored', restore)
      surface?.dispose()
    }
  }, [motion, knobRef, hasRail])

  return (
    <span ref={host} className="kv-effort__progress" aria-hidden="true">
      {hasRail && (
        <span className="kv-effort__bed" style={{ width: `calc(${stepPosition(effortEnd)} + ${trackInset}px)` }} />
      )}
      {hasRail && <span className="kv-effort__fill" data-auto={automatic} data-off={level === 'off' && !held} />}
      <canvas ref={canvas} className="kv-effort__material" />
      {stops.map((stop, i) => stop.ratio <= effortEnd && (
        <span key={i} className="kv-effort__tick" style={{ left: stepPosition(stop.ratio) }}
          data-muted={stop.disabled} data-lit={!automatic && stop.ratio < (held ? ratio : mark)}
          data-covered={!automatic && Math.abs(stop.ratio - (held ? ratio : mark)) < 0.045} />
      ))}
      {!automatic && <span ref={knobRef} className="kv-effort__knob">{knobIcon}</span>}
    </span>
  )
}
