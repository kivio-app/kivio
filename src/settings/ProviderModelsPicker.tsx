import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { ChevronDown, Minus, Plus, RefreshCw, X } from 'lucide-react'
import type { ModelProvider } from '../api/tauri'
import { Button, IconButton } from '../components/Button'
import { Modal } from '../components/Modal'
import { ModelIcon } from '../components/ModelIcon'
import {
  providerCatalogConnections, providerConnectionLabel, providerEnabledModelIds,
  providerModelLabel, providerProtocolLabel, providerSourceModelInfo,
} from '../data/modelCatalog'
import { providerModelDatabaseId } from '../data/modelMatching'
import { useModelDatabase } from '../data/useModelDatabase'
import { Checkbox, Input, SearchInput, Select } from './public/controls'
import type { ProviderCatalogStatus } from './useProviderCatalogController'

type Lang = 'zh' | 'en'

export type ProviderModelsPickerLabels = {
  title: string
  searchPlaceholder: string
  fetchModels: string
  fetching: string
  addModel: string
  manualAddModel: string
  noModels: string
  noSearchResults: string
  enabled: string
  addAllModels: string
  close: string
}

type ProviderModelsPickerProps = {
  provider: ModelProvider
  lang: Lang
  labels: ProviderModelsPickerLabels
  fetching: boolean
  groupExpansion?: Map<string, boolean>
  getStatus?: (connectionId?: string) => ProviderCatalogStatus | undefined
  onClose: () => void
  onFetch: (connectionId?: string) => void
  onAdd: (model: string, connectionId?: string, confirmChat?: boolean) => void
  onAddAll: (models: string[], connectionId?: string) => void
  onRemove: (model: string, connectionId?: string) => void
}

const modelKey = (model: string) => model.toLowerCase()

function uniqSortedModels(models: string[]): string[] {
  const unique = new Map<string, string>()
  for (const model of models) {
    if (model.trim() && !unique.has(modelKey(model))) unique.set(modelKey(model), model)
  }
  return [...unique.values()].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: 'base' }))
}

