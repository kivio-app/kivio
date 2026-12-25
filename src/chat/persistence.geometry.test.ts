/**
 * @vitest-environment jsdom
 */
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Monitor, Window } from '@tauri-apps/api/window'

const hoisted = vi.hoisted(() => ({
  monitors: [] as Monitor[],
}))

vi.mock('./platform', () => ({ isMac: false, isWindows: true, usesNativeTitlebar: false }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue(undefined) }))
vi.mock('@tauri-apps/api/window', () => {
  class LogicalSize {
    constructor(public width: number, public height: number) {}
  }
  class LogicalPosition {
    constructor(public x: number, public y: number) {}
  }
  return {
    LogicalSize,
    LogicalPosition,
    availableMonitors: vi.fn(async () => hoisted.monitors),
  }
})

const {
  CHAT_DEFAULT_SIZE,
  getRememberedChatGeometry,
  isChatWindowPlacementVisible,
  rememberChatGeometry,
  restoreChatWindowGeometry,
  snapshotChatWindowGeometry,
} = await import('./persistence')

function makePhysicalMonitor(
  physicalX: number,
  physicalY: number,
  physicalWidth: number,
  physicalHeight: number,
  scaleFactor = 1,
): Monitor {
  return {
    name: `monitor-${physicalX}`,
    position: { x: physicalX, y: physicalY },
    size: { width: physicalWidth, height: physicalHeight },
    workArea: {
      position: { x: physicalX, y: physicalY },
      size: { width: physicalWidth, height: physicalHeight },
    },
    scaleFactor,
  } as unknown as Monitor
}

function makeMonitor(x: number, y: number, width: number, height: number, scaleFactor = 1): Monitor {
  return makePhysicalMonitor(
    x * scaleFactor,
    y * scaleFactor,
    width * scaleFactor,
    height * scaleFactor,
    scaleFactor,
  )
}

function makeFakeWindow(options: {
  visible?: boolean
  minimized?: boolean
  maximized?: boolean
  fullscreen?: boolean
  scaleFactor?: number
  width: number
  height: number
  x: number
  y: number
}) {
  const scale = options.scaleFactor ?? 1
  const setSize = vi.fn(async () => {})
  const setPosition = vi.fn(async () => {})
  const center = vi.fn(async () => {})
  const win = {
    isVisible: vi.fn(async () => options.visible ?? true),
    isMinimized: vi.fn(async () => options.minimized ?? false),
    isMaximized: vi.fn(async () => options.maximized ?? false),
    isFullscreen: vi.fn(async () => options.fullscreen ?? false),
    scaleFactor: vi.fn(async () => scale),
    innerSize: vi.fn(async () => ({
      width: options.width * scale,
      height: options.height * scale,
      toLogical: (sf: number) => ({ width: (options.width * scale) / sf, height: (options.height * scale) / sf }),
    })),
    outerPosition: vi.fn(async () => ({
      x: options.x * scale,
      y: options.y * scale,
      toLogical: (sf: number) => ({ x: (options.x * scale) / sf, y: (options.y * scale) / sf }),
    })),
    setSize,
    setPosition,
    center,
  }
  return { win: win as unknown as Window, setSize, setPosition, center }
}

beforeEach(() => {
  window.localStorage.clear()
  hoisted.monitors = [makeMonitor(0, 0, 1920, 1040)]
})

