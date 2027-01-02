import type { CSSProperties } from 'react'

export const trackInset = 12
export const stepPosition = (ratio: number) =>
  `calc(${trackInset}px + (100% - ${trackInset * 2}px) * ${ratio})`

// The first four channels are the pigment, the last two are text on light
// and dark surfaces. Indices also select the motion profile in effort.frag.
function palette(index: number, depth: string, base: string, tint: string, glow: string, ink: string, night: string) {
  const colors = [depth, base, tint, glow].flatMap(hex => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16) / 255))
  const style = { '--effort-first': depth, '--effort-mid': base, '--effort-last': tint,
    '--effort-glow': glow, '--effort-ink': ink, '--effort-night': night } as CSSProperties
  return { index, colors, style }
}

const palettes = {
  neutral: palette(0, '#404452', '#68728a', '#9ca6b6', '#d7dbe4', '#565c6c', '#b3bfd7'),
  low: palette(1, '#064543', '#008274', '#29d2b3', '#beffef', '#086b60', '#78e0c9'),
  medium: palette(2, '#102e66', '#1555b4', '#36b6ee', '#ace7ff', '#1b5898', '#80caff'),
  high: palette(3, '#151548', '#37329b', '#9155df', '#e6bdff', '#3c197f', '#c2a8ff'),
  xhigh: palette(4, '#431545', '#8d2563', '#ee6598', '#ffc6d2', '#902355', '#ff9fc1'),
  max: palette(5, '#78261c', '#d45118', '#ff9626', '#ffe090', '#974109', '#ffb86f'),
  ultra: palette(6, '#0b174c', '#304bc9', '#82bdff', '#edfaff', '#21429a', '#b5d4ff'),
  persistent: palette(7, '#141344', '#41389a', '#986ce7', '#92edff', '#412281', '#c5b6ff'),
}
const aliases: Record<string, keyof typeof palettes> = {
  min: 'low', minimal: 'low', xlow: 'low', verylow: 'low', med: 'medium',
  veryhigh: 'xhigh', extrahigh: 'xhigh', maximum: 'max', xmax: 'max', ultrahigh: 'ultra',
}
export function effortPaint(level?: string) {
  const key = level?.toLowerCase().replace(/[-_ ]/g, '') ?? ''
  const name = Object.hasOwn(aliases, key) ? aliases[key] : key
  return Object.hasOwn(palettes, name) ? palettes[name as keyof typeof palettes] : palettes.neutral
}

export const effortPalette = (level?: string) => effortPaint(level).style
