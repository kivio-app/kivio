import { ConversationPreview } from '../ConversationPreview'
import { SidebarDisclosure } from '../SidebarDisclosure'
import { useConversationPreview } from '../useConversationPreview'
import { displayConversationTitle, FORK_TITLE_SUFFIX } from '../conversationTitle'
import { orderForkedGroupConversations, type ForkConversationGroup } from '../forkTree'
import { editorIntent } from '../composer/editorIntent'
import { useMemo, type ReactNode } from 'react'
import { useBotReturns } from '../bots/useBotReturns'
import { ChevronRight, GitFork, Layers, Pin } from 'lucide-react'
import { FolderIcon as Folder } from '../../components/FileIcon'
import { ProjectIcon } from '../ProjectIcon'
import { AgentIcon } from '../../components/AgentIcon'
import { DeviceColorDot, DeviceEmblem } from '../../components/DeviceGlyph'
import { i18n, type I18n, type Lang } from '../../components/i18n'
import { scopedEntityKey, useEnvironmentRuntimeSnapshot } from '../../environment-runtime/public/index'
import { SidebarCatalogContext, SidebarDisclosureContext, useSidebarCatalog, useSidebarDisclosure, useSidebarDisclosures } from './useSidebarDevices'
import type { DeviceThread } from './useSidebarDevices'
import type { DeviceDirectory } from './DeviceWorkbenchData'
import type { DeviceWorkbenchTarget } from './DeviceWorkbench'

const FORK_CHILD_PREVIEW_LIMIT = 5

export type NavigateDevice = (target: DeviceWorkbenchTarget) => void

export function SidebarDeviceProvider({ enabled, children }: { enabled: boolean; children: ReactNode }) {
  const directory = useSidebarCatalog(enabled)
  useBotReturns(enabled && directory.hosts.length > 1, directory.catalog)
  const disclosures = useSidebarDisclosures()
  return <SidebarCatalogContext.Provider value={directory}>
    <SidebarDisclosureContext.Provider value={disclosures}>{children}</SidebarDisclosureContext.Provider>
  </SidebarCatalogContext.Provider>
}

export function SidebarDeviceGlyph({ host, className = 'ml-auto' }: {
  host: { environmentId?: string; label: string; online?: boolean }
  className?: string
}) {
  const snapshot = useEnvironmentRuntimeSnapshot()
  const allIds = snapshot.entries.filter(e => e.enabled).map(e => e.target.environmentId)
  return (
    <DeviceEmblem
      environmentId={host.environmentId || host.label}
      allIds={allIds}
      label={host.label}
      online={host.online ?? true}
      size={18}
      showTooltip
      tooltipSide="right"
      focusable={false}
      className={className}
    />
  )
}

function deviceWaitLabel(kind: 'approval' | 'consent' | 'input' | null | undefined, t: I18n): string | undefined {
  if (!kind) return undefined
  return kind === 'approval'
    ? t.chatWaitingApproval
    : kind === 'consent'
      ? t.chatWaitingConsent
      : t.chatWaitingInput
}

