import fs from 'node:fs'
import path from 'node:path'
import { act, render } from '@testing-library/react'
import { memo, Profiler, useState, useSyncExternalStore } from 'react'
import ts from 'typescript'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { selectEnvironmentView } from '../api/environmentView'
import { ChatSidebarBinding, type WindowPanels } from './ChatSidebarBinding'
import type { ChatSidebarPaneProps } from './ChatSidebarPane'
import {
  clearComposerConversationsLocal,
  setComposerConversationsLocal,
  useComposerConversationsSnapshot,
} from './composer/composerConversationMentions'
import {
  clearComposerPluginsLocal,
  composerPluginScopeKey,
  setComposerPluginsLocal,
  setScopedComposerPlugins,
  useComposerPluginsSnapshot,
  type ComposerPluginItem,
} from './composer/composerPluginMentions'
import {
  useStabilizedWorkbenchSlices,
   useWorkbenchComposerSlice,
  useWorkbenchPaneSlice,
  useWorkbenchTimelineSlice,
  WorkbenchComposerContext,
  WorkbenchPaneContext,
  WorkbenchTimelineContext,
  type ConversationWorkbenchSlices,
} from './conversationWorkbenchStore'
import type { InputBarProps } from './InputBar'
import type { MarkdownHeadingOutlineItem } from './markdown/markdownHeadingOutline'
import type { MessageListProps } from './MessageList'
import { createNavigatorOverlayStore } from './messageNavigatorOverlayStore'
import { createSidebarProjectionStore } from './sidebarProjectionStore'

function makeBaseSlices(overrides?: {
  conversationId?: string
  sidebarCollapsed?: boolean
  messages?: MessageListProps['messages']
  disabled?: boolean
}): ConversationWorkbenchSlices {
  const conversationId = overrides?.conversationId ?? 'conv-1'
  const noop = () => {}
  const noopSend = () => false

  return {
    pane: {
      titlebarControls: null,
      usesNativeTitlebar: false,
      sidebarCollapsed: overrides?.sidebarCollapsed ?? false,
      titlebarRowClass: 'h-10',
      titlebarMacInsetClass: '',
      onToggleSidebar: noop,
      onNewConversation: noop,
      protocolVersionMismatch: false,
      showEmptyHero: false,
      externalAgentId: null,
      currentAssistantName: null,
      selectedProjectName: null,
      selectedSetName: null,
      draftOnlyComposer: false,
      usesExternalRuntime: false,
      hookWarning: null,
      currentConversationId: conversationId,
      currentConversation: { id: conversationId, title: '会话 1' },
      onDismissHookWarning: noop,
      importedHistoryStale: false,
      pendingSlot: null,
      lang: 'zh',
      imageViewerItem: null,
      imageViewerToolbarInTitlebar: false,
      imageViewerToolbarHost: null,
      onCloseImageViewer: noop,
      onRender: noop,
    },
    timeline: {
      messageListProps: {
        conversationId,
        messages: overrides?.messages ?? [],
        lang: 'zh',
      },
      queuedMessages: [],
      canInsertQueuedMessage: true,
      onInsertQueuedMessage: noop,
      onRemoveQueuedMessage: noop,
      onRestoreQueuedMessage: noop,
    },
    composer: {
      inputBarProps: {
        conversationId,
        onSend: noopSend,
        disabled: overrides?.disabled ?? false,
      } as InputBarProps,
      isMovedReadOnly: false,
    },
  }
}

