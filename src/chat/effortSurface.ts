import fragment from './effort.frag?raw'
import { effortPaint, trackInset } from './effortAppearance'
import type { EffortMotion } from './effortMotion'

const vertex = `#version 300 es
void main() {
  vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
  gl_Position = vec4(p * 2. - 1., 0., 1.);
}`

type Frame = ReturnType<EffortMotion['frame']>

// Only the material is a canvas. The DOM owns selection, hit testing,
// accessibility, the inactive rail and the non-WebGL presentation.
export function createEffortSurface(canvas: HTMLCanvasElement) {
  if (typeof WebGL2RenderingContext === 'undefined') return null
  const gl = canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: true,
    depth: false, stencil: false, antialias: false, powerPreference: 'low-power' })
  if (!gl) return null
  const program = gl.createProgram()
  if (!program) return null
  for (const [kind, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
    const shader = gl.createShader(kind)
    if (!shader) { gl.deleteProgram(program); return null }
    gl.shaderSource(shader, source)
    gl.compileShader(shader)
    gl.attachShader(program, shader)
    gl.deleteShader(shader)
  }
  gl.linkProgram(program)
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program)
    return null
  }
  gl.useProgram(program)
  const location = (key: string) => gl.getUniformLocation(program, key)
  const pixels = location('pixels')
  const bounds = location('bounds')
  const rail = location('rail')
  const state = location('state')
  const lens = location('lens')
  const reaction = location('reaction')
  const tint = location('tint[0]')
  let last: ReturnType<typeof effortPaint> | undefined
  const colors = new Float32Array(12)
  let ramp = 0
  let onset = 0
  return {
    paint(frame: Frame, width: number, end: number, level: string | undefined, reduced: boolean, dark: boolean) {
      const scale = Math.max(1.5, Math.min(window.devicePixelRatio || 1, 2.5))
      const w = Math.round((width + 16) * scale)
      const h = Math.round(42 * scale)
      if (canvas.width !== w || canvas.height !== h) {
        canvas.width = w
        canvas.height = h
      }
      // A restored context has fresh uniforms even when the backing size
      // already matches (also happens on a StrictMode remount).
      gl.viewport(0, 0, w, h)
      gl.uniform2f(pixels, w, h)
      gl.uniform2f(bounds, width + 16, 42)
      const paint = effortPaint(level)
      if (last && last !== paint) onset = 1
      onset = reduced ? 0 : onset * Math.exp(-6 * frame.dt)
      const k = !last || reduced ? 1 : 1 - Math.exp(-25 * frame.dt)
      last = paint
      ramp = Math.abs(ramp - paint.index) > 1.08 ? paint.index : ramp + (paint.index - ramp) * k
      for (let i = 0; i < colors.length; i++) colors[i] += (paint.colors[i] - colors[i]) * k
      const span = width - 2 * trackInset
      gl.uniform4f(rail, trackInset, trackInset + end * span, end < 1 ? width - trackInset : width + 60, 13.5)
      gl.uniform4f(lens, trackInset + span * frame.ratio, frame.press, frame.force, frame.phase)
      gl.uniform4f(state, ramp, Number(dark), 0.56 / scale, 11.15)
      gl.uniform3f(reaction, onset, frame.strength, frame.squeeze)
      gl.uniform3fv(tint, colors)
      gl.drawArrays(gl.TRIANGLES, 0, 3)
    },
    dispose() { gl.deleteProgram(program) },
  }
}
