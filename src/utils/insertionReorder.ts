import { useEffect, useRef, useState } from 'react'

/**
 * 插入线式拖拽重排：
 * - **源行原地保留**（变淡作占位，不位移，所以列表不会塌一个洞）；
 * - 一张跟着指针走的浮起小卡片表示"你正在搬的是这个"；
 * - 目标位置画一条插入线。
 *
 * 没有拖动把手：**按住行本身**移动达到起拖阈值才进入拖拽，否则算普通点击
 * （所以 pointerdown 时不能 preventDefault，会连点击和聚焦一起废掉）。真的拖过之后
 * 吞掉紧随其后的那次 click，否则放手瞬间会顺手把这一行选中。
 * 行上带 `data-no-drag` 的控件（菜单、新建等）不触发拖拽。
 *
 * 与 `usePointerReorder`（供应商列表那套：其余行上下让位、要求等高）是两条路，别合并：
 * 这套按每行真实位置做命中判定，**不要求行高相等**，可展开的分组行、高度不齐的对话行
 * 都能直接用，也不需要「拖拽时先全折叠」那种 hack。
 *
 * 位置一律用 `offsetTop`/`offsetHeight`（相对滚动内容，不随滚动变化），
 * 不用 `getBoundingClientRect`（视口坐标，边缘自动滚动时会整批失效）。
 */
export type InsertionReorderOptions = {
  /** 滚动容器；也是行位置的参照系，需要 `position: relative`。 */
  listRef: React.RefObject<HTMLElement | null>
  /** 行元素选择器，行上须带 `data-reorder-id`。 */
  rowSelector: string
  /** 设置后，起拖只看纵向位移（CSS px）。 */
  verticalDragThreshold?: number
  /**
   * 可选：允许跨分组拖放时，匹配目标分组容器的选择器（容器上须带 `data-drop-group`）。
   * 未传时保持严格同作用域隔离，只在本 `[data-reorder-scope]` 内重排。
   */
  dropGroupSelector?: string
  /**
   * 放手时回调，`toIndex` 是移除拖动项之后的最终下标。原地不动时不触发。
   * `scopeId` 是最近的 `[data-reorder-scope]` 祖先的值（没有则为空串）——
   * 侧栏靠它区分「拖的是哪个集/项目里的对话」，否则多个分组同时展开时行会互串。
   */
  onDrop: (id: string, toIndex: number, scopeId: string) => void
  /**
   * 跨分组放手时回调（仅配置了 `dropGroupSelector` 且落点在另一个分组时触发）。
   * 若落点在目标分组已展开的行列表内，`toIndex` 为目标插入下标；落在标题行、
   * 空分组或折叠分组上时 `toIndex` 为 `undefined`。
   */
  onDropToGroup?: (id: string, targetGroupId: string, fromScopeId: string, toIndex?: number) => void
}

type Row = { id: string; top: number; height: number }
type DropGroup = { id: string; top: number; height: number; rows: Row[]; listTop: number | null }
type DropTarget =
  | { kind: 'same'; slot: number }
  | { kind: 'group'; groupId: string; slot: number | null }

const DRAG_THRESHOLD = 5
const HORIZONTAL_CANCEL_MARGIN = 24

function slotForRows(rows: readonly Row[], y: number): number {
  for (let i = 0; i < rows.length; i += 1) {
    if (y < rows[i].top + rows[i].height / 2) return i
  }
  return rows.length
}

function lineTopForSlot(rows: readonly Row[], slot: number): number | null {
  if (rows.length === 0) return null
  if (slot <= 0) return rows[0].top
  const prev = rows[Math.min(slot, rows.length) - 1]
  return prev.top + prev.height
}

