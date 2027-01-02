interface Stop { ratio: number; disabled: boolean }
const clamp = (x: number) => Math.min(1, Math.max(0, x))
const ease = (x: number) => { const t = clamp(x); return t * t * (3 - 2 * t) }

// Only a genuine Off empties the track. Keep some pigment under Low,
// and reserve a distinct gap for Persistent regardless of the model.
export function effortStops(steps: readonly { value: string; disabled: boolean }[], mode: boolean, modeLocked: boolean) {
  const end = mode ? 0.8 : 1
  const start = steps[0]?.value.toLowerCase() === 'off' ? 0 : 0.15
  const stops = steps.map(({ disabled }, i) => ({
    disabled,
    ratio: i === steps.length - 1 ? end : end * (start + (1 - start) * (i / (steps.length - 1))),
  }))
  if (mode) stops.push({ ratio: 1, disabled: modeLocked })
  return { stops, end }
}

export function beginEffortDrag(stops: readonly Stop[], modeIndex: number, start: number, travel: number,
  clientX: number, time: number, grabbedIndex: number) {
  const enabled = stops.flatMap((stop, index) => stop.disabled ? [] : [{ ...stop, index }])
  if (!enabled.length) return null
  const position = (x: number) => Math.max(enabled[0].ratio,
    Math.min(enabled[enabled.length - 1].ratio, (x - start) / travel))
  const down = position(clientX)
  const hit = enabled.find(s => s.index === grabbedIndex)
    ?? enabled.reduce((a, b) => Math.abs(b.ratio - down) < Math.abs(a.ratio - down) ? b : a)
  let last = hit.index
  let raw = down
  let previous = time
  let speed = 0
  let direction = 0
  let distance = 0
  let moved = false

  function sample(x: number, at: number, release = false) {
    const next = position(x)
    const dt = Math.max(1, at - previous)
    const delta = next - raw
    const dir = Math.sign(delta)
    if (Math.abs(x - clientX) > 3) moved = true
    if (dt > 87 || (dir && dir !== direction)) {
      speed = 0
      distance = 0
    }
    if (dir && (Math.abs(delta) * travel >= 0.42 || release)) {
      direction = dir
      const instant = Math.abs(delta) / Math.max(5, dt)
      speed += (instant - speed) * (distance ? 1 - Math.exp(-dt / 21) : 1)
      distance += Math.abs(delta)
      previous = at
      raw = next
    }
    if (enabled.length === 1 || (release && !moved)) return { index: hit.index, ratio: next, moved }
    let i = 1
    while (i < enabled.length - 1 && next > enabled[i].ratio) i++
    const a = enabled[i - 1]
    const b = enabled[i]
    const span = b.ratio - a.ratio
    const within = (next - a.ratio) / span
    const velocity = (1000 * speed / span) * (1 - ease((at - previous - 10) / 60))
    // Project only a moving release, at most one fifth of this interval.
    // Never flick into a mode that may incur more tokens.
    const mode = b.index === modeIndex
    const predict = release && !mode && at - time >= 10
      ? 0.2 * ease((velocity - 2.1) / 6) * ease((distance / span - 0.2) / 0.24) * direction : 0
    const threshold = mode ? (last >= b.index ? 0.42 : 0.69) : (last >= b.index ? 0.45 : 0.55)
    last = within + predict >= threshold ? b.index : a.index
    const offset = next - (within < 0.5 ? a : b).ratio
    const pull = (1 - ease(Math.abs(offset) / (0.355 * span))) * (0.41 - 0.22 * ease(velocity / 7))
    const resistance = Math.max(-3.2 / travel, Math.min(3.2 / travel, offset * pull))
    return { index: last, ratio: next - resistance, moved }
  }
  return { index: hit.index, ratio: down, sample }
}