describe('chat window geometry and maximized state persistence', () => {
  it('preserves normal bounds and marks maximized=true when snapshotting a maximized window', async () => {
    rememberChatGeometry({ width: 1200, height: 760, x: 120, y: 80 })

    const { win } = makeFakeWindow({
      maximized: true,
      width: 1920,
      height: 1040,
      x: -8,
      y: -8,
    })
    const snapshot = await snapshotChatWindowGeometry(win)
    expect(snapshot).toEqual({
      width: 1200,
      height: 760,
      x: 120,
      y: 80,
      maximized: true,
    })

    rememberChatGeometry(snapshot!)
    expect(getRememberedChatGeometry()).toEqual({
      width: 1200,
      height: 760,
      x: 120,
      y: 80,
      maximized: true,
    })
  })

  it('restores normal bounds before returning maximized=true on reopen, and clears maximized once unmaximized', async () => {
    rememberChatGeometry({ width: 1200, height: 760, x: 120, y: 80, maximized: true })

    const reopened = makeFakeWindow({ maximized: false, width: 1280, height: 800, x: 0, y: 0 })
    const result = await restoreChatWindowGeometry(reopened.win)
    expect(result).toEqual({ maximized: true })
    expect(reopened.setSize).toHaveBeenCalledWith(expect.objectContaining({ width: 1200, height: 760 }))
    expect(reopened.setPosition).toHaveBeenCalledWith(expect.objectContaining({ x: 120, y: 80 }))

    const unmaximized = makeFakeWindow({ maximized: false, width: 1100, height: 700, x: 150, y: 90 })
    const snapshot = await snapshotChatWindowGeometry(unmaximized.win)
    expect(snapshot).toEqual({ width: 1100, height: 700, x: 150, y: 90 })
    rememberChatGeometry(snapshot!)

    const reopenedNormal = makeFakeWindow({ maximized: false, width: 1280, height: 800, x: 0, y: 0 })
    expect(await restoreChatWindowGeometry(reopenedNormal.win)).toEqual({ maximized: false })
  })

  it('anchors maximized restore bounds to the secondary monitor when maximized on another display', async () => {
    hoisted.monitors = [
      makeMonitor(0, 0, 1920, 1040),
      makeMonitor(1920, 0, 1920, 1040),
    ]
    rememberChatGeometry({ width: 1200, height: 760, x: 100, y: 80 })

    const { win } = makeFakeWindow({
      maximized: true,
      width: 1920,
      height: 1040,
      x: 1912,
      y: -8,
    })
    const snapshot = await snapshotChatWindowGeometry(win)
    expect(snapshot).toEqual({
      width: 1200,
      height: 760,
      x: 2280,
      y: 140,
      maximized: true,
    })
  })

  it('heals legacy work-area-sized bounds polluted by old versions when maximized', async () => {
    rememberChatGeometry({ width: 1920, height: 1040, x: 0, y: 0 })

    const { win } = makeFakeWindow({
      maximized: true,
      width: 1920,
      height: 1040,
      x: -8,
      y: -8,
    })
    const snapshot = await snapshotChatWindowGeometry(win)
    expect(snapshot).toEqual({
      width: CHAT_DEFAULT_SIZE.width,
      height: CHAT_DEFAULT_SIZE.height,
      x: 320,
      y: 120,
      maximized: true,
    })
  })

  it('centers normal bounds while keeping maximized=true when the previous monitor was unplugged', async () => {
    rememberChatGeometry({ width: 1200, height: 760, x: 2400, y: 120, maximized: true })

    const reopened = makeFakeWindow({ maximized: false, width: 1280, height: 800, x: 0, y: 0 })
    const result = await restoreChatWindowGeometry(reopened.win)
    expect(result).toEqual({ maximized: true })
    expect(reopened.setSize).toHaveBeenCalledWith(expect.objectContaining(CHAT_DEFAULT_SIZE))
    expect(reopened.center).toHaveBeenCalledOnce()
    expect(reopened.setPosition).not.toHaveBeenCalled()
  })

  it('matches the secondary monitor in physical space under mixed-DPI multi-monitor setups', async () => {
    // Primary 3840x2120 @ 100% (logical x: 0..3840) + Right secondary 1920x1040 @ 150%
    // (physical x: 3840..5760, whose divided logical x 2560..3840 overlaps primary 0..3840).
    hoisted.monitors = [
      makePhysicalMonitor(0, 0, 3840, 2120, 1),
      makePhysicalMonitor(3840, 0, 1920, 1040, 1.5),
    ]
    rememberChatGeometry({ width: 1000, height: 600, x: 100, y: 80 })

    const setSize = vi.fn(async () => {})
    const setPosition = vi.fn(async () => {})
    const center = vi.fn(async () => {})
    const win = {
      isVisible: vi.fn(async () => true),
      isMinimized: vi.fn(async () => false),
      isMaximized: vi.fn(async () => true),
      isFullscreen: vi.fn(async () => false),
      scaleFactor: vi.fn(async () => 1.5),
      innerSize: vi.fn(async () => ({
        width: 1920,
        height: 1040,
        toLogical: (sf: number) => ({ width: 1920 / sf, height: 1040 / sf }),
      })),
      outerPosition: vi.fn(async () => ({
        x: 3832,
        y: -8,
        toLogical: (sf: number) => ({ x: 3832 / sf, y: -8 / sf }),
      })),
      setSize,
      setPosition,
      center,
    } as unknown as Window

    const snapshot = await snapshotChatWindowGeometry(win)
    expect(snapshot).toEqual({
      width: 1000,
      height: 600,
      x: 2700,
      y: 47,
      maximized: true,
    })
  })

  it('does not reset user-chosen large normal bounds once maximized flag is already tracked', async () => {
    rememberChatGeometry({ width: 1910, height: 1030, x: 4, y: 4, maximized: true })

    const { win } = makeFakeWindow({
      maximized: true,
      width: 1920,
      height: 1040,
      x: -8,
      y: -8,
    })
    const snapshot = await snapshotChatWindowGeometry(win)
    expect(snapshot).toEqual({
      width: 1910,
      height: 1030,
      x: 4,
      y: 4,
      maximized: true,
    })
  })

  it('skips snapshotting hidden, minimized, or fullscreen windows', async () => {
    const hidden = makeFakeWindow({ visible: false, maximized: false, width: 1280, height: 800, x: 0, y: 0 })
    expect(await snapshotChatWindowGeometry(hidden.win)).toBeNull()

    const minimized = makeFakeWindow({ minimized: true, maximized: false, width: 1280, height: 800, x: 0, y: 0 })
    expect(await snapshotChatWindowGeometry(minimized.win)).toBeNull()

    const fullscreen = makeFakeWindow({ fullscreen: true, maximized: false, width: 1920, height: 1080, x: 0, y: 0 })
    expect(await snapshotChatWindowGeometry(fullscreen.win)).toBeNull()
  })

  it('treats a visible maximized window as visible placement', async () => {
    const { win } = makeFakeWindow({
      visible: true,
      minimized: false,
      maximized: true,
      width: 1920,
      height: 1040,
      x: -8,
      y: -8,
    })
    expect(await isChatWindowPlacementVisible(win)).toBe(true)
  })
})