export function DeviceThreadLink({
  row, navigate, lang, nested, cardLayout, active = false, groupPinned = false,
  forkCount = 0, forksExpanded = false, onToggleForkExpanded,
}: {
  cardLayout?: boolean
  row: DeviceThread; navigate: NavigateDevice; lang: Lang; nested?: boolean; active?: boolean; groupPinned?: boolean
  forkCount?: number; forksExpanded?: boolean; onToggleForkExpanded?: () => void
}) {
  const { host, thread } = row
  const t = i18n[lang]
  const waitLabel = deviceWaitLabel(thread.waitKind, t)
  const isWaiting = Boolean(waitLabel)
  const isRunning = !isWaiting && thread.status === 'running'
  const isFailed = !isWaiting && !isRunning && thread.status === 'failed'
  const runMark = isFailed ? 'failed' : (!isWaiting && !isRunning && !active && thread.unread ? 'unread' : undefined)
  const hover = useConversationPreview()
  const intent = host.ready ? editorIntent(host.environmentId) : undefined
  const isFork = Boolean(row.forkedFrom?.conversationId)
  const listedTitle = displayConversationTitle(thread.title, thread.preview)
  const strippedTitle =
    isFork && listedTitle.endsWith(FORK_TITLE_SUFFIX)
      ? listedTitle.slice(0, -FORK_TITLE_SUFFIX.length)
      : listedTitle
  const visibleTitle = strippedTitle || t.chatLibUntitled
  const rowLayout = cardLayout ? 'gap-1.5 pr-2' : 'h-8'
  const buttonLayout = cardLayout ? 'gap-1.5 py-2 pl-[26px]' : 'h-full pl-[26px] pr-1'
  const project = (cardLayout || hover.anchor)
    ? (thread.projectId
      ? host.snapshot?.projects.find(item => item.id === thread.projectId)
      : thread.folder
        ? host.snapshot?.projects.find(item => item.name === thread.folder)
        : null)
    : null
  const set = (cardLayout || hover.anchor) && thread.setId ? host.snapshot?.sets.find(item => item.id === thread.setId) : null
  const showInlinePin = Boolean(row.pinned && !groupPinned)
  const hasTrailingMeta = Boolean(!cardLayout && (waitLabel || showInlinePin || thread.externalAgentId))
  return (
    <div className={`kv-conv-row relative flex w-full min-w-0 items-center ${rowLayout}${active ? ' is-active' : ''}`}>
      <button
        type="button"
        aria-disabled={!host.ready || undefined}
        aria-describedby={hover.trigger['aria-describedby']}
        onPointerEnter={(event) => {
          intent?.onPointerEnter(event)
          hover.trigger.onPointerEnter(event)
        }}
        onPointerLeave={(event) => {
          intent?.onPointerLeave(event)
          hover.trigger.onPointerLeave()
        }}
        onPointerDown={hover.trigger.onPointerDown}
        onFocus={(event) => {
          intent?.onFocus(event)
          hover.trigger.onFocus(event)
        }}
        onBlur={(event) => {
          intent?.onBlur(event)
          hover.trigger.onBlur()
        }}
        onKeyDown={hover.trigger.onKeyDown}
        aria-description={[waitLabel, !cardLayout && !nested && host.label].filter(Boolean).join(' · ') || undefined}
        aria-current={active ? 'page' : undefined}
        className={`flex min-w-0 flex-1 items-center text-left text-[13px] leading-5 ${buttonLayout}${active ? ' is-active' : ''}${!host.ready ? ' cursor-default opacity-50' : ''}`}
        onClick={() => {
          if (!host.ready) return
          navigate({ kind: 'conversation', environmentId: host.environmentId, id: thread.id })
        }}
      >
        <span aria-hidden="true" className={`pointer-events-none absolute left-1.5 flex h-5 w-[18px] items-center justify-center ${cardLayout ? 'top-2' : 'top-1/2 -translate-y-1/2'}`}>
          <span
            className="kv-run-mark"
            data-running={isRunning ? '' : undefined}
            data-waiting={isWaiting ? '' : undefined}
            data-mark={runMark}
          >
            {isRunning && (
              <span className="kv-run-mark-ring" aria-hidden="true">
                <i /><i /><i /><i /><i /><i /><i /><i /><i />
              </span>
            )}
            {isWaiting && (
              <span className="kv-wait-mark" aria-hidden="true">
                <span className="kv-wait-halo" />
                <span className="kv-wait-core" />
              </span>
            )}
          </span>
        </span>
        <span className="min-w-0 flex-1">
          <span className="flex min-w-0 items-center gap-1">
            <span className={nested ? 'block min-w-0 flex-1 truncate' : 'kv-conv-title-window block min-w-0 flex-1 overflow-hidden whitespace-nowrap pr-2.5'}>
              {visibleTitle}
            </span>
            {isFork && !nested && (
              <span
                className="flex shrink-0 text-neutral-400 dark:text-neutral-500"
                title={t.chatForkedFromOther}
              >
                <GitFork size={12} strokeWidth={1.9} aria-hidden="true" />
              </span>
            )}
          </span>
          {cardLayout && <span className="mt-0.5 flex h-5 items-center gap-1.5 text-[11px] text-neutral-500">
            {set ? <Layers size={14} className="shrink-0" style={{ color: set.color ?? undefined }} />
              : project && <ProjectIcon name={project.name} color={project.color} />}
            <span className="min-w-0 flex-1 truncate">{set ? t.chatSetPrefix + ' · ' + set.name : project?.name}</span>
            {waitLabel && <span className="kv-conv-wait-pill">{waitLabel}</span>}
            {thread.externalAgentId && <AgentIcon id={thread.externalAgentId} size={14} />}
          </span>}
        </span>
        {hover.anchor && <ConversationPreview anchor={hover.anchor} lang={lang}
          title={visibleTitle} updatedAt={row.updated_at}
          summary={thread.preview} device={host} backgroundDevice project={set?.name || project?.name}
          agentId={thread.externalAgentId ?? undefined}
          fork={row.forkedFrom?.title ?? undefined}
          model={thread.externalAgentId || thread.model} waiting={thread.waitKind ?? undefined}
          running={isRunning} failed={isFailed} preparing={thread.status === 'preparing'}
          unread={thread.unread && !active}
          detail={forkCount ? t.chatBranchCount.replace('{count}', String(forkCount)) : undefined}
        />}
      </button>
      {hasTrailingMeta && (
        <span className="pointer-events-none mr-1 flex h-[22px] shrink-0 items-center gap-1.5 pr-0.5 text-neutral-400 dark:text-neutral-500">
          {waitLabel && <span className="kv-conv-wait-pill">{waitLabel}</span>}
          {showInlinePin && <Pin size={12} strokeWidth={2} className="shrink-0" aria-hidden="true" />}
          {thread.externalAgentId && (
            <span className="kv-conv-cli-icon flex shrink-0">
              <AgentIcon id={thread.externalAgentId} size={14} />
            </span>
          )}
        </span>
      )}
      {forkCount > 0 && onToggleForkExpanded && (
        <button
          type="button"
          data-no-drag
          onClick={(e) => {
            e.stopPropagation()
            onToggleForkExpanded()
          }}
          aria-label={forksExpanded ? t.chatCollapseBranches : t.chatExpandBranches}
          aria-expanded={forksExpanded}
          title={t.chatBranchCount.replace('{count}', String(forkCount))}
          className={`mr-0.5 flex h-5 shrink-0 items-center gap-0.5 rounded px-1 text-[11px] font-medium tabular-nums text-neutral-400 transition-colors hover:bg-neutral-900/[0.06] hover:text-neutral-700 dark:text-neutral-500 dark:hover:text-neutral-200 ${
            cardLayout ? 'mt-2 self-start' : ''
          }`}
        >
          {!forksExpanded && <span>{forkCount}</span>}
          <ChevronRight
            size={12}
            strokeWidth={2}
            className={`transition-transform duration-[var(--kv-dur-fast)] ${
              forksExpanded ? 'rotate-90' : ''
            }`}
          />
        </button>
      )}
      {!nested && cardLayout && <SidebarDeviceGlyph host={host} className="mt-2 self-start" />}
    </div>
  )
}

