import { Button, IconButton } from '../components/Button'
import { providerModelLabel } from '../data/modelCatalog'
import { memo, useCallback, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { Bookmark, Check, ChevronDown, ChevronRight, Search, Star, X } from 'lucide-react'
import { useT } from '../components/i18n'
import { ModelIcon } from '../components/ModelIcon'
import {
  modelConnectionLabel,
  favKey,
  modelRowButtonClass,
  modelRowClass,
  useAutoFocusSearch,
  useBuiltinModelCatalog,
  useRevealCurrentRow,
  type BuiltinModelCatalog,
  type CatalogModel,
  type CatalogProvider,
} from './builtinModelCatalog'
import { useModelPickerPosition } from './modelPickerPosition'
import { chatTitlebarPillButtonClass } from './platform'
import { usePopoverMenu } from './usePopoverMenu'

interface ModelSelectorProps {
  currentProviderId: string
  currentModel: string
  currentConnectionId?: string | null
  onModelChange: (providerId: string, model: string, connectionId?: string) => void
  /** Escape clipping when hosted inside a scrollable tool panel. */
  portal?: boolean
  /** Compact size for narrow toolbars (e.g. side-ask composer footer). */
  size?: 'default' | 'sm'
}

/** 行尾的选中对勾：固定占位，名字不随选中跳动。 */
export function ModelRowCheck({ selected }: { selected: boolean }) {
  return (
    <span className="grid size-6 shrink-0 place-items-center" aria-hidden="true">
      {selected && <Check size={14} strokeWidth={2.2} className="text-[var(--accent)]" />}
    </span>
  )
}

/** 模型多时出现的搜索框。贴在 4px 内边距的弹层顶部，分隔线通栏。 */
export function ModelSearchField({
  value,
  onChange,
  onSubmit,
  inputRef,
  placeholder,
  trailing,
  compact = false,
}: {
  value: string
  onChange: (value: string) => void
  onSubmit: () => void
  inputRef?: RefObject<HTMLInputElement>
  placeholder: string
  /** 搜索框右侧的附加信息（如「已绑定」标记）。 */
  trailing?: ReactNode
  /** 表单弹层等紧凑上下文：收紧高度与左右留白以对齐下方列表项。 */
  compact?: boolean
}) {
  const t = useT()
  return (
    <div className={compact
      ? 'mb-1 flex h-[34px] shrink-0 items-center gap-2 border-b border-[var(--theme-surface-border)] px-2.5 text-neutral-400 dark:text-neutral-500'
      : '-mx-1 -mt-1 mb-1 flex min-h-9 shrink-0 items-center gap-2 border-b border-[var(--theme-surface-border)] px-3 py-1 text-neutral-400 dark:text-neutral-500'}
    >
      <Search size={compact ? 13 : 14} strokeWidth={1.85} className="shrink-0" aria-hidden="true" />
      <input
        ref={inputRef}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          // IME 合成中（中/日/韩输入法按回车上屏）跳过。WebKit（Tauri macOS）里上屏那次回车的
          // isComposing 已是 false，只剩 keyCode 229 可认；漏掉它就会把上屏当成「选中首项」并关掉弹层。
          if (event.nativeEvent.isComposing || event.keyCode === 229) return
          // 有搜索词时 Esc 先清空，不直接关掉整个弹层。
          if (event.key === 'Escape' && value) {
            event.preventDefault()
            event.stopPropagation()
            onChange('')
            return
          }
          if (event.key !== 'Enter') return
          event.preventDefault()
          onSubmit()
        }}
        placeholder={placeholder}
        aria-label={placeholder}
        className={`min-w-0 flex-1 border-0 bg-transparent ${compact ? 'text-[12.5px]' : 'text-[0.8125rem]'} text-[var(--text)] outline-none placeholder:text-neutral-400 dark:placeholder:text-neutral-500`}
        data-tauri-drag-region="false"
      />
      {value && (
        <button
          type="button"
          onClick={() => {
            onChange('')
            inputRef?.current?.focus({ preventScroll: true })
          }}
          aria-label={t.chatClearSearch}
          title={t.chatClearSearch}
          data-menu-skip=""
          data-tauri-drag-region="false"
          className="grid size-5 shrink-0 place-items-center rounded-full text-neutral-400 transition-colors hover:bg-[color-mix(in_srgb,var(--text)_8%,transparent)] hover:text-[var(--text)] dark:text-neutral-500"
        >
          <X size={12} strokeWidth={2.2} aria-hidden="true" />
        </button>
      )}
      {trailing}
    </div>
  )
}

