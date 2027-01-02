import { EffortTrack } from './EffortTrack'
import { PersistentMark } from './PersistentMark'
import { effortPalette, stepPosition, trackInset as TRACK_INSET } from './effortAppearance'
import { beginEffortDrag, effortStops } from './effortDrag'
import { environmentReadScope, environmentView, subscribeReadScope } from '../api/environmentView'
import type { ExternalModelChange } from './externalModelEffort'
import { providerModelLabel } from '../data/modelCatalog'
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import type { PersistentPicker } from './composer/persistentMode'
import { Infinity as InfinityIcon, Loader2, Lock, Zap } from 'lucide-react'
import { externalAgentLabel } from './externalAgentLabels'
import { AgentIcon } from '../components/AgentIcon'
import { DeviceEmblem } from '../components/DeviceGlyph'
import { ModelIcon, hasModelIcon } from '../components/ModelIcon'
import { IconButton } from '../components/Button'
import { useLang, useT } from '../components/i18n'
import { chatTitlebarPillButtonClass } from './platform'
import { usePopoverMenu } from './usePopoverMenu'
import { initialExternalRuntime } from './lastAgentRuntime'
import { useThinkingLevel } from './composer/useThinkingLevel'
import {
  formatEffortLabel,
  formatServiceTierLabel,
  isUltrafastTier,
  useExternalAgents,
  useExternalModelCatalog,
  type ExternalModelCatalog,
} from './externalRuntimeCatalog'
import type { ExternalModelServiceTier } from '../api/externalCliSettings'
import { BuiltinModelList, ModelRowCheck, ModelSearchField } from './ModelSelector'
import {
  modelRowButtonClass,
  modelRowClass,
  useAutoFocusSearch,
  useBuiltinModelCatalog,
  useRevealCurrentRow,
} from './builtinModelCatalog'
import type { AgentRuntimeConfig, ThinkingLevel } from './types'
import './agentModelPicker.css'

const KIVIO_LOGO_SRC = '/logo-mark.png'

interface ModelPresentation {
  agentName?: string
  providerName?: string
  modelLabel: string
  modelId: string | null
  effortLabel: string | null
  serviceTierId: string | null
  serviceTierLabel: string | null
}

const recentModelPresentations = new Map<string, ModelPresentation>()
const MAX_MODEL_PRESENTATIONS = 32

const BUILTIN: AgentRuntimeConfig = {
  kind: 'builtin',
  externalAgentId: null,
  externalModel: null,
  externalReasoning: null,
}

const CHAT: AgentRuntimeConfig = {
  kind: 'chat',
  externalAgentId: null,
  externalModel: null,
  externalReasoning: null,
}

/** Same brand mark as Agent; `variant` only changes color treatment so the shape stays identical. */
export function KivioMark({ size = 18, variant = 'agent' }: { size?: number; variant?: 'agent' | 'chat' }) {
  return (
    <img
      src={KIVIO_LOGO_SRC}
      alt=""
      aria-hidden="true"
      className={variant === 'chat' ? 'kv-agent-picker__logo kv-agent-picker__logo--chat' : 'kv-agent-picker__logo'}
      width={size}
      height={size}
      draggable={false}
    />
  )
}