describe('conversationWorkbenchStore & slice render isolation', () => {
  it('isolates pane, timeline, and composer re-renders while committing multi-slice switches atomically in one commit', () => {
    let paneRenders = 0
    let timelineRenders = 0
    let composerRenders = 0
    const commitSnapshots: Array<{ paneId: string | null; timelineId?: string | null; composerId?: string | null }> = []

    const PaneConsumer = memo(function PaneConsumer() {
      paneRenders += 1
      const slice = useWorkbenchPaneSlice()
      return <div data-testid="pane" data-id={slice.currentConversationId ?? ''} data-collapsed={String(slice.sidebarCollapsed)} />
    })

    const TimelineConsumer = memo(function TimelineConsumer() {
      timelineRenders += 1
      const slice = useWorkbenchTimelineSlice()
      return <div data-testid="timeline" data-id={slice.messageListProps.conversationId ?? ''} data-count={slice.messageListProps.messages.length} />
    })

    const ComposerConsumer = memo(function ComposerConsumer() {
      composerRenders += 1
      const slice = useWorkbenchComposerSlice()
      return (
        <div data-testid="composer" data-id={slice.inputBarProps.conversationId ?? ''} data-disabled={String(Boolean(slice.inputBarProps.disabled))}>
        </div>
      )
    })

    let setHarnessState!: (updater: (prev: ConversationWorkbenchSlices) => ConversationWorkbenchSlices) => void

    function Harness() {
      const [raw, setRaw] = useState(() => makeBaseSlices())
      setHarnessState = setRaw
      const stabilized = useStabilizedWorkbenchSlices(raw)
      return (
        <Profiler
          id="WorkbenchCommitProbe"
          onRender={() => {
            commitSnapshots.push({
              paneId: stabilized.pane.currentConversationId,
              timelineId: stabilized.timeline.messageListProps.conversationId,
              composerId: stabilized.composer.inputBarProps.conversationId,
            })
          }}
        >
          <WorkbenchPaneContext.Provider value={stabilized.pane}>
            <WorkbenchTimelineContext.Provider value={stabilized.timeline}>
              <WorkbenchComposerContext.Provider value={stabilized.composer}>
                <PaneConsumer />
                <TimelineConsumer />
                <ComposerConsumer />
              </WorkbenchComposerContext.Provider>
            </WorkbenchTimelineContext.Provider>
          </WorkbenchPaneContext.Provider>
        </Profiler>
      )
    }

    render(<Harness />)
    expect(paneRenders).toBe(1)
    expect(timelineRenders).toBe(1)
    expect(composerRenders).toBe(1)

    // 1. Fresh outer objects with shallow-identical fields re-render zero slice consumers.
    act(() => {
      setHarnessState((prev) => ({
        pane: { ...prev.pane },
        timeline: {
          ...prev.timeline,
          messageListProps: { ...prev.timeline.messageListProps },
        },
        composer: {
          ...prev.composer,
          inputBarProps: { ...prev.composer.inputBarProps },
        },
      }))
    })
    expect(paneRenders).toBe(1)
    expect(timelineRenders).toBe(1)
    expect(composerRenders).toBe(1)

    // 2. Updating composer state (e.g. inputBarProps.disabled) only re-renders ComposerConsumer.
    act(() => {
      setHarnessState((prev) => ({
        ...prev,
        composer: {
          ...prev.composer,
          inputBarProps: { ...prev.composer.inputBarProps, disabled: true },
        },
      }))
    })
    expect(paneRenders).toBe(1)
    expect(timelineRenders).toBe(1)
    expect(composerRenders).toBe(2)

    // 3. Updating timeline messages only re-renders TimelineConsumer.
    act(() => {
      setHarnessState((prev) => ({
        ...prev,
        timeline: {
          ...prev.timeline,
          messageListProps: {
            ...prev.timeline.messageListProps,
            messages: [{ id: 'm1', role: 'user', content: 'hello', timestamp: 1 }],
          },
        },
      }))
    })
    expect(paneRenders).toBe(1)
    expect(timelineRenders).toBe(2)
    expect(composerRenders).toBe(2)

    // 4. Updating pane layout only re-renders PaneConsumer.
    act(() => {
      setHarnessState((prev) => ({
        ...prev,
        pane: { ...prev.pane, sidebarCollapsed: true },
      }))
    })
    expect(paneRenders).toBe(2)
    expect(timelineRenders).toBe(2)
    expect(composerRenders).toBe(2)

    // 5. Switching conversations updates all 3 slices in a single atomic commit without 1-frame tearing.
    const commitsBeforeSwitch = commitSnapshots.length
    act(() => {
      setHarnessState(() =>
        makeBaseSlices({
          conversationId: 'conv-2',
          sidebarCollapsed: true,
          messages: [{ id: 'm2', role: 'assistant', content: 'world', timestamp: 2 }],
          disabled: false,
        }),
      )
    })
    expect(commitSnapshots.length).toBe(commitsBeforeSwitch + 1)
    expect(commitSnapshots.at(-1)).toEqual({
      paneId: 'conv-2',
      timelineId: 'conv-2',
      composerId: 'conv-2',
    })
  })
})