export function DeviceThreadForkGroup({
  group, navigate, lang, nested, cardLayout, groupPinned = false,
  activeConversationId, activeEnvironmentId,
  expandedForkParents, showAllForkParents, onToggleForkExpanded, onToggleShowAllForks,
}: {
  group: ForkConversationGroup<DeviceThread>
  navigate: NavigateDevice
  lang: Lang
  nested?: boolean
  cardLayout?: boolean
  groupPinned?: boolean
  activeConversationId?: string
  activeEnvironmentId?: string
  expandedForkParents: ReadonlySet<string>
  showAllForkParents: ReadonlySet<string>
  onToggleForkExpanded: (key: string) => void
  onToggleShowAllForks: (key: string) => void
}) {
  const { root, children } = group
  const t = i18n[lang]
  const forksExpanded = children.length > 0 && expandedForkParents.has(root.key)
  const showAllChildren = showAllForkParents.has(root.key)
  const visibleChildren = showAllChildren ? children : children.slice(0, FORK_CHILD_PREVIEW_LIMIT)
  const isOwnerActive = Boolean(activeConversationId && root.host.environmentId === activeEnvironmentId)
  const rootActive = isOwnerActive && (
    root.id === activeConversationId
    || (!forksExpanded && children.some(child => child.id === activeConversationId))
  )
  return (
    <div className="min-w-0">
      <DeviceThreadLink
        row={root}
        nested={nested}
        cardLayout={cardLayout}
        groupPinned={groupPinned}
        lang={lang}
        navigate={navigate}
        active={rootActive}
        forkCount={children.length}
        forksExpanded={forksExpanded}
        onToggleForkExpanded={children.length > 0 ? () => onToggleForkExpanded(root.key) : undefined}
      />
      {children.length > 0 && (
        <div
          className={`kv-fork-collapse${forksExpanded ? ' is-open' : ''}`}
          aria-hidden={!forksExpanded || undefined}
          {...(forksExpanded ? {} : { inert: '' })}
        >
          <div className="kv-fork-collapse-clip">
            <div className="kv-fork-collapse-body ml-[15px] mt-0.5 space-y-0.5 border-l border-[color-mix(in_srgb,var(--text)_10%,transparent)] pl-1.5">
              {visibleChildren.map((child) => (
                <DeviceThreadLink
                  key={child.key}
                  row={child}
                  nested
                  lang={lang}
                  navigate={navigate}
                  active={Boolean(isOwnerActive && child.id === activeConversationId)}
                />
              ))}
              {children.length > FORK_CHILD_PREVIEW_LIMIT && (
                <button
                  type="button"
                  data-no-drag
                  onClick={() => onToggleShowAllForks(root.key)}
                  className="ml-2 mt-0.5 rounded-md px-1.5 py-0.5 text-left text-[11.5px] font-medium text-neutral-400 transition-colors hover:bg-[var(--theme-surface-hover)] hover:text-neutral-600 dark:text-neutral-500 dark:hover:text-neutral-300"
                >
                  {showAllChildren
                    ? t.chatShowLessBranches
                    : t.chatShowAllBranches.replace('{count}', String(children.length))}
                </button>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

export function DeviceGroups({
  host, kind, threads, previewLimit, navigate, lang, collapsed, onToggle, showAll, onToggleAll,
  activeConversationId, activeEnvironmentId,
}: {
  host: DeviceDirectory
  kind: 'project' | 'set'
  threads: DeviceThread[]
  previewLimit: number
  navigate: NavigateDevice
  lang: Lang
  collapsed: ReadonlySet<string>
  onToggle: (key: string) => void
  showAll: ReadonlySet<string>
  onToggleAll: (key: string) => void
  activeConversationId?: string
  activeEnvironmentId?: string
}) {
  const { snapshot, environmentId } = host
  const runtimeSnapshot = useEnvironmentRuntimeSnapshot()
  const enabledIds = useMemo(
    () => runtimeSnapshot.entries.filter(e => e.enabled).map(e => e.target.environmentId),
    [runtimeSnapshot.entries],
  )
  const [expandedForkParents, setExpandedForkParents] = useSidebarDisclosure('forkParents')
  const [showAllForkParents, setShowAllForkParents] = useSidebarDisclosure('allForkParents')
  const toggleForkExpanded = (key: string) => {
    setExpandedForkParents(prev => {
      const next = new Set(prev)
      if (!next.delete(key)) next.add(key)
      return next
    })
  }
  const toggleShowAllForks = (key: string) => {
    setShowAllForkParents(prev => {
      const next = new Set(prev)
      if (!next.delete(key)) next.add(key)
      return next
    })
  }
  const grouped = useMemo(() => {
    const groups = new Map<string, DeviceThread[]>()
    const projectByName = kind === 'project' && snapshot
      ? new Map(snapshot.projects.filter(p => p.archivedAt == null).map(p => [p.name, p.id]))
      : null
    for (const row of threads) {
      if (row.host !== host) continue
      const id = kind === 'project'
        ? (row.thread.projectId ?? (row.thread.folder ? projectByName?.get(row.thread.folder) : undefined))
        : row.thread.setId
      if (!id) continue
      const entries = groups.get(id)
      if (entries) entries.push(row)
      else groups.set(id, [row])
    }
    const ordered = new Map<string, ForkConversationGroup<DeviceThread>[]>()
    for (const [id, entries] of groups) {
      const pins = host.conversationPins?.[id]
      ordered.set(id, orderForkedGroupConversations(entries, Array.isArray(pins) ? pins : []))
    }
    return ordered
  }, [host, kind, snapshot, threads])
  if (!snapshot) return null
  const rows = kind === 'project' ? snapshot.projects.filter(p => p.archivedAt == null)
    : snapshot.sets
  return rows.map(item => {
    const key = scopedEntityKey(environmentId, kind + ':' + item.id)
    const children = grouped.get(item.id) ?? []
    const visible = showAll.has(key) ? children : children.slice(0, previewLimit)
    const expanded = !collapsed.has(key)
    const target = { environmentId, kind, id: item.id }
    const itemColor = 'color' in item ? item.color : undefined
    const folderGlyph = (
      <span className="relative inline-flex shrink-0 items-center justify-center">
        {kind === 'project'
          ? <Folder open={expanded} size={15} className="shrink-0 text-neutral-500" />
          : (
            <Layers
              size={15}
              strokeWidth={1.75}
              className={`shrink-0 ${itemColor ? '' : 'text-neutral-500'}`}
              style={itemColor ? { color: itemColor } : undefined}
            />
          )}
        <DeviceColorDot
          environmentId={environmentId}
          allIds={enabledIds}
          label={host.label}
          online={host.online}
        />
      </span>
    )
    const setChevron = kind === 'set' ? (
      <ChevronRight
        size={13}
        strokeWidth={2}
        className={`shrink-0 text-neutral-400 transition-transform dark:text-neutral-500 ${expanded ? 'rotate-90' : ''}`}
      />
    ) : null
    return (
      <div key={key} className="min-w-0">
        <div className="kv-sidebar-group-row kv-folder-row flex min-w-0 items-center">
          {children.length > 0 && (
            <button
              type="button"
              className={`inline-flex h-full shrink-0 items-center justify-end gap-1.5 text-[var(--text-muted)] ${kind === 'set' ? 'pl-2' : 'w-[23px]'} ${!host.ready ? 'opacity-50' : ''}`}
              aria-expanded={expanded}
              aria-label={(expanded ? i18n[lang].chatCollapseNamed : i18n[lang].chatExpandNamed).replace('{name}', item.name)}
              onClick={() => onToggle(key)}
            >
              {setChevron}
              {folderGlyph}
            </button>
          )}
          <button type="button" disabled={!host.ready} {...editorIntent(environmentId)}
            className={`flex h-full min-w-0 flex-1 items-center gap-1.5 pr-2 text-left text-[13px] font-medium text-neutral-600 disabled:opacity-50 ${children.length ? 'pl-1.5' : 'pl-2'}`}
            title={host.label} aria-label={`${item.name} · ${host.label}`}
            onClick={() => navigate(target)}>
            {!children.length && (
              <>
                {setChevron}
                {folderGlyph}
              </>
            )}
            <span className="min-w-0 truncate">{item.name}</span>
          </button>
        </div>
        <SidebarDisclosure open={expanded}>
          {visible.length > 0 && (
            <div className="py-0.5">
              {visible.map(group => (
                <DeviceThreadForkGroup
                  key={group.root.key}
                  group={group}
                  nested
                  lang={lang}
                  navigate={navigate}
                  activeConversationId={activeConversationId}
                  activeEnvironmentId={activeEnvironmentId}
                  expandedForkParents={expandedForkParents}
                  showAllForkParents={showAllForkParents}
                  onToggleForkExpanded={toggleForkExpanded}
                  onToggleShowAllForks={toggleShowAllForks}
                />
              ))}
            </div>
          )}
          {children.length > previewLimit && (
            <button type="button" className="kv-side-option ml-5 rounded-md px-1.5 py-0.5 text-left text-[13px] font-medium text-neutral-400 hover:text-neutral-600 dark:text-neutral-500"
              onClick={() => onToggleAll(key)}>
              {showAll.has(key) ? i18n[lang].chatShowLess : i18n[lang].chatShowMore}
            </button>
          )}
        </SidebarDisclosure>
      </div>
    )
  })
}