/** 双闪电图标（前实心闪电 + 右侧平行描边残影）：用于 Ultrafast。 */
export function DoubleZapIcon({ size = 15, className }: { size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      className={className}
      aria-hidden="true"
      data-icon="double-zap"
    >
      <path
        d="M12.2 2.4 2.4 13.8h7.1L8.1 21.6l9.5-11.4h-6.9l1.5-7.8Z"
        fill="currentColor"
        stroke="currentColor"
        strokeWidth="1.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M15.7 3.1 16.4 2.4 14.9 10.2h6.9L12.3 21.6"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

function pickerPosition(trigger: HTMLButtonElement) {
  const anchor = trigger.getBoundingClientRect()
  const edge = 8
  const width = Math.min(420, window.innerWidth - 2 * edge)
  const top = anchor.bottom + edge
  return {
    top,
    left: Math.max(edge, Math.min(anchor.left, window.innerWidth - width - edge)),
    width,
    height: Math.max(0, Math.min(460, window.innerHeight - top - edge)),
  }
}

export interface AgentModelPickerProps {
  agentRuntime: AgentRuntimeConfig
  conversationId?: string | null
  /** 已加载/已知会话所属项目；用于同设备同工作区跨对话共享外部 CLI 模型目录缓存。 */
  conversationProjectId?: string | null
  /** 会话独立 worktree 路径；不同 worktree 隔离模型目录缓存。 */
  conversationWorktreePath?: string | null
  draftProjectId?: string | null
  deviceLabel?: string
  deviceEnvironmentId?: string
  deviceAllIds?: readonly string[]
  deviceOnline?: boolean
  /** Imported native sessions remain bound to their original CLI. */
  locked?: boolean
  busy?: boolean
  /** Keeps the titlebar visible while the conversation replay is being verified. */
  readOnly?: boolean
  /** 内置运行时的服务商与模型。 */
  providerId: string
  model: string
  persistent?: PersistentPicker
  thinkingLevel: ThinkingLevel | null
  onRuntimeChange: (runtime: AgentRuntimeConfig) => void
  onModelChange: (providerId: string, model: string) => void
  onExternalModelChange: ExternalModelChange
  /** null = 清掉显式档位，按模型默认档处理。 */
  onThinkingLevelChange: (level: ThinkingLevel | null) => void | Promise<void>
}

/**
 * 顶栏的「代理 · 模型 · 思考强度」合一选择器：左栏选代理，右侧选模型，底部调思考强度与速度档。
 * 选模型后关闭；换代理、调强度与速度不关闭，方便连续设置。
 */
function AgentModelPickerBase({
  agentRuntime,
  conversationId,
  conversationProjectId,
  conversationWorktreePath,
  draftProjectId,
  deviceLabel,
  deviceEnvironmentId,
  deviceAllIds,
  deviceOnline = true,
  locked = false,
  busy = false,
  readOnly = false,
  providerId,
  model,
  thinkingLevel,
  persistent: persistentPicker,
  onRuntimeChange,
  onModelChange,
  onExternalModelChange,
  onThinkingLevelChange,
}: AgentModelPickerProps) {
  const t = useT()
  const lang = useLang()
  const triggerRef = useRef<HTMLButtonElement>(null)
  const [position, setPosition] = useState<ReturnType<typeof pickerPosition> | null>(null)
  const open = !readOnly && position !== null
  const menuRef = useRef<HTMLDivElement>(null)
  const close = useCallback(() => setPosition(null), [])
  useLayoutEffect(() => {
    if (readOnly) close()
  }, [readOnly, close])
  useLayoutEffect(() => {
    close()
  }, [conversationId, close])
  usePopoverMenu(open, close, menuRef)
  useLayoutEffect(() => {
    const trigger = triggerRef.current
    if (!open || !trigger) return
    // 不用全屏遮罩，让面板外的按钮（如发送）也能收到这次点击。
    const closeOutside = (event: PointerEvent) => {
      const target = event.target
      if (target instanceof Node && !trigger.contains(target) && !menuRef.current?.contains(target)) close()
    }
    const update = () => setPosition((prev) => {
      if (!prev) return prev
      const next = pickerPosition(trigger)
      return prev.top === next.top && prev.left === next.left && prev.width === next.width && prev.height === next.height
        ? prev
        : next
    })
    const observer = new ResizeObserver(update)
    observer.observe(trigger)
    const pane = trigger.closest('.chat-main-pane, .chat-titlebar-strip-content')
    if (pane) observer.observe(pane)
    document.addEventListener('pointerdown', closeOutside, true)
    window.addEventListener('resize', update)
    return () => {
      observer.disconnect()
      document.removeEventListener('pointerdown', closeOutside, true)
      window.removeEventListener('resize', update)
    }
  }, [open, close])

  const usesExternal = agentRuntime.kind === 'external' && !!agentRuntime.externalAgentId
  const usesChat = agentRuntime.kind === 'chat'
  const usesBuiltinAgent = !usesExternal && !usesChat

  const { agents, availableAgents, status: agentStatus } = useExternalAgents(
    conversationId,
    !readOnly,
    usesExternal ? agentRuntime.externalAgentId : null,
  )
  const builtinCatalog = useBuiltinModelCatalog(providerId)
  const external = useExternalModelCatalog({
    agentRuntime,
    conversationId,
    projectId: conversationId ? null : draftProjectId,
    conversationProjectId,
    worktreePath: conversationWorktreePath,
    readOnly,
    onModelChange: onExternalModelChange,
  })
  // When a conversation inherits the provider's first model, use the same
  // id for its title and effort list. A preview must not rewrite the draft.
  const builtinModel = model || builtinCatalog.currentProvider?.enabledModels[0] || ''
  const thinking = useThinkingLevel({
    enabled: !usesExternal && !readOnly,
    value: thinkingLevel,
    currentProviderId: providerId,
    currentModel: builtinModel,
    onChange: model ? onThinkingLevelChange : undefined,
    lang: lang === 'zh' ? 'zh' : 'en',
  })

  const currentAgent = agents.find((item) => item.id === agentRuntime.externalAgentId)
  const liveModelLabel = usesExternal
    ? external.displayName
    : providerModelLabel(builtinModel || t.chatSelectModel, builtinCatalog.currentProvider)
  const liveEffortLabel = usesExternal
    ? external.reasoningLabel
    : !thinking.loaded
      ? thinkingLevel ? formatEffortLabel(thinkingLevel, thinkingLevel) : null
      : thinking.hidden ? null : thinking.effectiveLabel
  const liveServiceTierId = usesExternal && external.activeServiceTier ? external.activeServiceTier.id : null
  const liveServiceTierLabel = usesExternal && external.activeServiceTier
    ? formatServiceTierLabel(external.activeServiceTier.id, external.activeServiceTier.label)
    : null
  const liveModelId = usesExternal
    ? external.activeModelId
    : model || null
  const session = useSyncExternalStore(subscribeReadScope, environmentReadScope)
  // Project defaults arrive with the host settings. Preview the last
  // confirmed label only, without seeding provider choices or draft state.
  const draftKey = !conversationId && draftProjectId && session > 0 && !usesExternal
    ? JSON.stringify([session, 'project', draftProjectId, agentRuntime.kind, lang]) : null
  const presentationKey = conversationId ? JSON.stringify(usesExternal
    ? [session, environmentView().environmentId, conversationId, 'external', agentRuntime.externalAgentId, agentRuntime.externalAgentPreset ?? null,
        agentRuntime.externalModel ?? null, agentRuntime.externalReasoning ?? null, agentRuntime.externalServiceTier ?? null]
    : [session, environmentView().environmentId, conversationId, agentRuntime.kind, providerId, model, thinkingLevel, lang]) : draftKey
  const presentationReady = !readOnly && (usesExternal ? !external.loading : thinking.loaded)
    && (!draftKey || (!!model && !!builtinCatalog.currentProvider))
  const saved = presentationKey ? recentModelPresentations.get(presentationKey) : undefined
  const agentName = currentAgent?.name ?? (agentStatus === 'loading' ? saved?.agentName : undefined)
  const agentLabel = usesExternal
    ? agentName ?? externalAgentLabel(agentRuntime.externalAgentId ?? t.chatRuntimeLocalCli)
    : usesChat ? 'Kivio Chat' : 'Kivio Agent'
  const waitingForProvider = !usesExternal && builtinCatalog.status === 'loading'
  const showPreview = draftKey
    ? waitingForProvider && (!model || model === saved?.modelId)
    : !presentationReady || waitingForProvider
  const remembered = showPreview ? saved : undefined
  const currentProviderName = !usesExternal && model ? builtinCatalog.currentProvider?.name : undefined
  const { modelLabel, modelId, effortLabel: normalEffort, serviceTierId, serviceTierLabel } = remembered ?? {
    modelLabel: liveModelLabel,
    modelId: liveModelId,
    effortLabel: liveEffortLabel,
    serviceTierId: liveServiceTierId,
    serviceTierLabel: liveServiceTierLabel,
  }
  useLayoutEffect(() => {
    if (!presentationKey || !presentationReady) return
    recentModelPresentations.delete(presentationKey)
    recentModelPresentations.set(presentationKey, {
      agentName,
      providerName: currentProviderName,
      modelLabel: liveModelLabel,
      modelId: liveModelId,
      effortLabel: liveEffortLabel,
      serviceTierId: liveServiceTierId,
      serviceTierLabel: liveServiceTierLabel,
    })
    const oldest = recentModelPresentations.keys().next().value
    if (recentModelPresentations.size > MAX_MODEL_PRESENTATIONS && oldest !== undefined) {
      recentModelPresentations.delete(oldest)
    }
  }, [presentationKey, presentationReady, agentName, currentProviderName, liveModelLabel, liveModelId, liveEffortLabel, liveServiceTierId, liveServiceTierLabel])

  // 认不出品牌的模型不画首字母方块，也不带「/」。
  const pillModelId = modelId && hasModelIcon(modelId) ? modelId : null
  const providerName = currentProviderName ?? remembered?.providerName
  const speedSummary = serviceTierId
    ? isUltrafastTier(serviceTierId)
      ? `${t.chatFastMode} · ${serviceTierLabel ?? formatServiceTierLabel(serviceTierId)}`
      : t.chatFastMode
    : null
  const modelSummary = [providerName, modelLabel].filter(Boolean).join(' · ')
  const runtimeSummary = [deviceLabel, agentLabel].filter(Boolean).join(' · ')
  const persistent = agentRuntime.kind === 'builtin' && !readOnly ? persistentPicker : undefined
  const effortLabel = persistent?.active ? 'Persistent' : normalEffort
  const optionsSummary = [effortLabel ? t.chatThinkingLevel.replace('{level}', effortLabel) : null, speedSummary]
    .filter(Boolean).join(' · ')
  const boundHint = locked ? t.chatRuntimeBoundHint : null
  const summary = [runtimeSummary, modelSummary, optionsSummary, boundHint].filter(Boolean).join(' · ')
  const tooltip = [modelSummary, [runtimeSummary, optionsSummary].filter(Boolean).join(' · '), boundHint]
    .filter(Boolean).join('\n')

  const selectionRequest = useRef<symbol | null>(null)
  const [pendingAgent, setPendingAgent] = useState<string | null>(null)
  const showPendingAgent = useDelayedFlag(pendingAgent !== null, 150)
  useLayoutEffect(() => {
    setPendingAgent(null)
    return () => { selectionRequest.current = null }
  }, [session, conversationId, draftProjectId, agentRuntime.kind, agentRuntime.externalAgentId, busy, locked, open])

  const switchRuntime = async (target: AgentRuntimeConfig | string, active: boolean) => {
    const request = Symbol()
    selectionRequest.current = request
    setPendingAgent(null)
    if (locked || busy || active) return
    if (typeof target !== 'string') {
      onRuntimeChange(target)
      return
    }
    setPendingAgent(target)
    const next = await initialExternalRuntime(target, conversationId ?? (draftProjectId ? { projectId: draftProjectId } : conversationId))
    if (request !== selectionRequest.current || session !== environmentReadScope()) return
    setPendingAgent(null)
    onRuntimeChange(next)
  }

  const boundBadge = locked
    ? (
      <span className="kv-agent-picker__badge" title={t.chatRuntimeBoundHint}>
        <Lock size={11} aria-hidden="true" />
        {t.chatRuntimeBound}
      </span>
    )
    : null
  const searchPlaceholder = t.chatSearchAgentModels.replace('{agent}', agentLabel)
  const railAgents = useMemo(() => {
    if (!usesExternal || !agentRuntime.externalAgentId) return availableAgents
    const activeId = agentRuntime.externalAgentId
    if (availableAgents.some((agent) => agent.id === activeId)) return availableAgents
    return [
      ...availableAgents,
      {
        id: activeId,
        name: agentLabel,
        version: currentAgent?.version ?? null,
      },
    ]
  }, [agentLabel, agentRuntime.externalAgentId, availableAgents, currentAgent?.version, usesExternal])
  // 档位落点：CLI 的 default 不占轨道位置；未显式选择时滑杆显示 CLI 实际在用的档。
  const effortSteps: EffortStep[] = usesExternal
    ? external.reasoningOptions
      .filter((option) => option.id !== 'default')
      .map((option) => ({ value: option.id, label: formatEffortLabel(option.id, option.label), disabled: false }))
    : thinking.hidden
      ? []
      : thinking.options.map((option) => ({
        ...option,
        // 「是否支持关闭思考」类说明只挂在 Off 上，不再常驻一段提示文字。
        title: option.value === 'off' && thinking.notice ? `${option.label} · ${thinking.notice}` : undefined,
      }))

  const ultrafastActive = isUltrafastTier(serviceTierId)

  return (
    <div className="kv-agent-picker" data-tauri-drag-region="false">
      <button
        type="button"
        ref={triggerRef}
        onClick={(event) => {
          if (open) {
            close()
            return
          }
          // 常用入口：无论鼠标还是键盘打开，焦点都进搜索框，直接打字、方向键下移、回车选中。
          if (usesExternal) external.refreshOnOpen()
          setPosition(pickerPosition(event.currentTarget))
        }}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={summary}
        disabled={readOnly}
        title={tooltip}
        className={`${chatTitlebarPillButtonClass} max-w-full min-w-0`}
      >
        {/* 胶囊像面包屑：代理图标 / 模型图标 模型名 强度 速度图标。代理图标直接按 externalAgentId 取，不等检测结果；
            CLI 未定具体模型（Auto）时只留代理图标。 */}
        {usesExternal && agentRuntime.externalAgentId
          ? <AgentIcon id={agentRuntime.externalAgentId} size={16} />
          : <KivioMark size={16} variant={usesChat ? 'chat' : 'agent'} />}
        {pillModelId && (
          <>
            <span className="kv-agent-picker__crumb-sep" aria-hidden="true">/</span>
            <ModelIcon model={pillModelId} size={16} />
          </>
        )}
        <span
          className={`chat-model-selector-label max-w-[200px] truncate font-medium ${
            usesExternal && external.initialLoading && !remembered && !modelId ? 'reasoning-shimmer-text' : 'text-neutral-800'
          }`}
        >
          {modelLabel}
        </span>
        {effortLabel && (
          <span className="kv-agent-picker__effort-label" data-persistent={persistent?.active}>
            <span className="chat-thinking-level-label">{effortLabel}</span>
            {persistent?.active && <InfinityIcon className="kv-effort__compact" size={16} aria-hidden="true" />}
          </span>
        )}
        {serviceTierId && (
          ultrafastActive
            ? <DoubleZapIcon size={14} className="kv-agent-picker__speed-icon" />
            : <Zap size={13} fill="currentColor" className="kv-agent-picker__speed-icon" aria-hidden="true" />
        )}
      </button>

      {open && position && createPortal(
        (() => {
          const effortPending = usesExternal && external.initialLoading
          const hasEffortFooter = persistent?.active || effortSteps.length > 0 || (usesExternal && external.serviceTiers.length > 0) || effortPending
          const showDeviceFooter = Boolean(deviceEnvironmentId || deviceLabel)
          return (
            <>
              <div
                ref={menuRef}
                role="dialog"
                aria-label={summary}
                // 定高：换代理时列表长短、底栏有无都不该让弹层伸缩；2x2 CSS Grid 保证左底栏与右强度底栏的分隔线像素级齐平。
                style={position}
                className="kv-agent-picker__popover kv-menu chat-motion-popover"
              >
                {/* 左栏只放代理图标（名字在悬停提示和右侧搜索框里），把宽度留给模型列表。
                    本机 CLI 在挂载与换会话时自动检测，这里不再放手动刷新。 */}
                <div
                  className={`kv-agent-picker__rail custom-scrollbar${!showDeviceFooter ? ' is-full-height' : ''}`}
                  role="radiogroup"
                  aria-label={t.chatRuntimeAgent}
                >
                  <AgentOption
                    label="Kivio Agent"
                    icon={<KivioMark size={18} variant="agent" />}
                    active={usesBuiltinAgent}
                    disabled={(locked || busy) && !usesBuiltinAgent}
                    onSelect={() => switchRuntime(BUILTIN, usesBuiltinAgent)}
                  />
                  <AgentOption
                    label="Kivio Chat"
                    icon={<KivioMark size={18} variant="chat" />}
                    active={usesChat}
                    disabled={(locked || busy) && !usesChat}
                    onSelect={() => switchRuntime(CHAT, usesChat)}
                  />
                  {railAgents.length > 0 && <span className="kv-agent-picker__rail-sep" aria-hidden="true" />}
                  {railAgents.map((agent) => {
                    const active = usesExternal && agentRuntime.externalAgentId === agent.id
                    return (
                      <AgentOption
                        key={agent.id}
                        label={agent.name}
                        title={agent.version ? `${agent.name} · ${agent.version}` : agent.name}
                        icon={showPendingAgent && pendingAgent === agent.id
                          ? <Loader2 size={18} role="status" aria-label={t.chatRuntimeFetching} className="animate-spin" />
                          : <AgentIcon id={agent.id} size={18} />}
                        active={active}
                        disabled={(locked || busy) && !active}
                        onSelect={() => switchRuntime(agent.id, active)}
                      />
                    )
                  })}
                </div>

                <div className={`kv-agent-picker__pane${!hasEffortFooter ? ' is-full-height' : ''}`}>
                  {usesExternal ? (
                    <ExternalModelList
                      key={agentRuntime.externalAgentId ?? 'external'}
                      catalog={external}
                      autoFocusSearch
                      searchPlaceholder={searchPlaceholder}
                      searchTrailing={boundBadge}
                      onSelected={close}
                    />
                  ) : (
                    <BuiltinModelList
                      key={agentRuntime.kind}
                      catalog={builtinCatalog}
                      currentProviderId={providerId}
                      providerLocked={locked || busy}
                      currentModel={model}
                      autoFocusSearch
                      alwaysShowSearch
                      searchPlaceholder={searchPlaceholder}
                      searchTrailing={boundBadge}
                      onSelect={(nextProviderId, nextModel) => {
                        onModelChange(nextProviderId, nextModel)
                        close()
                      }}
                    />
                  )}
                </div>

                {showDeviceFooter && (
                  <div className={`kv-agent-picker__rail-footer${hasEffortFooter ? ' has-divider' : ''}`}>
                    <DeviceEmblem
                      environmentId={deviceEnvironmentId || deviceLabel || 'local'}
                      allIds={deviceAllIds}
                      label={deviceLabel}
                      online={deviceOnline}
                      size={22}
                      hitSize={30}
                      showTooltip
                      tooltipSide="right"
                      testId="agent-picker-device-emblem"
                    />
                  </div>
                )}

                {hasEffortFooter && (
                  <EffortSlider
                    key={JSON.stringify([session, environmentView().environmentId, conversationId, providerId, agentRuntime.externalAgentId, usesExternal ? liveModelId : builtinModel, effortSteps.map(s => [s.value, s.disabled])])}
                    steps={effortSteps}
                    persistent={persistent}
                    busy={busy}
                    value={usesExternal ? external.reasoningDisplayId : thinking.effective}
                    title={liveEffortLabel ?? ''}
                    disabled={!usesExternal && !thinking.loaded && !thinking.refreshing}
                    refreshing={!usesExternal && thinking.refreshing}
                    onSelect={value => usesExternal
                      ? external.selectReasoning(value)
                      : onThinkingLevelChange(value as ThinkingLevel)}
                    pending={effortPending}
                    serviceTiers={usesExternal ? external.serviceTiers : []}
                    activeServiceTier={usesExternal ? external.activeServiceTier : null}
                    onCycleServiceTier={external.cycleServiceTier}
                  />
                )}
              </div>
            </>
          )
        })(),
        document.body,
      )}
    </div>
  )
}

function AgentOption({
  label,
  title,
  icon,
  active,
  disabled,
  onSelect,
}: {
  label: string
  title?: string
  icon: ReactNode
  active: boolean
  disabled: boolean
  onSelect: () => void
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={active}
      aria-label={label}
      disabled={disabled}
      title={title ?? label}
      onClick={onSelect}
      className={`kv-agent-picker__agent${active ? ' is-active' : ''}`}
    >
      <span className="kv-agent-picker__agent-icon">{icon}</span>
    </button>
  )
}

/** `active` 持续超过 `delayMs` 才变 true；变回 false 立即生效。用来压掉一闪而过的加载提示。 */
function useDelayedFlag(active: boolean, delayMs: number): boolean {
  const [shown, setShown] = useState(false)
  useEffect(() => {
    if (!active) {
      setShown(false)
      return
    }
    const timer = window.setTimeout(() => setShown(true), delayMs)
    return () => window.clearTimeout(timer)
  }, [active, delayMs])
  return active && shown
}

/** ACP 探测会拼出 `Grok 4.7 (grok-4.7)`；当去掉 ` (id)` 后在列表内仍唯一时，只展示干净的模型名，原始 id 放进 title。 */
function cleanExternalModelLabels(models: ExternalModelCatalog['models']): Map<string, string> {
  const stripped = models.map((item) => {
    const suffix = ` (${item.id})`
    const clean = item.label.endsWith(suffix) && item.label.length > suffix.length
      ? item.label.slice(0, -suffix.length).trim()
      : item.label
    return { id: item.id, raw: item.label, clean }
  })
  const counts = new Map<string, number>()
  for (const entry of stripped) {
    const key = entry.clean.toLowerCase()
    counts.set(key, (counts.get(key) ?? 0) + 1)
  }
  const map = new Map<string, string>()
  for (const entry of stripped) {
    const unique = (counts.get(entry.clean.toLowerCase()) ?? 0) === 1
    map.set(entry.id, unique ? entry.clean : entry.raw)
  }
  return map
}

function ExternalModelList({
  catalog,
  autoFocusSearch,
  searchPlaceholder,
  searchTrailing,
  onSelected,
}: {
  catalog: ExternalModelCatalog
  autoFocusSearch: boolean
  searchPlaceholder: string
  searchTrailing: ReactNode
  onSelected: () => void
}) {
  const t = useT()
  const zh = useLang() === 'zh'
  const [query, setQuery] = useState('')
  const searchRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const { models, loading, source, probeError } = catalog
  // 换代理时先有缓存快照（通常几十毫秒内到）：空窗口先留白，超过一小段时间仍在探测才显示提示，
  // 避免「正在探测」一闪而过。
  const probing = loading && models.length === 0
  const showProbing = useDelayedFlag(probing, 300)
  useAutoFocusSearch(autoFocusSearch, searchRef)
  useRevealCurrentRow(listRef)
  const displayLabels = useMemo(() => cleanExternalModelLabels(models), [models])
  const normalizedQuery = query.trim().toLowerCase()
  const visibleModels = useMemo(() => normalizedQuery
    ? models.filter((item) => {
      const display = displayLabels.get(item.id) ?? item.label
      return item.id.toLowerCase().includes(normalizedQuery)
        || item.label.toLowerCase().includes(normalizedQuery)
        || display.toLowerCase().includes(normalizedQuery)
    })
    : models, [displayLabels, models, normalizedQuery])

  // 仅当一部分（而非全部）模型支持 Ultrafast 时在行尾放一枚轻双闪电标，突出差异不喧宾夺主。
  const ultraCount = useMemo(
    () => models.filter((item) => (item.capabilities?.serviceTiers ?? []).some((tier) => isUltrafastTier(tier.id))).length,
    [models],
  )
  const showUltraHint = ultraCount > 0 && ultraCount < models.length

  const select = (item: (typeof models)[number]) => {
    catalog.selectModel(item)
    onSelected()
  }

  return (
    <>
      <ModelSearchField
        value={query}
        onChange={setQuery}
        inputRef={searchRef}
        placeholder={searchPlaceholder}
        trailing={searchTrailing}
        onSubmit={() => { if (visibleModels[0]) select(visibleModels[0]) }}
      />
      {source === 'fallback' && !loading && (
        <div className="kv-agent-picker__fallback">
          <span>{t.chatRuntimeProbeFailed}</span>
          <button type="button" className="kv-agent-picker__fallback-retry" onClick={() => catalog.reload(true)}>
            {t.chatRetry}
          </button>
        </div>
      )}
      {source === 'fallback' && !loading && probeError && (
        <p className="mx-2 mb-2 break-words text-[11px] text-neutral-500" role="status">{probeError}</p>
      )}
      <div ref={listRef} className="custom-scrollbar min-h-0 flex-1 overflow-y-auto px-1 pb-1">
        {models.length === 0 ? (
          probing && !showProbing ? null : (
            <div className={`kv-menu-row ${loading ? 'reasoning-shimmer-text' : 'text-neutral-500'}`}>
              {loading ? t.chatRuntimeProbingModels : t.chatRuntimeNoModels}
            </div>
          )
        ) : visibleModels.length === 0 ? (
          <div className="px-4 py-6 text-center text-[12px] text-neutral-500">{t.chatNoMatchingModels}</div>
        ) : (
          visibleModels.map((item, index) => {
            const selected = catalog.activeModelId === item.id
            const label = displayLabels.get(item.id) ?? item.label
            const textOnly = item.capabilities?.inputModalities && !item.capabilities.inputModalities.includes('image')
            const ultraTier = showUltraHint
              ? (item.capabilities?.serviceTiers ?? []).find((tier) => isUltrafastTier(tier.id))
              : undefined
            return (
              <div key={item.id} className={modelRowClass(Boolean(normalizedQuery) && index === 0, selected)}>
                <button
                  type="button"
                  aria-current={selected ? 'true' : undefined}
                  title={item.id !== label ? item.id : undefined}
                  onClick={() => select(item)}
                  className={modelRowButtonClass(selected)}
                >
                  <ModelIcon model={item.id} size={16} />
                  <span className="min-w-0 truncate">{label}</span>
                  {ultraTier && (
                    <span
                      className="kv-agent-picker__row-ultra"
                      title={ultraTier.description ?? formatServiceTierLabel(ultraTier.id, ultraTier.label)}
                    >
                      <DoubleZapIcon size={12} />
                    </span>
                  )}
                  {textOnly && (
                    <span className={`${ultraTier ? 'ml-1.5' : 'ml-auto'} shrink-0 text-[11px] font-normal text-neutral-400`}>
                      {zh ? '仅文本' : 'Text only'}
                    </span>
                  )}
                </button>
                <ModelRowCheck selected={selected} />
              </div>
            )
          })
        )}
      </div>
    </>
  )
}

export interface EffortStep {
  value: string
  label: string
  title?: string
  disabled: boolean
}

/**
 * 思考强度滑杆（一行）：左侧档位名，中间轨道按档位等距落点，右侧速度按钮（单档开关 / 多档按两下切 Ultrafast）；
 * 拖动时保留连续位置，标题记录最后进入吸附区的可用档位。松手后向该档位弹性归位，动画不参与提交。
 */
function EffortSlider({
  persistent,
  busy,
  steps,
  value,
  title,
  disabled,
  refreshing,
  onSelect,
  pending,
  serviceTiers,
  activeServiceTier,
  onCycleServiceTier,
}: {
  persistent?: PersistentPicker
  busy: boolean
  steps: EffortStep[]
  /** 当前所在档；null = 未落在任何档（Auto / CLI 默认）。 */
  value: string | null
  title: string
  disabled: boolean
  refreshing: boolean
  onSelect: (value: string) => void | Promise<void>
  /** 外部 CLI 首次探测中：档位未到，先占住底栏（空凹槽），到了再填，弹层不跳。 */
  pending: boolean
  serviceTiers: ExternalModelServiceTier[]
  activeServiceTier: ExternalModelServiceTier | null
  onCycleServiceTier: () => void
}) {
  const t = useT()
  const zh = useLang() === 'zh'
  const knobRef = useRef<HTMLSpanElement>(null)
  const dotRefs = useRef<(HTMLButtonElement | null)[]>([])
  type Drag = NonNullable<ReturnType<typeof beginEffortDrag>> & { pointer: number; onMode: boolean }
  // Pointerup can arrive before React paints the last move. Retain every
  // crossing synchronously, even for a quick reversal in a single frame.
  const gesture = useRef<Drag | null>(null)
  // Keep the release pose independent of provider writes. Persistent is a
  // real stop on the rail, but it never becomes a provider thinking level.
  const [contact, showContact] = useState<Drag | { ratio: number } | null>(null)
  const drag = contact && 'pointer' in contact ? contact : null
  const setDrag = (next: Drag) => {
    gesture.current = next
    showContact(next)
  }
  const finishDrag = (ratio: number) => {
    gesture.current = null
    showContact({ ratio })
  }
  type Landing = { index: number; awaiting: (string | null)[]; write?: 'queued' | Promise<void> }
  const [landing, setLanding] = useState<Landing | null>(null)
  const landedValue = landing && steps[landing.index]?.value

  // Revalidation can start under the pointer. Hold the release until the
  // same marks are verified. A different model or set of marks remounts
  // the control and discards the queued selection.
  useLayoutEffect(() => {
    if (landing?.write !== 'queued' || disabled || refreshing) return
    const step = steps[landing.index]
    const write = step.disabled ? undefined : onSelect(step.value) || undefined
    setLanding({ ...landing, write })
    if (write) {
      void write.then(
        () => setLanding(current => current?.write === write ? { ...current, write: undefined } : current),
        () => setLanding(current => current?.write === write ? null : current),
      )
    }
  }, [landing, disabled, refreshing, steps, onSelect])

  // Ignore acknowledgements of earlier drags. An unrelated selection or a
  // write that settled without being applied restores the host's value.
  useLayoutEffect(() => {
    if (!landing || landing.write === 'queued') return
    if (value === landedValue) {
      if (!landing.write && landing.awaiting.length) setLanding({ ...landing, awaiting: [] })
      return
    }
    if (!landing.awaiting.includes(value)) {
      setLanding(null)
      return
    }
    if (landing.write) return
    const timer = window.setTimeout(() => setLanding(null), 2000)
    return () => window.clearTimeout(timer)
  }, [value, landing, landedValue])
  const hasSpeed = serviceTiers.length > 0
  if (steps.length === 0 && !hasSpeed && !persistent?.active) {
    if (!pending) return null
    return (
      <div className="kv-agent-picker__effort" aria-hidden="true">
        <span className="kv-effort__value" />
        <div className="kv-effort__track is-placeholder" />
      </div>
    )
  }

  const modeIndex = persistent ? steps.length : -1
  const modeLocked = !!(persistent?.restriction || busy || persistent?.running)
  const locked = disabled || !!(persistent?.active && modeLocked)
  const { stops, end: effortEnd } = effortStops(steps, !!persistent, modeLocked)
  const count = stops.length
  const valueIndex = value == null ? -1 : steps.findIndex((step) => step.value === value)
  const selectedIndex = persistent?.active ? modeIndex : landing?.index ?? valueIndex
  const shownIndex = drag?.index ?? selectedIndex
  const continuous = !!persistent && shownIndex === modeIndex
  const firstEnabledIndex = stops.findIndex((step) => !step.disabled)
  const tabStopIndex = shownIndex >= 0 && !stops[shownIndex]?.disabled ? shownIndex : firstEnabledIndex
  const persistentTip = persistent?.restriction ? t[persistent.restriction]
    : persistent?.running ? t.chatPersistentRunning
    : busy ? t.chatPersistentBusy
    : persistent?.active ? t.chatPersistentOff : t.chatPersistentDescription
  const shownTitle = continuous ? 'Persistent' : drag || landing ? steps[shownIndex]?.label ?? title : title
  const mark = stops[shownIndex]?.ratio ?? 0
  const ratio = contact?.ratio ?? mark

  const paintLevel = continuous ? 'persistent' : steps[shownIndex]?.value

  const release = (index: number) => {
    if (locked || !stops[index] || stops[index].disabled) return
    if (persistent && persistent.active !== (index === modeIndex)) persistent.toggle()
    if (index === modeIndex || steps[index].value === (landedValue ?? value)) return
    const awaiting = new Set(landing?.awaiting)
    awaiting.add(value)
    if (landedValue) awaiting.add(landedValue)
    setLanding({ index, awaiting: [...awaiting], write: 'queued' })
  }

  const cancelDrag = (pointer: number) => {
    const active = gesture.current
    if (!active || pointer !== active.pointer) return
    finishDrag(active.ratio)
  }

  const moveBy = (delta: number) => {
    const focusedIndex = dotRefs.current.findIndex((node) => node === document.activeElement)
    let index = shownIndex >= 0 && !stops[shownIndex]?.disabled
      ? shownIndex
      : (focusedIndex >= 0 ? focusedIndex : (delta > 0 ? -1 : count))
    do { index += delta } while (index >= 0 && index < count && stops[index].disabled)
    if (index < 0 || index >= count) return
    release(index)
    dotRefs.current[index]?.focus()
  }

  const activeIndex = activeServiceTier
    ? serviceTiers.findIndex((tier) => tier.id === activeServiceTier.id)
    : -1
  const nextTier = activeIndex + 1 < serviceTiers.length ? serviceTiers[activeIndex + 1] : null
  const activeTierLabel = activeServiceTier
    ? formatServiceTierLabel(activeServiceTier.id, activeServiceTier.label)
    : null
  const nextTierLabel = nextTier ? formatServiceTierLabel(nextTier.id, nextTier.label) : null
  const ultrafastOn = isUltrafastTier(activeServiceTier?.id)
  const speedTooltip = hasSpeed
    ? activeServiceTier
      ? (zh
        ? `${t.chatFastMode}：${activeTierLabel}${activeServiceTier.description ? `（${activeServiceTier.description}）` : ''} · ${nextTierLabel ? `再点切换 ${nextTierLabel}` : '再点关闭'}`
        : `${t.chatFastMode}: ${activeTierLabel}${activeServiceTier.description ? ` (${activeServiceTier.description})` : ''} · ${nextTierLabel ? `click for ${nextTierLabel}` : 'click to turn off'}`)
      : (zh
        ? `${t.chatFastMode}（${serviceTiers.map((tier) => formatServiceTierLabel(tier.id, tier.label)).join(' / ')}）：点击切换，计费与可用性取决于 CLI 账号`
        : `${t.chatFastMode} (${serviceTiers.map((tier) => formatServiceTierLabel(tier.id, tier.label)).join(' / ')}): click to cycle; pricing and availability depend on the CLI account`)
    : undefined

  const speedButton = hasSpeed && (
    <IconButton
      size="sm"
      variant="ghost"
      aria-pressed={activeServiceTier !== null}
      label={t.chatFastMode}
      title={speedTooltip}
      onClick={onCycleServiceTier}
    >
      {ultrafastOn
        ? <DoubleZapIcon size={15} className="kv-agent-picker__speed-icon" />
        : <Zap size={14} fill={activeServiceTier ? 'currentColor' : 'none'} className={activeServiceTier ? 'kv-agent-picker__speed-icon' : undefined} />}
    </IconButton>
  )

  return (
    <div className="kv-agent-picker__effort" data-persistent={continuous}
      style={effortPalette(paintLevel)}>
      {/* 一行：档位名（定宽，换档时轨道不跳）→ 滑杆 → 速度图标（单档开关 / 多档循环）。 */}
      <span className={`kv-effort__value${continuous || count > 0 ? '' : ' kv-effort__value--solo'}`}
        title={continuous ? persistentTip : count > 0 ? `${t.chatThinkingEffort}${zh ? '：' : ': '}${shownTitle}` : t.chatFastMode}
        aria-live="polite">
        <span className="kv-effort__value-text">
          {continuous || count > 0 ? shownTitle : (activeTierLabel ?? t.chatFastMode)}
        </span>
      </span>
      {count > 0 && (
        <div
          role="group"
          aria-label={t.chatThinkingEffort}
          aria-disabled={locked || undefined}
          aria-busy={refreshing || undefined}
          className={`kv-effort__track${continuous ? ' kv-effort__continuous' : ''}${drag ? ' is-dragging' : ''}${locked ? ' is-disabled' : ''}`}
          onPointerDown={(event) => {
            if (gesture.current || locked || event.button !== 0) return
            const onMode = !!dotRefs.current[modeIndex]?.contains(event.target as Node)
            if (onMode && modeLocked) return
            // Measure once so rapid pointer samples never force a layout.
            const rect = event.currentTarget.getBoundingClientRect()
            const knob = knobRef.current?.getBoundingClientRect()
            const grabbed = knob && knob.width > 0 && event.clientX >= knob.left && event.clientX <= knob.right
            const offset = grabbed ? event.clientX - knob.left - knob.width / 2 : 0
            const rail = { start: rect.left + TRACK_INSET + offset, travel: Math.max(1, rect.width - 2 * TRACK_INSET) }
            // Crossing the gap keeps pointer capture. A new press on the
            // empty surface must not accidentally enable a different mode.
            if (persistent && !grabbed && !onMode && event.clientX > rail.start + rail.travel * effortEnd + TRACK_INSET) return
            const grip = beginEffortDrag(stops, modeIndex, rail.start, rail.travel,
              event.clientX, event.timeStamp, grabbed ? shownIndex : -1)
            if (!grip) return
            event.preventDefault()
            event.currentTarget.setPointerCapture?.(event.pointerId)
            setDrag({ ...grip, pointer: event.pointerId, onMode })
          }}
          onPointerMove={(event) => {
            const active = gesture.current
            if (!active || event.pointerId !== active.pointer) return
            // A fast turn can cross a mark and come back in one frame.
            // Process the crossings in order and paint only the last sample.
            for (const sample of event.nativeEvent.getCoalescedEvents?.() ?? []) {
              active.sample(sample.clientX, sample.timeStamp ?? event.timeStamp)
            }
            const point = active.sample(event.clientX, event.timeStamp)
            if (point.index !== active.index || point.ratio !== active.ratio) setDrag({ ...active, ...point })
          }}
          onPointerUp={(event) => {
            const active = gesture.current
            if (!active || event.pointerId !== active.pointer) return
            const point = active.sample(event.clientX, event.timeStamp, true)
            finishDrag(point.ratio)
            if (locked || stops[point.index]?.disabled) return
            if (!point.moved && active.onMode && persistent?.active) persistent.toggle()
            else release(point.index)
            dotRefs.current[point.index]?.focus({ preventScroll: true })
          }}
          onPointerCancel={event => cancelDrag(event.pointerId)}
          onLostPointerCapture={event => cancelDrag(event.pointerId)}
          onKeyDown={(event) => {
            if (event.key === 'Escape' && gesture.current) {
              event.preventDefault()
              event.stopPropagation()
              cancelDrag(gesture.current.pointer)
              return
            }
            if (locked || drag) return
            if (event.key === 'ArrowRight') { event.preventDefault(); moveBy(1) }
            if (event.key === 'ArrowLeft') { event.preventDefault(); moveBy(-1) }
          }}
        >
          <EffortTrack ratio={ratio} mark={mark} held={drag != null} automatic={shownIndex < 0}
            level={paintLevel} stops={stops} effortEnd={effortEnd} knobRef={knobRef}
            knobIcon={continuous && <PersistentMark running={persistent?.running} />} />
          {steps.map((step, index) => (
            <button
              key={step.value}
              ref={(node) => { dotRefs.current[index] = node }}
              type="button"
              role="menuitemradio"
              aria-checked={!persistent?.active && index === valueIndex}
              aria-label={step.label}
              title={step.title ?? step.label}
              disabled={locked || step.disabled}
              tabIndex={!locked && index === tabStopIndex ? 0 : -1}
              // 指针操作由轨道统一处理（连续预览、松手提交）；这里只接键盘触发的 click。
              onClick={(event) => {
                if (event.detail !== 0 || drag) return
                release(index)
              }}
              className="kv-effort__dot"
              style={{ left: stepPosition(stops[index].ratio) }}
            />
          ))}
          {persistent && (
            <span className="kv-effort__infinity" style={{ ...effortPalette('persistent'), left: stepPosition(1) }}>
              <IconButton ref={node => { dotRefs.current[modeIndex] = node }}
                shape="circle" size="sm" variant="ghost" label={t.chatPersistentToggle}
                aria-pressed={persistent.active} title={persistentTip} aria-description={persistentTip}
                disabled={modeLocked || disabled}
                onClick={event => { if (event.detail === 0 && !drag) persistent.toggle() }}>
                {!continuous && <InfinityIcon className="kv-effort__mode-icon" aria-hidden="true" strokeWidth={2.2} />}
              </IconButton>
            </span>
          )}
        </div>
      )}
      {speedButton}
    </div>
  )
}

export const AgentModelPicker = memo(AgentModelPickerBase)
