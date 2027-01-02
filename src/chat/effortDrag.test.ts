import { describe, expect, it } from 'vitest'
import { beginEffortDrag, effortStops } from './effortDrag'
import { effortPaint } from './effortAppearance'

const model = (values: string[]) => values.map(value => ({ value, disabled: false }))

describe('effort capture', () => {
  it.each([
    ['low', 'medium', 'high'],
    ['low', 'high', 'max'],
    ['low', 'medium', 'high', 'xhigh'],
    ['low', 'medium', 'high', 'xhigh', 'max'],
    ['off', 'low', 'medium', 'high', 'xhigh', 'max'],
  ].map(values => ({ values })))('uses the exact provider stops in $values', ({ values }) => {
    for (const mode of [true, false]) {
      const { stops, end } = effortStops(model(values), mode, false)
      expect(stops).toHaveLength(values.length + Number(mode))
      expect(stops[0].ratio === 0).toBe(values[0] === 'off')
      expect(stops[values.length - 1].ratio).toBe(end)
      expect(stops.at(-1)?.ratio).toBe(1)
      const grip = beginEffortDrag(stops, mode ? values.length : -1, 12, 230, 12, 0, -1)!
      for (let i = 0; i < stops.length; i++) {
        const { ratio } = stops[i]
        const result = grip.sample(12 + 230 * ratio, 250 * (i + 1))
        expect(result.index).toBe(i)
        expect(result.ratio).toBeCloseTo(ratio, 6)
      }
    }
  })

  const { stops } = effortStops(model(['off', 'low', 'high', 'max']), true, false)
  const interval = stops[1].ratio * 300
  const grip = () => beginEffortDrag(stops, 4, 0, 300, interval, 0, 1)!
  it('predicts a moving release but drops momentum after waiting and reversal', () => {
    const fast = grip()
    const paused = grip()
    const reversed = grip()
    for (const g of [fast, paused, reversed]) {
      g.sample(1.25 * interval, 22)
      expect(g.sample(1.47 * interval, 38).index).toBe(1)
    }
    expect(fast.sample(1.47 * interval, 40, true).index).toBe(2)
    expect(paused.sample(1.47 * interval, 158, true).index).toBe(1)
    expect(reversed.sample(1.42 * interval, 50, true).index).toBe(1)
  })

  it('never uses momentum to cross from Max to Persistent', () => {
    const g = grip()
    g.sample(240, 18)
    expect(g.sample(277, 30, true).index).toBe(3)
    expect(g.sample(285, 40, true).index).toBe(4)
    expect(g.sample(270, 45, true).index).toBe(4)
    expect(g.sample(260, 50, true).index).toBe(3)
  })

  it('skips unavailable Off and a locked Persistent even with a fast drag', () => {
    const options = model(['off', 'low', 'high', 'max'])
    options[0].disabled = true
    const { stops } = effortStops(options, true, true)
    const g = beginEffortDrag(stops, 4, 0, 300, 0, 0, -1)!
    expect(g.index).toBe(1)
    expect(g.sample(399, 25, true)).toMatchObject({ index: 3, ratio: 0.8 })
    expect(g.sample(-200, 42, true).index).toBe(1)
    expect(beginEffortDrag([{ ratio: 1, disabled: true }], 0, 0, 100, 99, 0, 0)).toBeNull()
  })

  it('keeps the single available stop usable and aliases only change appearance', () => {
    const { stops } = effortStops(model(['high']), false, false)
    expect(beginEffortDrag(stops, -1, 0, 240, 0, 0, -1)?.sample(10, 50, true))
      .toMatchObject({ ratio: 1, index: 0 })
    expect(effortPaint('xhigh')).toBe(effortPaint('Extra High'))
    const paints = ['low', 'medium', 'high', 'xhigh', 'max'].map(effortPaint)
    expect(new Set(paints.map(p => p.index)).size).toBe(5)
    expect(new Set(paints.map(p => p.colors.join(','))).size).toBe(5)
  })
})