describe('SidebarProjectionStore & ChatSidebarBinding host decoupling', () => {
  it('absorbs conversation and run-state updates inside the sidebar store without calling setPanels on the outer window host', () => {
    const noop = () => {}
    const makeSidebarProps = (currentConversationId: string): ChatSidebarPaneProps =>
      ({
        onRender: noop,
        lang: 'zh',
        currentConversationId,
        generatingConversationIds: new Set<string>(),
      }) as unknown as ChatSidebarPaneProps

    const store = createSidebarProjectionStore(makeSidebarProps('conv-1'))
    const setPanels = vi.fn<(panels: WindowPanels) => void>()
    const showTab = vi.fn()

    const { rerender } = render(
      <ChatSidebarBinding
        setPanels={setPanels}
        hidden={false}
        drawerOpen={false}
        showTab={showTab}
        store={store}
      />,
    )
    expect(setPanels).toHaveBeenCalledTimes(1)
    expect(setPanels.mock.calls[0]?.[0].sidebar).not.toBeNull()

    function StoreReader() {
      const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot)
      return <span data-testid="active-conv">{snapshot.currentConversationId}</span>
    }

    const reader = render(<StoreReader />)
    expect(reader.getByTestId('active-conv')).toHaveTextContent('conv-1')

    const listener = vi.fn()
    const unsubscribe = store.subscribe(listener)

    // Shallow-equal snapshot update is ignored completely.
    act(() => {
      store.setSnapshot({ ...store.getSnapshot() })
    })
    expect(listener).not.toHaveBeenCalled()
    expect(setPanels).toHaveBeenCalledTimes(1)

    // Actual sidebar data update notifies sidebar subscribers directly without touching setPanels.
    act(() => {
      store.setSnapshot({ ...store.getSnapshot(), currentConversationId: 'conv-99' })
    })
    expect(listener).toHaveBeenCalledTimes(1)
    expect(reader.getByTestId('active-conv')).toHaveTextContent('conv-99')
    expect(setPanels).toHaveBeenCalledTimes(1)

    // Hiding the sidebar during onboarding updates the host slot immediately.
    rerender(
      <ChatSidebarBinding
        setPanels={setPanels}
        hidden={true}
        drawerOpen={false}
        showTab={showTab}
        store={store}
      />,
    )
    expect(setPanels).toHaveBeenCalledTimes(2)
    expect(setPanels.mock.calls[1]?.[0].sidebar).toBeNull()

    unsubscribe()
  })
})

