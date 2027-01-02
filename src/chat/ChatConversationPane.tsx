import { environmentReadScope, environmentView, subscribeEnvironmentView, subscribeReadScope } from '../api/environmentView'
import { lazy, memo, Profiler, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { TriangleAlert, X } from 'lucide-react'
import { BotDirectHistorySurface, BotDirectHistoryTitlebar } from './bots/BotDirectHistory'
import { ChatImageViewer } from './ChatImageViewer'
import { ConversationLoadingState, type ConversationSyncPillStatus } from './ConversationLoadingState'
import { DelegationOrigin, DelegationPendingQuestionsBanner } from './subagents/DelegationConversationStatus'
import { ChatTitlebarActions } from './ChatTitlebarActions'
import { getSharedEnvironmentRegistry, openEnvironmentRoute } from '../environment-runtime/public/index'
import { conversationHash, getRouteConversationId } from './chatRoutes'
import { awaitingConversationBody, useConversationTransition } from './conversationTransitionStore'
import {
  useWorkbenchComposerSlice,
  useWorkbenchPaneSlice,
  useWorkbenchTimelineSlice,
} from './conversationWorkbenchStore'
import { useStreamCoarse } from './streamingStore'
import { useBackgroundTaskWait } from './subagents/useBackgroundTaskWait'
import { InputBar, type InputBarProps } from './InputBar'
import { AgentIcon } from '../components/AgentIcon'
import { KivioBlob, type KivioBlobHandle } from './KivioBlob'
import { useEmptyHeroJab, useEmptyHeroLine } from './emptyHero'
import { TypewriterText } from './TypewriterText'
import { IconButton } from '../components/Button'
import { StatusBanner, StatusPill } from '../components/StatusPill'
import type { MessageListProps } from './MessageList'
import type { Lang } from '../components/i18n'
import { i18n } from '../components/i18n'
import { ConversationHandoffBanner } from './devices/ThreadHandoffModal'
import { scheduleIdleTask } from './idleTask'

let warmedTimeline: typeof import('./MessageList').MessageList | undefined
const loadTimeline = () => import('./MessageList').then(module => {
  warmedTimeline = module.MessageList
  return { default: module.MessageList }
})
const LazyTimeline = lazy(loadTimeline)

function MessageList(props: MessageListProps) {
  // React.lazy suspends once even when the idle import has already resolved.
  // Choose once per mount so a completed import can't remount an active list.
  const [Timeline] = useState(() => warmedTimeline ?? LazyTimeline)
  return <Timeline {...props} />
}

function MessageListLoading() {
  return (
    <div className="chat-content-inset chat-themed-surface flex flex-1 items-center justify-center">
      <div className="h-5 w-5 animate-spin rounded-full border-2 border-border-strong border-t-foreground" />
    </div>
  )
}

function EmptyHeroHeading({
  externalAgentId,
  lang,
  assistantName,
  projectName,
  setName,
  seed,
  active,
}: {
  externalAgentId?: string | null
  lang: Lang
  assistantName: string | null
  projectName: string | null
  setName: string | null
  seed: string | null
  active: boolean
}) {
  const blobRef = useRef<KivioBlobHandle>(null)
  const [enteredOnce, setEnteredOnce] = useState(false)
  const { jab, onPoke } = useEmptyHeroJab(lang)
  const greeting = useEmptyHeroLine({
    lang,
    assistantName,
    projectName,
    setName,
    seed,
    active: active && !jab,
  })
  const text = jab ?? greeting
  return (
    <div
      className={`${enteredOnce ? '' : 'chat-motion-fade-up '}chat-empty-hero-heading`}
      onAnimationEnd={() => setEnteredOnce(true)}
    >
      {externalAgentId ? (
        <button type="button" className="flex size-14 shrink-0 cursor-pointer items-center justify-center" onClick={onPoke} aria-label={externalAgentId}>
          <AgentIcon id={externalAgentId} size={36} />
        </button>
      ) : (
        <KivioBlob ref={blobRef} size={56} mood="idle" onPoke={onPoke} />
      )}
      <h2
        className="chat-empty-hero-title cursor-pointer select-none"
        onPointerDown={(event) => {
          if (event.button !== 0) return
          event.preventDefault()
          if (blobRef.current) blobRef.current.pokeAt(event.clientX)
          else onPoke()
        }}
      >
        <TypewriterText text={text} active={active} />
      </h2>
    </div>
  )
}

const ConnectedHeroComposer = memo(function ConnectedHeroComposer() {
  const { inputBarProps } = useWorkbenchComposerSlice()
  return <InputBar {...inputBarProps} layout="inline" />
})

const ConnectedDockedComposer = memo(function ConnectedDockedComposer({
  stopBackgroundWait,
}: {
  stopBackgroundWait: (() => void) | undefined
}) {
  const { inputBarProps, isMovedReadOnly } = useWorkbenchComposerSlice()
  const effectiveProps = isMovedReadOnly ? { ...inputBarProps, disabled: true } : inputBarProps
  return <InputBar {...effectiveProps} onStopBackgroundWait={stopBackgroundWait} />
})

const ConnectedTimeline = memo(function ConnectedTimeline({
  waitingForBackgroundTasks,
}: {
  waitingForBackgroundTasks: boolean
}) {
  const {
    messageListProps,
    queuedMessages,
    canInsertQueuedMessage,
    onInsertQueuedMessage,
    onRemoveQueuedMessage,
    onRestoreQueuedMessage,
  } = useWorkbenchTimelineSlice()
  return (
    <MessageList
      {...messageListProps}
      pendingInjections={queuedMessages}
      canInsertQueuedMessage={canInsertQueuedMessage}
      onInsertQueuedMessage={onInsertQueuedMessage}
      onRemoveQueuedMessage={onRemoveQueuedMessage}
      onRestoreQueuedMessage={onRestoreQueuedMessage}
      waitingForBackgroundTasks={waitingForBackgroundTasks}
    />
  )
})

/**
 * 会话主区的完整渲染边界。
 *
 * 通过 `ConversationWorkbenchContext` 的分片订阅（pane / timeline / composer）消除从 `Chat.tsx`
 * 向下透传 150+ 字段的耦合：输入栏状态变化不会触发消息列表重渲，消息统计/正文更新也不会触发输入栏重渲。
 */
export const ChatConversationPane = memo(function ChatConversationPane() {
  const {
    skipPaneEnter = false,
    titlebarControls,
    usesNativeTitlebar,
    sidebarCollapsed,
    titlebarRowClass,
    titlebarMacInsetClass,
    onToggleSidebar,
    onNewConversation,
    protocolVersionMismatch,
    showEmptyHero,
    externalAgentId,
    currentAssistantName,
    selectedProjectName,
    selectedSetName,
    draftOnlyComposer,
    usesExternalRuntime,
    onOpenConversation,
    hookWarning,
    currentConversationId,
    currentConversation,
    onRetryConversation,
    onReloadConversation,
    onDismissHookWarning,
    importedHistoryStale,
    pendingSlot,
    lang,
    imageViewerItem,
    imageViewerToolbarInTitlebar,
    imageViewerToolbarHost,
    onCloseImageViewer,
    onRender,
  } = useWorkbenchPaneSlice()

  const transition = useConversationTransition()
  useEffect(() => scheduleIdleTask(() => { void loadTimeline() }, 400), [])
  const [heroComposerEntered, setHeroComposerEntered] = useState(false)
  const awaitingConversation = awaitingConversationBody(transition, currentConversationId)
  const loadingTargetId = awaitingConversation
    ? (transition.targetConversationId ?? getRouteConversationId())
    : null
  const retry = useMemo(
    () => (transition.retryHint && onRetryConversation ? () => onRetryConversation(transition.requestId) : undefined),
    [onRetryConversation, transition.requestId, transition.retryHint],
  )
  useEffect(() => {
    if (!transition.retryHint || !onRetryConversation) return
    const resume = () => onRetryConversation(transition.requestId)
    const unsubscribe = subscribeReadScope(() => {
      if (environmentReadScope() > 0) queueMicrotask(resume)
    })
    window.addEventListener('online', resume)
    return () => {
      unsubscribe()
      window.removeEventListener('online', resume)
    }
  }, [onRetryConversation, transition.requestId, transition.retryHint])
  const envView = useSyncExternalStore(subscribeEnvironmentView, environmentView, environmentView)
  const registry = getSharedEnvironmentRegistry()
  const envSnapshot = useSyncExternalStore(
    useCallback((listener) => registry.subscribe(listener), [registry]),
    useCallback(() => registry.getSnapshot(), [registry]),
    useCallback(() => registry.getSnapshot(), [registry]),
  )
  const remoteState = !envView.primaryLocal && envView.environmentId
    ? envSnapshot.states[envView.environmentId]
    : undefined
  const remotePhase = remoteState?.phase
  const remoteAttempt = remoteState?.attempt ?? 0
  const syncPill = useMemo<{ status: ConversationSyncPillStatus; onRetry?: () => void } | null>(() => {
    if (awaitingConversation) return null
    if (retry) return { status: 'paused', onRetry: retry }
    if (remotePhase === 'offline' || remotePhase === 'blocked') {
      const targetEnvId = envView.environmentId
      return {
        status: 'offline',
        onRetry: targetEnvId
          ? () => {
              registry.retryEnvironment(targetEnvId)
              if (onRetryConversation) onRetryConversation(transition.requestId)
            }
          : undefined,
      }
    }
    if (remotePhase === 'backoff' || (remotePhase === 'connecting' && remoteAttempt > 1)) {
      return { status: 'reconnecting' }
    }
    if (remotePhase === 'connecting') return { status: 'connecting' }
    if (draftOnlyComposer) return { status: 'syncing' }
    return null
  }, [awaitingConversation, draftOnlyComposer, envView.environmentId, onRetryConversation, registry, remoteAttempt, remotePhase, retry, transition.requestId])
  const syncStatus = syncPill && (
    <ConversationLoadingState lang={lang} retained status={syncPill.status} onRetry={syncPill.onRetry} />
  )
  const { streaming, streamFrozen } = useStreamCoarse()
  const stopBackgroundWait = useBackgroundTaskWait(streaming || streamFrozen || awaitingConversation ? null : currentConversationId, lang)
  const noopSend = useCallback(() => false, [])
  const showLoadingInputBar = awaitingConversation && loadingTargetId !== null && !retry
  const loadingInputBarProps = useMemo<InputBarProps>(() => ({
    conversationId: loadingTargetId,
    usesExternalRuntime,
    autoFocus: false,
    onSend: noopSend,
    disabled: true,
    draftOnly: true,
  }), [loadingTargetId, usesExternalRuntime, noopSend])

  return (
    <div className={`${skipPaneEnter ? '' : 'chat-motion-pane-in '}chat-main-pane relative flex min-w-0 flex-1 flex-col`}>
      {usesNativeTitlebar && (
        <header
          className={`chat-titlebar-row ${titlebarRowClass} min-w-0 gap-2 ${
            sidebarCollapsed
              ? `${titlebarMacInsetClass} chat-titlebar-row--collapsed-mac pr-3`
              : 'pl-6 pr-3'
          }`}
          data-tauri-drag-region
        >
          {sidebarCollapsed && (
            <ChatTitlebarActions
              sidebarExpanded={false}
              onToggleSidebar={onToggleSidebar}
              onNewConversation={onNewConversation}
            />
          )}
          <BotDirectHistoryTitlebar>{titlebarControls}</BotDirectHistoryTitlebar>
        </header>
      )}

      {protocolVersionMismatch && (
        <StatusBanner
          tone="warning"
          flush
          role="alert"
          className="shrink-0 font-medium"
          icon={<TriangleAlert size={15} aria-hidden="true" />}
        >
          <span>组件版本不一致，请重启 Kivio</span>
        </StatusBanner>
      )}

      <BotDirectHistorySurface>
        <DelegationOrigin conversationId={awaitingConversation ? null : currentConversationId} lang={lang}
          onOpenConversation={onOpenConversation} />
        <ConversationHandoffBanner
          conversation={awaitingConversation ? null : currentConversation}
          lang={lang}
          onJumpToRemoteThread={(envId, threadId) => {
            openEnvironmentRoute(getSharedEnvironmentRegistry(), envId, conversationHash(threadId))
          }}
          onConversationAdopted={(id) => {
            onReloadConversation?.(id)
          }}
        />
        {showEmptyHero && !awaitingConversation ? (
          <div data-momo-region className="chat-content-inset chat-empty-hero custom-scrollbar relative flex flex-1 flex-col items-center px-6 pb-10">
            {syncStatus}
            <div className="chat-empty-hero-stack relative z-10 w-full max-w-4xl">
              <EmptyHeroHeading
                externalAgentId={externalAgentId}
                lang={lang}
                assistantName={currentAssistantName}
                projectName={selectedProjectName}
                setName={selectedSetName}
                seed={currentConversationId}
                active={showEmptyHero}
              />
              <div
                className={heroComposerEntered ? undefined : 'chat-motion-fade-up'}
                style={heroComposerEntered ? undefined : { ['--chat-motion-delay' as string]: '120ms' }}
                onAnimationEnd={() => setHeroComposerEntered(true)}
              >
                <ConnectedHeroComposer />
              </div>
            </div>
          </div>
        ) : (
          <>
            <div className="relative flex min-h-0 flex-1 flex-col">
              <div className="contents" {...(awaitingConversation ? { inert: '' } : {})}>
                {showEmptyHero ? (
                  <div className="flex-1" />
                ) : (
                  <>
                    {hookWarning && hookWarning.conversationId === currentConversationId && (() => {
                      const hookText = `${i18n[lang].chatHookFailed
                        .replace('{name}', hookWarning.hookName || hookWarning.event)
                        .replace('{event}', hookWarning.event)} · ${hookWarning.message}`
                      return (
                        <div className="chat-content-inset flex items-center gap-2 px-4 pt-2">
                          <StatusBanner
                            tone="warning"
                            size="sm"
                            className="flex-1"
                            action={
                              <IconButton
                                size="xs"
                                variant="ghost"
                                label={i18n[lang].chatHookDismiss}
                                onClick={onDismissHookWarning}
                              >
                                <X size={12} />
                              </IconButton>
                            }
                          >
                            <span className="block truncate whitespace-nowrap" title={hookText}>
                              {hookText}
                            </span>
                          </StatusBanner>
                        </div>
                      )
                    })()}

                    {importedHistoryStale && (
                      <div className="chat-content-inset flex justify-center px-4 pt-2">
                        <StatusPill
                          tone="warning"
                          className="max-w-full"
                          title="这条会话在 CLI 那边继续聊过。Kivio 里的历史是导入时的快照，不会自动同步；续聊时 CLI 用的仍是它自己那份完整上下文。"
                        >
                          <span className="truncate">这条会话在 CLI 那边有新内容，此处显示的历史不完整</span>
                        </StatusPill>
                      </div>
                    )}

                    <Suspense fallback={<MessageListLoading />}>
                      <Profiler id="MessageList" onRender={onRender}>
                        <ConnectedTimeline waitingForBackgroundTasks={Boolean(stopBackgroundWait)} />
                      </Profiler>
                    </Suspense>
                  </>
                )}
              </div>
              {awaitingConversation && <ConversationLoadingState lang={lang} onRetry={retry} />}
              {!awaitingConversation && syncStatus}
              {!awaitingConversation && (
                <div className="pointer-events-none absolute inset-x-0 bottom-0 z-20 flex flex-col gap-1.5 [&>*]:pointer-events-auto">
                  <DelegationPendingQuestionsBanner
                    conversationId={currentConversationId}
                    lang={lang}
                    onOpenConversation={onOpenConversation}
                  />
                </div>
              )}
            </div>

            {!awaitingConversation && pendingSlot}
            {!awaitingConversation ? (
              <ConnectedDockedComposer stopBackgroundWait={stopBackgroundWait} />
            ) : showLoadingInputBar ? (
              <InputBar {...loadingInputBarProps} />
            ) : null}
          </>
        )}
      </BotDirectHistorySurface>

      {imageViewerItem && (
        <div className="absolute inset-0 z-40 flex flex-col">
          <ChatImageViewer
            item={imageViewerItem}
            onClose={onCloseImageViewer}
            toolbarInTitlebar={imageViewerToolbarInTitlebar}
            toolbarHost={imageViewerToolbarHost}
            usesNativeTitlebar={usesNativeTitlebar}
            sidebarCollapsed={sidebarCollapsed}
            titlebarMacInsetClass={titlebarMacInsetClass}
          />
        </div>
      )}
    </div>
  )
})