export function ProviderModelsPicker({
  provider, lang, labels, fetching, groupExpansion, getStatus, onClose, onFetch, onAdd, onAddAll, onRemove,
}: ProviderModelsPickerProps) {
  const { revision } = useModelDatabase()
  const titleId = useId()
  const manualId = useId()
  const manualButton = useRef<HTMLButtonElement>(null)
  const zh = lang === 'zh'
  const [query, setQuery] = useState('')
  const [searchFolded, setSearchFolded] = useState<Set<string>>(new Set())
  const [openGroups, setOpenGroups] = useState(() => new Map(groupExpansion))
  const [manualOpen, setManualOpen] = useState(false)
  const [manualValue, setManualValue] = useState('')
  const [manualConnection, setManualConnection] = useState('')
  const [confirmChat, setConfirmChat] = useState(false)

  // 打开即更新各来源；勾选、折叠和搜索不会触发重新拉取。
  useEffect(() => {
    onFetch()
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 只在挂载时刷新。
  }, [])

  const connections = provider.request?.oauth ? undefined : provider.connections
  const refreshable = new Set(providerCatalogConnections(provider).map(connection => connection.id))
  const groups = useMemo(() => {
    const sources = connections?.length ? connections : [undefined]
    return sources.map((connection, index) => {
      const id = connection?.id ?? ''
      const enabled = providerEnabledModelIds(provider, connection)
      const context = { baseUrl: connection?.baseUrl?.trim() || provider.baseUrl, request: provider.request }
      const available = connection?.availableModels ?? provider.availableModels
      const label = connection ? providerConnectionLabel(connections ?? [], index) : provider.name || provider.id
      return {
        id, connection, label, enabled: new Set(enabled.map(modelKey)),
        models: uniqSortedModels([...available, ...enabled]).map(model => {
          const info = providerSourceModelInfo(model, provider, connection)
          const databaseId = providerModelDatabaseId(model, context)
          const name = connection?.modelOverrides?.[model]?.displayName
            ?? connection?.modelOverrides?.[model]?.advertisedDisplayName
            ?? (databaseId !== model ? info.displayName : undefined)
            ?? providerModelLabel(model, provider)
          return { model, name, databaseId, info }
        }),
      }
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 模型数据库修订会更新显示名称。
  }, [connections, provider, revision])
  const defaultGroup = groups.find(group => group.connection?.enabled !== false && group.models.length > 0)
    ?? groups.find(group => group.connection?.enabled !== false) ?? groups[0]
  const sourceForManual = groups.find(group => group.id === manualConnection) ?? defaultGroup
  const q = query.trim().toLowerCase()
  const filtered = groups.map(group => ({
    ...group,
    matching: !q || group.label.toLowerCase().includes(q) ? group.models : group.models.filter(row => (
      row.model.toLowerCase().includes(q) || row.name.toLowerCase().includes(q)
    )),
  })).filter(group => !q || group.matching.length > 0)

  const submitManual = () => {
    const model = manualValue.trim()
    if (!model) return
    onAdd(model, sourceForManual.id || undefined, confirmChat)
    const key = JSON.stringify([provider.id, sourceForManual.id])
    groupExpansion?.set(key, true)
    setOpenGroups(current => new Map(current).set(key, true))
    setManualValue('')
    setConfirmChat(false)
    setManualOpen(false)
    manualButton.current?.focus()
  }

  return (
    <Modal
      onClose={onClose}
      className="kv-model-picker kv-model-picker--sources"
      ariaLabelledBy={titleId}
      initialFocusSelector=".kv-model-picker-search input"
    >
      <div className="kv-model-picker-header">
        <div className="kv-model-picker-title-row">
          <h3 id={titleId} className="kv-model-picker-title">{labels.title}</h3>
          <span className="kv-tag tabular-nums">{groups.reduce((total, group) => total + group.enabled.size, 0)}</span>
        </div>
        <IconButton size="xs" onClick={onClose} label={labels.close}><X size={14} /></IconButton>
      </div>

      <div className="kv-model-picker-toolbar">
        <SearchInput className="kv-model-picker-search" value={query} onChange={value => { setQuery(value); setSearchFolded(new Set()) }}
          placeholder={labels.searchPlaceholder} aria-label={labels.searchPlaceholder} clearLabel={zh ? '清空' : 'Clear'} />
        <IconButton size="sm" onClick={() => onFetch()} disabled={fetching || (!!connections?.length && !refreshable.size)}
          label={fetching ? labels.fetching : labels.fetchModels}>
          <RefreshCw size={14} className={fetching ? 'animate-spin' : ''} />
        </IconButton>
        <IconButton
          ref={manualButton}
          size="sm"
          label={labels.manualAddModel}
          aria-expanded={manualOpen}
          aria-controls={manualOpen ? manualId : undefined}
          onClick={() => {
            // 刷新可能改变默认展开的分组；正在填写的模型始终跟随打开表单时的来源。
            if (!manualOpen) setManualConnection(sourceForManual.id)
            setManualOpen(!manualOpen)
          }}
        >
          <Plus size={14} strokeWidth={2.25} />
        </IconButton>
      </div>

      {manualOpen && (
        <div id={manualId} className="kv-model-picker-manual">
          <Input autoFocus className="min-w-0 flex-[1_1_10rem]" value={manualValue} onChange={setManualValue} placeholder={labels.manualAddModel}
            aria-label={labels.manualAddModel} mono onKeyDown={event => {
              if (event.key === 'Enter' && !event.nativeEvent.isComposing && event.keyCode !== 229) submitManual()
            }} />
          {(connections?.length ?? 0) > 1 && <Select size="sm" className="min-w-0 max-w-full flex-[1_1_8rem]" value={sourceForManual.id} onChange={setManualConnection}
            options={groups.map(group => ({ value: group.id, label: group.label }))}
            ariaLabel={zh ? '模型来源' : 'Model source'} />}
          <Checkbox checked={confirmChat} onChange={setConfirmChat}>{zh ? '确认支持对话' : 'Confirm chat support'}</Checkbox>
          <Button size="sm" disabled={!manualValue.trim()} onClick={submitManual}>{labels.addModel}</Button>
        </div>
      )}

      <div className="kv-model-picker-body custom-scrollbar">
        {filtered.length === 0 && <p className="kv-model-picker-empty">{labels.noSearchResults}</p>}
        {filtered.map(group => {
          const sourceId = group.id || undefined
          const key = JSON.stringify([provider.id, group.id])
          const open = q ? !searchFolded.has(key) : (openGroups.get(key) ?? group.id === defaultGroup.id)
          const status = getStatus?.(sourceId)
          const addable = group.matching.filter(({ model }) => !group.enabled.has(modelKey(model))).map(({ model }) => model)
          const protocol = providerProtocolLabel(provider, group.connection, lang)
          return (
            <section key={key} aria-label={group.label} className="kv-model-picker-group">
              <div className="kv-model-picker-group-head">
                <button type="button" className="kv-model-picker-group-toggle" aria-expanded={open}
                  onClick={() => {
                    if (q) {
                      const next = new Set(searchFolded)
                      if (open) next.add(key)
                      else next.delete(key)
                      setSearchFolded(next)
                      return
                    }
                    groupExpansion?.set(key, !open)
                    setOpenGroups(current => new Map(current).set(key, !open))
                  }}>
                  <ChevronDown size={14} aria-hidden="true" className={open ? 'kv-model-picker-chevron open' : 'kv-model-picker-chevron'} />
                  <span className="kv-model-picker-group-name" title={group.label}>{group.label}</span>
                  <span className="kv-tag kv-model-picker-protocol" title={protocol}>{protocol}</span>
                  {group.connection?.enabled === false && <span className="kv-tag">{zh ? '已停用' : 'Disabled'}</span>}
                  <span className="kv-tag tabular-nums">{group.matching.length}</span>
                </button>
                {sourceId && <IconButton size="sm" disabled={fetching || !refreshable.has(sourceId)}
                  onClick={() => onFetch(sourceId)} label={labels.fetchModels + ' · ' + group.label}>
                  <RefreshCw size={14} className={status?.kind === 'fetching' ? 'animate-spin' : ''} />
                </IconButton>}
                {addable.length > 0 && <IconButton size="sm" label={labels.addAllModels + (sourceId ? ' · ' + group.label : '')}
                  onClick={() => onAddAll(addable, sourceId)}><Plus size={14} strokeWidth={2.25} /></IconButton>}
              </div>
              {status?.kind === 'fetching' && <p className="kv-model-picker-status" role="status">{labels.fetching}</p>}
              {status?.kind === 'failed' && <p className="kv-model-picker-status kv-model-picker-status--error" role="status">{status.message}</p>}
              {open && (
                <ul className="kv-model-picker-list">
                  {group.matching.length === 0 && status?.kind !== 'fetching' && <li className="kv-model-picker-empty">{labels.noModels}</li>}
                  {group.matching.map(({ model, name, databaseId, info }) => {
                    const checked = group.enabled.has(modelKey(model))
                    const unknown = info.supportsChat !== true && (!info.purpose || info.purpose === 'unknown')
                    const modelProtocol = providerProtocolLabel(provider, group.connection, lang, model)
                    return (
                      <li key={model} className="kv-model-picker-row">
                        <ModelIcon model={databaseId} size={16} />
                        <span className="kv-model-picker-row-name" title={model}>{name}</span>
                        <span className="kv-tag kv-model-picker-protocol" title={modelProtocol}>{modelProtocol}</span>
                        {checked && <span className="kv-tag ok">{labels.enabled}</span>}
                        {unknown && <Button size="sm" variant="ghost" onClick={() => onAdd(model, sourceId, true)}
                          aria-label={(zh ? '确认支持对话 ' : 'Confirm chat support for ') + model}>
                          {zh ? '确认可对话' : 'Confirm chat'}
                        </Button>}
                        <IconButton size="sm" variant={checked ? 'danger' : 'default'}
                          onClick={() => checked ? onRemove(model, sourceId) : onAdd(model, sourceId)}
                          label={(checked ? (zh ? '移除 ' : 'Remove ') : (zh ? '添加 ' : 'Add ')) + model}>
                          {checked ? <Minus size={14} /> : <Plus size={14} strokeWidth={2.25} />}
                        </IconButton>
                      </li>
                    )
                  })}
                </ul>
              )}
            </section>
          )
        })}
      </div>
    </Modal>
  )
}