type ModelRow = CatalogModel & { provider: CatalogProvider['provider'] }
type ModelSelection = (providerId: string, model: string, connectionId?: string) => boolean

/** 保留重名连接的序号，长备注在窄窗口省略时仍能区分。 */
function SourceLabel({ text, connectionNumber }: { text: string; connectionNumber?: number }) {
  const ordinal = connectionNumber ? ` (Key ${connectionNumber})` : ''
  if (!ordinal || !text.endsWith(ordinal)) return <span className="block min-w-0 truncate">{text}</span>
  return (
    <span className="flex min-w-0 gap-1">
      <span className="min-w-0 truncate">{text.slice(0, -ordinal.length)}</span>
      <span className="shrink-0">{ordinal.trim()}</span>
    </span>
  )
}

/** 单选、多选和换模型入口用同一份目录、来源提示与收藏交互。 */
export function BuiltinModelList({
  catalog,
  currentProviderId,
  currentModel,
  currentConnectionId,
  providerLocked = false,
  onSelect,
  autoFocusSearch = false,
  alwaysShowSearch = false,
  searchPlaceholder,
  searchTrailing,
  leadingRow,
  compactSearch = false,
  isModelSelected,
  canSelectModel,
}: {
  catalog: BuiltinModelCatalog
  currentProviderId: string
  currentModel: string
  currentConnectionId?: string | null
  providerLocked?: boolean
  onSelect: (providerId: string, model: string, connectionId?: string) => void
  autoFocusSearch?: boolean
  alwaysShowSearch?: boolean
  searchPlaceholder?: string
  searchTrailing?: ReactNode
  leadingRow?: ReactNode
  compactSearch?: boolean
  isModelSelected?: ModelSelection
  canSelectModel?: ModelSelection
}) {
  const t = useT()
  const [query, setQuery] = useState('')
  const [providerExpanded, setProviderExpanded] = useState<Record<string, boolean>>({})
  const providerButtons = useRef(new Map<string, HTMLButtonElement>())
  const searchRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const { visibleProviders, favoriteEntries, favoriteProviderIds, toggleFavorite, toggleProviderFavorite } = catalog
  const activeProvider = visibleProviders.find(entry => entry.provider.id === currentProviderId)
  const initialProviderId = activeProvider?.provider.id ?? visibleProviders[0]?.provider.id
  const activeModel = activeProvider?.models.find(choice => choice.model === currentModel
    && (!currentConnectionId || choice.connectionId === currentConnectionId))
  const totalModels = visibleProviders.reduce((sum, entry) => sum + entry.models.length, 0)
  const showSearch = alwaysShowSearch || query.length > 0 || totalModels > 8 || visibleProviders.length > 1
    || visibleProviders.some(entry => entry.models.some(model => model.connectionId))
  useAutoFocusSearch(autoFocusSearch && showSearch, searchRef)

  const normalizedQuery = query.trim().toLowerCase()
  const keyMatch = normalizedQuery.match(/(?:^|\s)key\s*(\d+)(?=\s|$)/)
  const keyNumber = keyMatch ? Number(keyMatch[1]) : undefined
  const queryTerms = (keyMatch ? normalizedQuery.replace(keyMatch[0], ' ') : normalizedQuery).split(/\s+/).filter(Boolean)
  const searching = normalizedQuery.length > 0
  useRevealCurrentRow(listRef, searching ? undefined : activeModel)
  const allRows = useMemo(() => visibleProviders.flatMap(({ provider, models }) => models.map(model => ({ ...model, provider }))), [visibleProviders])
  const results = searching ? allRows.filter(row => {
    if (keyNumber !== undefined && row.connectionNumber !== keyNumber) return false
    const text = [row.provider.name, row.model, providerModelLabel(row.model, row.provider), row.connectionLabel,
      row.protocol?.replaceAll('_', ' ')].join(' ').toLowerCase()
    return queryTerms.every(term => text.includes(term))
  }) : []
  const isSelectable = (row: ModelRow) => (!providerLocked || row.provider.id === currentProviderId)
    && (canSelectModel?.(row.provider.id, row.model, row.connectionId) ?? true)
  const firstResult = results.find(isSelectable)
  const favoriteModelKeys = new Set(favoriteEntries.map(row => favKey(row.providerId, row.model, row.connectionId)))
  const providerById = new Map(visibleProviders.map(entry => [entry.provider.id, entry.provider]))

  const selectRow = (row: ModelRow) => {
    if (!isSelectable(row)) return
    const { provider, model, connectionId } = row
    if (connectionId) onSelect(provider.id, model, connectionId)
    else onSelect(provider.id, model)
  }

  const renderModelRow = (row: ModelRow, showProvider = false, inFavorites = false) => {
    const { provider, model, connectionId, connectionLabel } = row
    const key = favKey(provider.id, model, connectionId)
    const current = provider.id === currentProviderId && model === activeModel?.model && connectionId === activeModel?.connectionId
    const selected = isModelSelected?.(provider.id, model, connectionId) ?? current
    const isFav = favoriteModelKeys.has(key)
    const label = providerModelLabel(model, provider)
    const source = (showProvider ? [provider.name, connectionLabel] : [connectionLabel]).filter(Boolean).join(' · ')
    const description = [label, source].filter(Boolean).join(' · ')
    return (
      <div key={key} className={modelRowClass(row === firstResult, selected)}>
        <button
          type="button"
          aria-current={selected && current && !inFavorites ? 'true' : undefined}
          aria-pressed={isModelSelected ? selected : undefined}
          disabled={!isSelectable(row)}
          onClick={() => selectRow(row)}
          className={modelRowButtonClass(selected) + ' chat-builtin-model-row disabled:opacity-50'}
          title={[provider.name, connectionLabel, model].filter(Boolean).join(' · ')}
        >
          <ModelIcon model={model} size={16} />
          <span className="flex min-w-0 flex-1 flex-col py-0.5 text-left leading-tight">
            <span className="truncate">{label}</span>
            {source && (
              <span className="min-w-0 text-[0.85em] font-normal text-[var(--text-muted)]">
                <SourceLabel text={source} connectionNumber={row.connectionNumber} />
              </span>
            )}
          </span>
        </button>
        <IconButton
          size="xs"
          variant="ghost"
          tone={isFav ? 'warning' : 'default'}
          label={`${isFav ? t.chatUnfavorite : t.chatFavorite} · ${description}`}
          aria-pressed={isFav}
          onClick={() => {
            if (inFavorites) {
              const focusTarget = searchRef.current ?? providerButtons.current.get(provider.id)
              focusTarget?.focus({ preventScroll: true })
            }
            toggleFavorite(provider.id, model, connectionId, t.chatMessageSaveFailed)
          }}
          data-menu-skip=""
          data-tauri-drag-region="false"
        >
          <Star size={13} fill={isFav ? 'currentColor' : 'none'} aria-hidden="true" />
        </IconButton>
        <ModelRowCheck selected={selected} />
      </div>
    )
  }

  return (
    <>
      {showSearch && (
        <ModelSearchField
          value={query}
          onChange={setQuery}
          inputRef={searchRef}
          placeholder={searchPlaceholder ?? t.chatSearchModels}
          trailing={searchTrailing}
          compact={compactSearch}
          onSubmit={() => { if (firstResult) selectRow(firstResult) }}
        />
      )}
      <div ref={listRef} className="custom-scrollbar min-h-0 flex-1 overflow-y-auto px-1 pb-0.5">
        {searching ? results.map(row => renderModelRow(row, true)) : (
          <>
            {leadingRow}
            {favoriteProviderIds.some(id => providerById.has(id)) && (
              <div role="group" aria-label={`${t.chatFavorites} · ${t.chatOpenProviders}`} className="flex flex-wrap gap-1 px-1 py-1">
                {favoriteProviderIds.map(id => {
                  const provider = providerById.get(id)
                  if (!provider) return null
                  return (
                    <div key={id} className="min-w-0 max-w-full">
                      <Button size="sm" variant="ghost" fullWidth title={provider.name} onClick={() => {
                        setProviderExpanded(value => ({ ...value, [id]: true }))
                        const heading = providerButtons.current.get(id)
                        const list = listRef.current
                        heading?.focus({ preventScroll: true })
                        if (heading && list) {
                          const row = heading.getBoundingClientRect()
                          const bounds = list.getBoundingClientRect()
                          if (row.top < bounds.top) list.scrollTop += row.top - bounds.top
                          else if (row.bottom > bounds.bottom) list.scrollTop += row.bottom - bounds.bottom
                        }
                      }}>
                        <Bookmark size={12} className="shrink-0 text-[var(--accent)]" fill="currentColor" aria-hidden="true" />
                        <span className="truncate">{provider.name}</span>
                      </Button>
                    </div>
                  )
                })}
              </div>
            )}
            {favoriteEntries.length > 0 && (
              <div role="group" aria-label={t.chatFavorites} className="mb-1">
                <div className="flex items-center gap-1 px-2 py-1 text-[0.75rem] text-[var(--text-muted)]">
                  <Star size={11} fill="currentColor" className="text-warning" aria-hidden="true" />
                  {t.chatFavorites}
                </div>
                {favoriteEntries.map(row => {
                  const provider = providerById.get(row.providerId)
                  return provider ? renderModelRow({ ...row, provider }, true, true) : null
                })}
              </div>
            )}
            {visibleProviders.map(({ provider, models }) => {
              const expanded = providerExpanded[provider.id] ?? provider.id === initialProviderId
              const favored = favoriteProviderIds.includes(provider.id)
              return (
                <div role="group" aria-label={provider.name} key={provider.id}>
                  <div className={modelRowClass()}>
                    <button
                      ref={node => {
                        if (node) providerButtons.current.set(provider.id, node)
                        else providerButtons.current.delete(provider.id)
                      }}
                      type="button"
                      aria-expanded={expanded}
                      onClick={() => setProviderExpanded(value => ({ ...value, [provider.id]: !expanded }))}
                      title={provider.name}
                      className="kv-menu-row min-w-0 flex-1 font-medium"
                    >
                      {expanded ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
                      <span className="min-w-0 truncate">{provider.name}</span>
                    </button>
                    <IconButton
                      size="xs"
                      variant="ghost"
                      tone={favored ? 'accent' : 'default'}
                      label={`${favored ? t.chatUnfavorite : t.chatFavorite} · ${provider.name}`}
                      aria-pressed={favored}
                      onClick={() => toggleProviderFavorite(provider.id, t.chatMessageSaveFailed)}
                      data-menu-skip=""
                    >
                      <Bookmark size={13} fill={favored ? 'currentColor' : 'none'} aria-hidden="true" />
                    </IconButton>
                  </div>
                  {expanded && models.map(row => renderModelRow({ ...row, provider }))}
                </div>
              )
            })}
          </>
        )}
        {(visibleProviders.length === 0 || (searching && results.length === 0)) && (
          <div className="px-3 py-3 text-center text-[0.75rem] text-neutral-500">
            {catalog.status === 'failed' ? (
              <div className="flex flex-col items-center gap-2">
                {t.chatModelSettingsFailed}
                <Button size="sm" onClick={catalog.retry}>{t.chatRetry}</Button>
              </div>
            ) : catalog.status === 'loading' ? t.chatRuntimeFetching
              : searching ? t.chatNoMatchingModels : t.chatNoModels}
          </div>
        )}
      </div>
    </>
  )
}

function ModelSelectorBase({
  currentProviderId,
  currentModel,
  currentConnectionId,
  onModelChange,
  portal = false,
  size = 'default',
}: ModelSelectorProps) {
  const t = useT()
  const [open, setOpen] = useState(false)
  const [pointerOpened, setPointerOpened] = useState(false)
  const menuRef = useRef<HTMLDivElement>(null)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const closeMenu = useCallback(() => setOpen(false), [])
  usePopoverMenu(open, closeMenu, menuRef)
  const position = useModelPickerPosition(open, triggerRef, menuRef, 'down', portal)

  const catalog = useBuiltinModelCatalog(currentProviderId)
  const { currentProvider } = catalog
  const displayName = currentModel ? providerModelLabel(currentModel, currentProvider) : t.chatSelectModel
  // Tooltip 用模型原始元数据（服务商名 + 完整模型 ID），不截取 UI 上被省略的文本。
  const connectionLabel = modelConnectionLabel(currentProvider, currentConnectionId)?.label
  const tooltipText = currentProvider && currentModel
    ? [currentProvider.name, currentModel, connectionLabel].filter(Boolean).join(' · ')
    : (currentModel || '')

  const menu = open ? (
    <>
      <div className={portal ? 'fixed inset-0 z-[1000]' : 'fixed inset-0 z-10'} onClick={closeMenu} aria-hidden />
      <div ref={menuRef} role="dialog" aria-label={t.chatSelectModel} style={position} className={`chat-model-selector-menu chat-motion-popover kv-menu flex flex-col overflow-hidden ${portal ? 'fixed z-[1001]' : 'absolute z-20'}`}>
        <BuiltinModelList
          catalog={catalog}
          currentProviderId={currentProviderId}
          currentModel={currentModel}
          currentConnectionId={currentConnectionId}
          autoFocusSearch={pointerOpened}
          onSelect={(providerId, model, connectionId) => {
            if (connectionId) onModelChange(providerId, model, connectionId)
            else onModelChange(providerId, model)
            closeMenu()
            triggerRef.current?.focus({ preventScroll: true })
          }}
        />
      </div>
    </>
  ) : null

  return (
    <div className="relative max-w-full min-w-0" data-tauri-drag-region="false">
      <button
        ref={triggerRef}
        type="button"
        onClick={(event) => {
          if (open) {
            closeMenu()
            return
          }
          // detail 为 0 是键盘触发的 click（Enter / Space）。
          setPointerOpened(event.detail > 0)
          setOpen(true)
        }}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={tooltipText || undefined}
        className={size === 'sm'
          ? 'chat-titlebar-pill chat-titlebar-pill--card inline-flex h-[26px] max-w-full min-w-0 shrink-0 items-center gap-1 rounded-[7px] border border-transparent bg-transparent px-1.5 text-[12px]'
          : `${chatTitlebarPillButtonClass} max-w-full min-w-0`}
      >
        {currentModel && <ModelIcon model={currentModel} size={size === 'sm' ? 14 : 16} />}
        <span className={`chat-model-selector-label ${size === 'sm' ? 'max-w-[132px]' : 'max-w-[200px]'} truncate font-medium text-neutral-800`}>{displayName}</span>
        <ChevronDown size={size === 'sm' ? 13 : 15} className={`chat-model-selector-caret shrink-0 text-neutral-400 transition-transform ease-kv-standard ${open ? 'rotate-180' : ''}`} />
      </button>
      {portal ? createPortal(menu, triggerRef.current?.closest('dialog[open]') ?? document.body) : menu}
    </div>
  )
}

// memo：顶栏选择器，仅在 props 变化时重渲，避免 Chat 重渲时跟着白渲。
export const ModelSelector = memo(ModelSelectorBase)
