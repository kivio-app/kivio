import { describe, expect, it } from 'vitest'
import { EffortMotion } from './effortMotion'

describe('effort track', () => {
  const base = { ratio: 0.4, held: false, reduced: false }
  it('tracks the pointer exactly and keeps the thumb still when released on a mark', () => {
    const motion = new EffortMotion(base)
    motion.frame(base, 0)
    const next = { ...base, ratio: 0.753 }
    const drag = motion.frame({ ...next, held: true }, 16)
    expect(drag.ratio).toBe(next.ratio)
    expect(drag.force).toBeGreaterThan(0)
    for (let t = 32; t < 3000; t += 16) expect(motion.frame(next, t).ratio).toBe(next.ratio)
    const end = motion.frame(next, 3000)
    expect(end.strength).toBeLessThan(0.01)
    expect(end.press).toBeLessThan(0.01)
    const idle = motion.frame(next, 3032)
    expect(idle.phase).toBeGreaterThan(end.phase)
    expect(idle.ratio).toEqual(end.ratio)
  })
  it('uses the release sample even when the last move was in a different level', () => {
    const motion = new EffortMotion(base)
    motion.frame({ ...base, held: true, ratio: 0.21 }, 10)
    const released = { ...base, ratio: 0.94 }
    for (const t of [11, 12, 40, 55, 65, 150, 240, 680, 3500]) {
      expect(motion.frame(released, t).ratio).toBe(0.94)
    }
  })
  it.each([[0.86, 2 / 3], [0.39, 2 / 3], [0.62, 2 / 3], [0.27, 0], [0.8, 1]])(
    'springs once from %s toward %s, compressing at the rail ends',
    (from, mark) => {
      const motion = new EffortMotion(base)
      const target = { ...base, ratio: mark, release: { from, at: 120 } }
      expect(motion.frame({ ...base, held: true, ratio: from }, 105).ratio).toBe(from)
      const sample = (ms: number) => motion.frame(target, 120 + ms)
      expect(sample(0).ratio).toBe(from)
      const direction = Math.sign(mark - from)
      let previous = from
      const peak = Math.PI * 1000 / 24
      for (const ms of [8, 16, 32, 51, 90, 105, peak]) {
        const frame = sample(ms)
        expect((frame.ratio - previous) * direction).toBeGreaterThanOrEqual(0)
        previous = frame.ratio
      }
      const rebound = sample(peak)
      expect(rebound.squeeze).toBeGreaterThan(0)
      if (mark === 0 || mark === 1) expect(rebound.ratio).toBe(mark)
      else expect((rebound.ratio - mark) / (mark - from)).toBeCloseTo(0.0948, 3)
      for (const ms of [140, 186, 225, 270, 300, 800]) {
        const frame = sample(ms)
        expect((frame.ratio - previous) * direction).toBeLessThanOrEqual(0)
        expect((frame.ratio - mark) * direction).toBeGreaterThanOrEqual(0)
        previous = frame.ratio
      }
      expect(previous).toBe(mark)
      expect(sample(900).squeeze).toBe(0)
    },
  )
  it('settles small adjustments sooner and keeps the same response across frame rates', () => {
    const sample = (distancePx: number, interval: number) => {
      const motion = new EffortMotion(base)
      const target = { ...base, release: { from: base.ratio + distancePx / 300, at: 0, distancePx } }
      const at = (ms: number) => motion.frame(target, ms).ratio
      const start = at(0)
      for (let ms = interval; ms < 80; ms += interval) at(ms)
      return [start, at(80), at(205), at(300)]
    }
    const short = sample(5, 16)
    expect(short).toEqual(sample(5, 7))
    expect(short[0]).toBeGreaterThan(base.ratio)
    expect(short[1]).toBeLessThan(base.ratio)
    expect(short[2]).toBe(base.ratio)
    const long = sample(60, 16)
    expect(long[2]).toBeLessThan(base.ratio)
    expect(long[3]).toBe(base.ratio)
  })

  it('interrupts a return immediately on re-grab or reduced motion and tolerates missed frames', () => {
    const motion = new EffortMotion(base)
    const returning = { ...base, ratio: 2 / 3, release: { from: 0.86, at: 0 } }
    const halfway = motion.frame(returning, 50).ratio
    expect(halfway).toBeCloseTo(0.75, 2)
    expect(motion.frame({ ...returning, ratio: 0.79, held: true }, 60).ratio).toBe(0.79)
    expect(motion.frame({ ...returning, reduced: true }, 70).ratio).toBe(2 / 3)
    expect(new EffortMotion(base).frame(returning, 800).ratio).toBe(2 / 3)
  })
  it('disables both decorative motion and spring movement with reduced motion', () => {
    const motion = new EffortMotion(base)
    const first = motion.frame({ ...base, held: true, ratio: 0.8 }, 10)
    const frozen = motion.frame({ ...base, ratio: 1, reduced: true }, 110)
    expect(frozen).toMatchObject({ ratio: 1, press: 0, force: 0, strength: 0, phase: first.phase })
    expect(motion.frame({ ...base, held: true, reduced: true }, 910).phase).toBe(first.phase)
  })
})