describe('multi-device @plugin and @[conversation] snapshot isolation', () => {
  beforeEach(() => {
    selectEnvironmentView('', true)
    clearComposerPluginsLocal()
    clearComposerConversationsLocal()
  })

  afterEach(() => {
    selectEnvironmentView('', true)
    clearComposerPluginsLocal()
    clearComposerConversationsLocal()
  })

  it('never leaks cached @plugin or @[conversation] mention metadata across environment views', () => {
    const localPlugin: ComposerPluginItem = {
      id: 'local:gh',
      name: 'github-local',
      kind: 'plugin',
      status: 'connected',
      settingsTarget: 'plugins',
    }
    const remotePluginA: ComposerPluginItem = {
      id: 'remote-a:linear',
      name: 'linear-remote-a',
      kind: 'mcp',
      status: 'connected',
      settingsTarget: 'mcp',
    }
    const remotePluginB: ComposerPluginItem = {
      id: 'remote-b:jira',
      name: 'jira-remote-b',
      kind: 'mcp',
      status: 'connected',
      settingsTarget: 'mcp',
    }

    setComposerPluginsLocal([localPlugin], 'builtin')
    setComposerConversationsLocal([{ id: 'c-local', title: '本机会话', updatedAt: 10 }])

    function MentionProbe() {
      const plugins = useComposerPluginsSnapshot()
      const conversations = useComposerConversationsSnapshot()
      return (
        <div>
          <span data-testid="plugins">{plugins.map((p) => p.name).join(',')}</span>
          <span data-testid="convs">{conversations.map((c) => c.title).join(',')}</span>
        </div>
      )
    }

    const view = render(<MentionProbe />)
    expect(view.getByTestId('plugins')).toHaveTextContent('github-local')
    expect(view.getByTestId('convs')).toHaveTextContent('本机会话')

    // Switch to remote device A before InputBar refreshes activeScopeKey: must NOT leak localPlugin or local conversations.
    const sessionA = {}
    act(() => {
      selectEnvironmentView('env-remote-a', false, sessionA)
    })
    expect(view.getByTestId('plugins')).toHaveTextContent('')
    expect(view.getByTestId('convs')).toHaveTextContent('')

    // Populate remote device A's builtin cache without changing activeScopeKey; fallback resolves remote A's builtin scope.
    act(() => {
      const scopeA = composerPluginScopeKey(false)
      setScopedComposerPlugins(scopeA, [remotePluginA])
      setComposerPluginsLocal([remotePluginA], scopeA)
      setComposerConversationsLocal([{ id: 'c-remote-a', title: '远端A会话', updatedAt: 20 }])
    })
    expect(view.getByTestId('plugins')).toHaveTextContent('linear-remote-a')
    expect(view.getByTestId('convs')).toHaveTextContent('远端A会话')

    // Switch to remote device B: activeScopeKey still points to session A, must NOT leak remote A's plugins/conversations.
    const sessionB = {}
    act(() => {
      selectEnvironmentView('env-remote-b', false, sessionB)
    })
    expect(view.getByTestId('plugins')).toHaveTextContent('')
    expect(view.getByTestId('convs')).toHaveTextContent('')

    act(() => {
      const cliScopeB = composerPluginScopeKey(true, 'claude-code', null, 'proj-b')
      setComposerPluginsLocal([remotePluginB], cliScopeB)
    })
    expect(view.getByTestId('plugins')).toHaveTextContent('jira-remote-b')

    // Switch back to primary local device: activeScopeKey still points to session B's CLI scope,
    // must immediately fall back to local 'builtin' cache without leaking remote B.
    act(() => {
      selectEnvironmentView('', true)
    })
    expect(view.getByTestId('plugins')).toHaveTextContent('github-local')
    expect(view.getByTestId('convs')).toHaveTextContent('本机会话')
  })
})

describe('createNavigatorOverlayStore deduplication & heading index', () => {
  it('suppresses duplicate node/outline notifications and tracks multi-heading owners accurately', () => {
    const store = createNavigatorOverlayStore()
    const navListener = vi.fn()
    const outlineListener = vi.fn()
    store.subscribeNav(navListener)
    store.subscribeOutline(outlineListener)

    store.setVisibleNavigatorNodes(['u1', 'u2'])
    store.setVisibleNavigatorNodes(['u1', 'u2'])
    expect(navListener).toHaveBeenCalledTimes(1)

    const items: MarkdownHeadingOutlineItem[] = [
      { anchorId: 'h-1', title: '第一节', depth: 1, ordinal: 0, sourceId: 'msg-1' },
      { anchorId: 'h-2', title: '第二节', depth: 2, ordinal: 1, sourceId: 'msg-1' },
    ]
    expect(store.updateOutlineSource({ ownerMessageId: 'msg-1', sourceId: 'msg-1', items })).toBe(true)
    // Identical outline items do not trigger rebuilds.
    expect(store.updateOutlineSource({ ownerMessageId: 'msg-1', sourceId: 'msg-1', items: [...items] })).toBe(false)
    expect(store.hasMultiHeadingOwners()).toBe(true)

    store.setActiveOutline('msg-1', 'h-1')
    expect(outlineListener).toHaveBeenCalledTimes(1)
    expect(store.getOutlineSnapshot().hasHeadingNavigator).toBe(true)

    // Removing the outline source clears multi-heading status and updates active snapshot.
    store.updateOutlineSource({ ownerMessageId: 'msg-1', sourceId: 'msg-1', items: null })
    expect(store.hasMultiHeadingOwners()).toBe(false)
    expect(store.getOutlineSnapshot().hasHeadingNavigator).toBe(false)
  })
})