export function useInsertionReorder({
  listRef,
  rowSelector,
  verticalDragThreshold,
  dropGroupSelector,
  onDrop,
  onDropToGroup,
}: InsertionReorderOptions) {
  const [draggingId, setDraggingId] = useState<string | null>(null)
  /** 当前落点：同组插入位或跨组目标，null = 无落点。 */
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null)
  /** 浮起卡片的视口坐标。 */
  const [ghostPos, setGhostPos] = useState<{ x: number; y: number } | null>(null)
  const rowsRef = useRef<Row[]>([])
  const groupsRef = useRef<DropGroup[]>([])

  useEffect(() => {
    if (!draggingId) return
    const prev = document.body.style.userSelect
    document.body.style.userSelect = 'none'
    return () => {
      document.body.style.userSelect = prev
    }
  }, [draggingId])

  /** 挂在行的 onPointerDown 上：先只是「预备」，越过阈值才真进入拖拽。 */
  const startDrag = (e: React.PointerEvent<HTMLElement>, id: string) => {
    if (e.button !== 0) return
    const target = e.target as HTMLElement
    if (target.closest('[data-no-drag]')) return
    const list = listRef.current
    if (!list) return

    const rowEl = target.closest(rowSelector) as HTMLElement | null
    const scopeEl = (target.closest('[data-reorder-scope]') as HTMLElement | null) ?? list
    const scopeId = scopeEl === list ? '' : (scopeEl.dataset.reorderScope ?? '')
    const sourceGroupEl = dropGroupSelector
      ? (target.closest(dropGroupSelector) as HTMLElement | null)
      : null
    const sourceGroupId = sourceGroupEl?.dataset.dropGroup ?? ''
    if (!rowEl) return

    const startY = e.clientY
    const startX = e.clientX
    let lastY = startY
    let lastX = startX
    let active = false
    let rows: Row[] = []
    let groups: DropGroup[] = []
    let sourceGroupIndex = -1
    let fromIndex = -1
    let raf = 0

    /** 指针在滚动内容里的 y。 */
    const contentY = () => lastY - list.getBoundingClientRect().top + list.scrollTop

    const resolveTarget = (y: number, x: number): DropTarget | null => {
      if (groups.length <= 1 || sourceGroupIndex < 0) {
        return { kind: 'same', slot: slotForRows(rows, y) }
      }
      const listRect = list.getBoundingClientRect()
      if (
        listRect.width > 0
        && (x < listRect.left - HORIZONTAL_CANCEL_MARGIN || x > listRect.right + HORIZONTAL_CANCEL_MARGIN)
      ) {
        return null
      }
      for (const group of groups) {
        if (group.id === sourceGroupId) continue
        if (y >= group.top && y <= group.top + group.height) {
          const slot = group.rows.length > 0 && group.listTop !== null && y >= group.listTop
            ? slotForRows(group.rows, y)
            : null
          return { kind: 'group', groupId: group.id, slot }
        }
      }
      const sourceGroup = groups[sourceGroupIndex]
      if (y >= sourceGroup.top && y <= sourceGroup.top + sourceGroup.height) {
        return { kind: 'same', slot: slotForRows(rows, y) }
      }
      if (sourceGroupIndex === 0 && y < sourceGroup.top) {
        return { kind: 'same', slot: 0 }
      }
      if (sourceGroupIndex === groups.length - 1 && y > sourceGroup.top + sourceGroup.height) {
        return { kind: 'same', slot: rows.length }
      }
      for (let i = 0; i < groups.length - 1; i += 1) {
        const upper = groups[i]
        const lower = groups[i + 1]
        const gapTop = upper.top + upper.height
        if (y > gapTop && y < lower.top) {
          if (i === sourceGroupIndex || i + 1 === sourceGroupIndex) {
            return { kind: 'same', slot: slotForRows(rows, y) }
          }
          const nearer = y - gapTop <= lower.top - y ? upper : lower
          return { kind: 'group', groupId: nearer.id, slot: null }
        }
      }
      return null
    }

    const update = () => {
      setGhostPos({ x: lastX, y: lastY })
      setDropTarget(resolveTarget(contentY(), lastX))
    }

    // 悬在上下边缘时持续滚动（指针不动也要滚，所以走 rAF）
    const autoScroll = () => {
      const rect = list.getBoundingClientRect()
      const zone = 24
      let delta = 0
      if (lastY < rect.top + zone) delta = -Math.min(10, Math.ceil((rect.top + zone - lastY) / 4))
      else if (lastY > rect.bottom - zone)
        delta = Math.min(10, Math.ceil((lastY - (rect.bottom - zone)) / 4))
      if (delta) {
        const before = list.scrollTop
        list.scrollTop += delta
        if (list.scrollTop !== before) update()
      }
      raf = requestAnimationFrame(autoScroll)
    }

    const snapshotRows = (container: HTMLElement): Row[] =>
      Array.from(container.querySelectorAll<HTMLElement>(rowSelector)).map((el) => ({
        id: el.dataset.reorderId ?? '',
        top: el.offsetTop,
        height: el.offsetHeight,
      }))

    const begin = () => {
      // 拖拽期间没有任何行改变布局（源行只变淡、不位移），所以开局快照一次就够。
      rows = snapshotRows(scopeEl)
      fromIndex = rows.findIndex((row) => row.id === id)
      if (rows.length === 0 || fromIndex < 0) return false
      if (dropGroupSelector && sourceGroupId) {
        groups = Array.from(list.querySelectorAll<HTMLElement>(dropGroupSelector))
          .map((el) => {
            const groupId = el.dataset.dropGroup ?? ''
            const groupRows = snapshotRows(el)
            return {
              id: groupId,
              top: el.offsetTop,
              height: el.offsetHeight,
              rows: groupRows,
              listTop: groupRows.length > 0 ? groupRows[0].top : null,
            }
          })
          .filter((group) => Boolean(group.id))
        sourceGroupIndex = groups.findIndex((group) => group.id === sourceGroupId)
      } else {
        groups = []
        sourceGroupIndex = -1
      }
      rowsRef.current = rows // 插入线的位置从这份快照算
      groupsRef.current = groups
      active = true
      setDraggingId(id)
      document.addEventListener('keydown', onKeyDown)
      update()
      raf = requestAnimationFrame(autoScroll)
      return true
    }

    const onMove = (ev: PointerEvent) => {
      lastY = ev.clientY
      lastX = ev.clientX
      if (!active) {
        const verticalDistance = Math.abs(lastY - startY)
        const distance = verticalDragThreshold === undefined
          ? Math.max(verticalDistance, Math.abs(lastX - startX))
          : verticalDistance
        if (distance < (verticalDragThreshold ?? DRAG_THRESHOLD)) return
        if (!begin()) {
          cleanup()
          return
        }
      }
      ev.preventDefault()
      update()
    }

    function onKeyDown(ev: KeyboardEvent) {
      if (ev.key !== 'Escape') return
      ev.preventDefault()
      cleanup()
      setDraggingId(null)
      setDropTarget(null)
      setGhostPos(null)
    }

    function cleanup() {
      cancelAnimationFrame(raf)
      document.removeEventListener('pointermove', onMove)
      document.removeEventListener('pointerup', onUp)
      document.removeEventListener('pointercancel', onUp)
      document.removeEventListener('keydown', onKeyDown)
    }

    function onUp() {
      const wasActive = active
      const finalTarget = wasActive ? resolveTarget(contentY(), lastX) : null
      cleanup()
      setDraggingId(null)
      setDropTarget(null)
      setGhostPos(null)
      if (!wasActive) return
      // 真拖过就不该顺手把这一行选中；跨元素松手时浏览器未必派发 click，
      // 下一宏任务自动摘除监听，避免吞掉用户下一次正常点击。
      const swallowClick = (ev: MouseEvent) => {
        ev.stopPropagation()
        ev.preventDefault()
      }
      document.addEventListener('click', swallowClick, { capture: true, once: true })
      window.setTimeout(() => {
        document.removeEventListener('click', swallowClick, { capture: true })
      }, 0)
      rowsRef.current = rows
      groupsRef.current = groups
      if (!finalTarget) return
      if (finalTarget.kind === 'group') {
        onDropToGroup?.(id, finalTarget.groupId, scopeId, finalTarget.slot ?? undefined)
        return
      }
      // 插入位是「移除前」的槽位；移除拖动项后，落在它后面的槽位要减一。
      const toIndex = finalTarget.slot > fromIndex ? finalTarget.slot - 1 : finalTarget.slot
      if (toIndex !== fromIndex) onDrop(id, toIndex, scopeId)
    }

    document.addEventListener('pointermove', onMove)
    document.addEventListener('pointerup', onUp)
    document.addEventListener('pointercancel', onUp)
  }

  /** 插入线的 top（相对滚动内容）；不在拖拽中或落在分组标题/折叠分组上时返回 null。 */
  const lineTop = (() => {
    if (!dropTarget || !draggingId) return null
    if (dropTarget.kind === 'same') {
      return lineTopForSlot(rowsRef.current, dropTarget.slot)
    }
    if (dropTarget.slot === null) return null
    const targetGroup = groupsRef.current.find((group) => group.id === dropTarget.groupId)
    return targetGroup ? lineTopForSlot(targetGroup.rows, dropTarget.slot) : null
  })()

  const dropGroupId = draggingId && dropTarget?.kind === 'group' ? dropTarget.groupId : null

  return { draggingId, lineTop, dropGroupId, ghostPos, startDrag }
}
