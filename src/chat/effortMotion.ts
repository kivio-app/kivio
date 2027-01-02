// Adapted from Kivio Mobile src/ui/liquidMotion.ts. No React Native dependencies.
// Normalized positions so density, font size and rotation never enter the physics.
const bound = (x: number, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, x))
export type EffortTarget = {
  ratio: number
  held: boolean
  reduced: boolean
  release?: { from: number; at: number; distancePx?: number }
}

// Approach with an underdamped spring, then absorb the first overshoot.
// Elapsed time is measured from pointerup, independent of frame cadence.
function releasePose(t: EffortTarget, now: number) {
  const mark = bound(t.ratio)
  if (!t.release || t.held || t.reduced) return { position: mark, squeeze: 0 }
  // Short corrections settle sooner. Keep a single spring cycle and the
  // same overshoot proportion for longer pulls (roughly one thumb wide).
  const durationScale = 0.6 + 0.4 * bound((t.release.distancePx ?? 28) / 28)
  const seconds = (now - t.release.at) / (1000 * durationScale)
  if (seconds <= 0) return { position: bound(t.release.from), squeeze: 0 }
  const frequency = 24
  const damping = 18
  const peak = Math.PI / frequency
  const settle = 0.16
  if (seconds >= peak + settle) return { position: mark, squeeze: 0 }

  const phase = frequency * seconds
  const u = bound((seconds - peak) / settle)
  const remaining = seconds < peak
    ? Math.exp(-damping * seconds) * (Math.cos(phase) + damping / frequency * Math.sin(phase))
    : -Math.exp(-damping * peak) * (1 - u * u * (3 - 2 * u))
  const distance = t.release.from - mark
  // The rail ends cannot overshoot. Transfer that part of the motion to
  // the thumb, with a smaller deformation on an interior mark.
  const weight = mark === 0 || mark === 1 ? 1.1 : 0.65
  return {
    position: bound(mark + distance * remaining),
    squeeze: Math.max(0, -remaining) * weight * bound(Math.abs(distance) * 20),
  }
}

// The pointer and the lens use the same normalized position. Pressure
// and pigment lag slightly, but never delay the position of a drag.
export class EffortMotion {
  private last: number
  private phase = 0
  private press = 0
  private velocity = 0
  private impulse = 0
  private previous?: number

  constructor(t: EffortTarget) {
    this.last = bound(t.ratio)
  }

  frame(t: EffortTarget, now: number) {
    const dt = this.previous === undefined ? 1 / 60 : bound((now - this.previous) / 1000, 0, 0.13)
    this.previous = now
    const { position, squeeze } = releasePose(t, now)
    const diff = position - this.last
    this.last = position
    if (t.reduced) {
      this.press = this.velocity = this.impulse = 0
    } else {
      this.phase += dt
      this.press += ((t.held ? 1 : 0) - this.press) * (1 - Math.exp(-24 * dt))
      this.velocity = bound(this.velocity * Math.exp(-17 * dt) + diff * 9, -1, 1)
      this.impulse = bound(this.impulse * Math.exp(-9 * dt) + Math.min(0.42, Math.abs(diff) * 5))
    }
    return { ratio: position, squeeze, phase: this.phase, press: this.press,
      force: this.velocity, strength: bound(this.impulse + 0.2 * this.press), dt }
  }
}