describe('frontend stylesheet & Markdown bundle decoupling invariants', () => {
  const repoRoot = path.resolve(__dirname, '../..')

  function extractCssImports(relPath: string): string[] {
    const content = fs.readFileSync(path.join(repoRoot, relPath), 'utf8')
    return [...content.matchAll(/@import\s+["']([^"']+)["']\s*;/g)].map((m) => m[1])
  }

  function resolveLocalTsModule(fromFile: string, specifier: string): string | null {
    if (!specifier.startsWith('.')) return null
    const base = path.resolve(path.dirname(fromFile), specifier)
    for (const candidate of [
      base,
      `${base}.ts`,
      `${base}.tsx`,
      path.join(base, 'index.ts'),
      path.join(base, 'index.tsx'),
    ]) {
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
        return candidate
      }
    }
    return null
  }

  it('keeps app.css, core.css, workbench.css, and settings-03-tabs.css cascade order synchronized', () => {
    const appImports = extractCssImports('src/styles/app.css')
    const coreImports = extractCssImports('src/styles/core.css')
    const workbenchImports = extractCssImports('src/styles/workbench.css')

    expect(coreImports).toEqual([
      '../index.css',
      './shared-surfaces.css',
      './window-effects.css',
      './settings-controls.css',
      './hover.css',
    ])
    expect(appImports[0]).toBe('./core.css')
    expect(appImports).toContain('./settings-03-tabs.css')
    expect(appImports.filter((entry) => entry !== './core.css' && entry !== './settings-03-tabs.css')).toEqual(
      workbenchImports,
    )
  })

  it('keeps ChatMarkdown free of static runtime dependencies on src/chat/api.ts and src/chat/segments.ts', () => {
    const entry = path.join(repoRoot, 'src/chat/public/markdown.ts')
    const forbidden = new Set([
      path.join(repoRoot, 'src/chat/api.ts').replaceAll('\\', '/'),
      path.join(repoRoot, 'src/chat/segments.ts').replaceAll('\\', '/'),
    ])

    const visited = new Set<string>()
    const queue = [entry]
    const offendingEdges: string[] = []

    while (queue.length > 0) {
      const current = queue.shift()!
      const normalizedCurrent = current.replaceAll('\\', '/')
      if (visited.has(normalizedCurrent)) continue
      visited.add(normalizedCurrent)

      const sourceText = fs.readFileSync(current, 'utf8')
      const sf = ts.createSourceFile(current, sourceText, ts.ScriptTarget.Latest, true)

      for (const stmt of sf.statements) {
        let specifier: string | null = null
        if (ts.isImportDeclaration(stmt)) {
          if (stmt.importClause?.isTypeOnly) continue
          const bindings = stmt.importClause?.namedBindings
          if (
            !stmt.importClause?.name
            && bindings
            && ts.isNamedImports(bindings)
            && bindings.elements.length > 0
            && bindings.elements.every((el) => el.isTypeOnly)
          ) {
            continue
          }
          if (ts.isStringLiteral(stmt.moduleSpecifier)) specifier = stmt.moduleSpecifier.text
        } else if (ts.isExportDeclaration(stmt)) {
          if (stmt.isTypeOnly) continue
          if (
            stmt.exportClause
            && ts.isNamedExports(stmt.exportClause)
            && stmt.exportClause.elements.length > 0
            && stmt.exportClause.elements.every((el) => el.isTypeOnly)
          ) {
            continue
          }
          if (stmt.moduleSpecifier && ts.isStringLiteral(stmt.moduleSpecifier)) {
            specifier = stmt.moduleSpecifier.text
          }
        }

        if (!specifier) continue
        const resolved = resolveLocalTsModule(current, specifier)
        if (!resolved) continue
        const normalizedTarget = resolved.replaceAll('\\', '/')
        if (forbidden.has(normalizedTarget)) {
          offendingEdges.push(
            `${path.relative(repoRoot, current).replaceAll('\\', '/')} -> ${path.relative(repoRoot, resolved).replaceAll('\\', '/')}`,
          )
        } else if (!visited.has(normalizedTarget)) {
          queue.push(resolved)
        }
      }
    }

    expect(offendingEdges).toEqual([])
  })
})
