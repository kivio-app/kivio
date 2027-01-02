// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { EffortMotion } from './effortMotion'
import { createEffortSurface } from './effortSurface'

describe('effort material', () => {
  afterEach(() => { vi.unstubAllGlobals() })

  it('keeps the DOM fallback when WebGL is unavailable', () => {
    vi.stubGlobal('WebGL2RenderingContext', undefined)
    expect(createEffortSurface(document.createElement('canvas'))).toBeNull()
  })

  it('initializes both size uniforms again when a program is recreated on the same canvas', () => {
    vi.stubGlobal('WebGL2RenderingContext', class {})
    const canvas = document.createElement('canvas')
    const gl = {
      createProgram: () => ({}), createShader: () => ({}), shaderSource: vi.fn(), compileShader: vi.fn(),
      attachShader: vi.fn(), deleteShader: vi.fn(), linkProgram: vi.fn(), getProgramParameter: () => true,
      useProgram: vi.fn(), getUniformLocation: (_: unknown, name: string) => name, viewport: vi.fn(),
      uniform2f: vi.fn(), uniform4f: vi.fn(), uniform3f: vi.fn(), uniform3fv: vi.fn(),
      drawArrays: vi.fn(), deleteProgram: vi.fn(),
    }
    vi.spyOn(canvas, 'getContext').mockReturnValue(gl as unknown as WebGL2RenderingContext)
    const input = { held: false, reduced: false, ratio: 0.46 }
    const frame = new EffortMotion(input).frame(input, 0)
    for (let mount = 0; mount < 2; mount++) {
      const surface = createEffortSurface(canvas)!
      gl.uniform2f.mockClear()
      surface.paint(frame, 254, 0.8, 'high', false, false)
      expect(gl.uniform2f).toHaveBeenCalledWith('pixels', canvas.width, canvas.height)
      expect(gl.uniform2f).toHaveBeenCalledWith('bounds', 270, 42)
      surface.dispose()
    }
    expect(gl.drawArrays).toHaveBeenCalledTimes(2)
    expect(gl.deleteProgram).toHaveBeenCalledTimes(2)
  })
})
