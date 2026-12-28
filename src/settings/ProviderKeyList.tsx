import { useEffect, useId, useRef, useState } from 'react'
import { Ellipsis, Eye, EyeOff, GripVertical, Link2, Plus, Trash2, X } from 'lucide-react'
import { api, providerAuthenticationReady, type ModelProvider, type ProviderApiFormat, type ProviderConnection } from '../api/tauri'
import { Button, IconButton } from '../components/Button'
import { Modal } from '../components/Modal'
import { providerConnectionLabel, providerEnabledModelIds, providerProtocolLabel } from '../data/modelCatalog'
import type { I18n, Lang } from '../components/i18n'
import { usePointerReorder } from '../utils/pointerReorder'
import { FieldBlock, Input, Select, Toggle } from './public/controls'
import { PROVIDER_PRESETS } from './providerPresets'

const apiFormats: ProviderApiFormat[] = [
  'auto', 'openai_chat', 'openai_responses', 'anthropic_messages', 'gemini', 'xai_responses',
]

export function ProviderProtocolSelect({ provider, connection, lang, onChange, className, disabled, ariaLabel }: {
  provider: ModelProvider
  connection?: ProviderConnection
  lang: Lang
  onChange: (format: ProviderApiFormat) => void
  className?: string
  disabled?: boolean
  ariaLabel: string
}) {
  return <Select size="sm" menuMinWidth={240} className={className} disabled={disabled} ariaLabel={ariaLabel}
    value={connection?.apiFormat ?? provider.apiFormat}
    options={apiFormats.map(apiFormat => ({
      value: apiFormat,
      label: connection
        ? providerProtocolLabel(provider, { ...connection, apiFormat }, lang)
        : providerProtocolLabel({ ...provider, apiFormat }, undefined, lang),
    }))}
    onChange={value => onChange(value as ProviderApiFormat)} />
}

export function ProviderKeyList({ provider, t, lang, onUpdateProvider }: {
  provider: ModelProvider
  t: I18n
  lang: Lang
  onUpdateProvider: (id: string, patch: Partial<ModelProvider>) => void
}) {
  const zh = lang === 'zh'
  const listRef = useRef<HTMLDivElement>(null)
  const addKeyRef = useRef<HTMLButtonElement>(null)
  const focusAddAfterRemove = useRef(false)
  const advancedTitleId = useId()
  const endpointId = useId()
  const [advancedId, setAdvancedId] = useState<string | null>(null)
  const [revealed, setRevealed] = useState(new Map<string, string>())
  useEffect(() => {
    if (advancedId === null && focusAddAfterRemove.current) {
      focusAddAfterRemove.current = false
      addKeyRef.current?.focus()
    }
  }, [advancedId])

  const keys = provider.apiKeys.length ? provider.apiKeys : ['']
  const defaultConnections: ProviderConnection[] = keys.map((value, i) => ({
    id: 'legacy-' + i,
    label: '',
    apiKey: value,
    baseUrl: null,
    availableModels: i === 0 ? provider.availableModels : [],
    enabledModels: i === 0 ? provider.enabledModels : [],
    enabledModelsConfigured: provider.enabledModelsConfigured,
    modelInfo: i === 0 ? provider.modelInfo : undefined,
    enabled: !provider.disabledKeyIndices?.includes(i),
    apiFormat: provider.apiFormat,
  }))
  const rows = provider.connections?.length
    ? provider.connections
    : defaultConnections
  const advancedIndex = rows.findIndex(row => row.id === advancedId)
  const advancedRow = rows[advancedIndex]
  const advancedLabel = advancedRow ? providerConnectionLabel(rows, advancedIndex) : ''
  const ids = rows.map(row => row.id)
  const hasKeys = rows.some(row => row.apiKey.trim())
  const writeRows = (next: ProviderConnection[]) => {
    onUpdateProvider(provider.id, {
      connections: next,
      // 兼容旧入口的供应商级投影，来源数据仍保存在对应连接。
      apiKeys: next.map(row => row.apiKey),
      disabledKeyIndices: next.flatMap((row, i) => row.enabled ? [] : [i]),
      apiFormat: next[0]?.apiFormat ?? provider.apiFormat,
      availableModels: [...new Set(next.flatMap(row => row.availableModels))],
      enabledModels: [...new Set(next.flatMap(row => providerEnabledModelIds(provider, row)))],
    })
  }
  const updateRow = (id: string, patch: Partial<ProviderConnection>) => {
    writeRows(rows.map(row => row.id === id ? { ...row, ...patch } : row))
  }
  const move = (from: number, to: number) => {
    if (from === to || from < 0 || from >= rows.length || to < 0 || to >= rows.length) return
    const next = [...rows]
    next.splice(to, 0, ...next.splice(from, 1))
    writeRows(next)
  }
  const { startDrag, itemTransform, draggingId } = usePointerReorder({
    ids, listRef, itemSelector: '.kv-provider-key-row', rowGap: 8,
    onReorder: (from, to) => move(ids.indexOf(from), ids.indexOf(to)),
  })
  const preset = PROVIDER_PRESETS.find(p => p.baseUrl === provider.baseUrl && p.apiKeyUrl)
  const apiKeyUrl = preset?.apiKeyUrl
  return (
    <FieldBlock label={t.apiKey} description={rows.length > 1 ? t.apiKeysHint : (!hasKeys ? t.apiKeyOptional : undefined)}>
      <div ref={listRef} className="kv-provider-key-list">
        {rows.map((row, i) => {
          const value = row.apiKey
          const visible = revealed.get(row.id) === value
          const label = providerConnectionLabel(rows, i)
          const canEnable = Boolean(value.trim() || row.baseUrl?.trim() || !hasKeys)
          const keyName = 'Key ' + (i + 1)
          const hasCustomEndpoint = Boolean(row.baseUrl?.trim())
          const moreLabel = zh ? '更多 ' + label : 'More for ' + label
          return (
            <div key={row.id} role="group" aria-label={label} className="kv-provider-key-row" style={{
              transform: itemTransform(i),
              position: 'relative', zIndex: draggingId === ids[i] ? 1 : undefined,
            }}>
              {rows.length > 1 && (
                <span className="kv-provider-key-drag kv-drag-handle inline-flex touch-none">
                  <IconButton size="xs" variant="ghost"
                    label={zh ? `调整 ${label} 优先级（拖动或按上下方向键）` : `Reorder ${label} (drag or use arrow keys)`}
                    onPointerDown={event => startDrag(event, ids[i], i)}
                    onKeyDown={event => {
                      if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return
                      event.preventDefault()
                      const to = i + (event.key === 'ArrowUp' ? -1 : 1)
                      move(i, to)
                    }}>
                    <GripVertical size={14} />
                  </IconButton>
                </span>
              )}
              <Input
                className="kv-provider-key-label"
                aria-label={label + (zh ? ' 备注' : ' label')}
                value={row.label}
                placeholder={keyName}
                title={row.label || (zh ? '备注' : 'Label')}
                onChange={label => updateRow(row.id, { label })}
              />
              <div className="kv-provider-key-value">
                <Input className="min-w-0 flex-1" type={visible ? 'text' : 'password'} mono
                  aria-label={keyName} value={value} placeholder="sk-…" autoComplete="off" spellCheck={false}
                  onChange={text => {
                    if (visible) setRevealed(new Map(revealed).set(row.id, text))
                    updateRow(row.id, { apiKey: text })
                  }} />
                <IconButton size="xs" variant="ghost" label={visible ? (zh ? '隐藏密钥' : 'Hide key') : (zh ? '显示密钥' : 'Show key')}
                  onClick={() => {
                    const next = new Map(revealed)
                    if (visible) next.delete(row.id)
                    else next.set(row.id, value)
                    setRevealed(next)
                  }}>
                  {visible ? <EyeOff size={14} /> : <Eye size={14} />}
                </IconButton>
              </div>
              <ProviderProtocolSelect className="kv-provider-key-protocol" provider={provider} connection={row} lang={lang}
                ariaLabel={label + (zh ? ' 协议' : ' protocol')}
                onChange={apiFormat => updateRow(row.id, { apiFormat })} />
              <div className="kv-provider-key-enabled">
                <Toggle ariaLabel={(zh ? '启用 ' : 'Enable ') + label} checked={row.enabled && canEnable}
                  disabled={!canEnable} onChange={enabled => updateRow(row.id, { enabled })} />
              </div>
              <div className="kv-provider-key-more">
                {hasCustomEndpoint && <Link2 size={12} aria-hidden="true" />}
                <IconButton size="xs" variant="ghost" aria-haspopup="dialog"
                  label={hasCustomEndpoint ? moreLabel + (zh ? '（已设置独立地址）' : ' (custom URL set)') : moreLabel}
                  onClick={() => setAdvancedId(row.id)}>
                  <Ellipsis size={15} />
                </IconButton>
              </div>
            </div>
          )
        })}
      </div>
      {!providerAuthenticationReady(provider) && <p className="kv-row-desc mt-2" role="status">{t.apiKeysAllOff}</p>}
      <div className="mt-2 flex flex-wrap items-center gap-3">
        <Button ref={addKeyRef} size="sm" onClick={() => {
          writeRows([...rows, {
            id: 'conn-' + (typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : Date.now() + '-' + Math.random()),
            label: '', apiKey: '', baseUrl: null, availableModels: [], enabledModels: [], enabledModelsConfigured: true, enabled: true,
            apiFormat: provider.apiFormat,
          }])
        }}>
          <Plus size={12} />{t.addKey}
        </Button>
        {preset && apiKeyUrl && <button type="button" className="kv-provider-link"
          onClick={() => void api.openExternal(apiKeyUrl)}>
          {zh ? '获取 ' + preset.name + ' API Key ↗' : 'Get ' + preset.name + ' API key ↗'}
        </button>}
      </div>
      {advancedRow && (
        <Modal
          onClose={() => setAdvancedId(null)}
          className="kv-provider-key-advanced"
          ariaLabelledBy={advancedTitleId}
          initialFocusSelector="input"
        >
          <div className="kv-provider-key-advanced-header">
            <h3 id={advancedTitleId} className="kv-row-label">
              {advancedLabel}{zh ? ' · 高级设置' : ' · Advanced settings'}
            </h3>
            <IconButton size="xs" variant="ghost" label={zh ? '关闭' : 'Close'} onClick={() => setAdvancedId(null)}>
              <X size={14} />
            </IconButton>
          </div>
          <FieldBlock htmlFor={endpointId} label={zh ? '独立地址' : 'Custom endpoint URL'}
            description={zh ? '留空时使用供应商的共用地址。' : 'Leave empty to use the provider’s shared URL.'}>
            <Input id={endpointId} value={advancedRow.baseUrl ?? ''}
              placeholder={provider.baseUrl} mono onChange={baseUrl => updateRow(advancedRow.id, { baseUrl: baseUrl || null })} />
          </FieldBlock>
          <div className="kv-provider-key-advanced-actions">
            <Button size="sm" disabled={!advancedRow.baseUrl?.trim()} onClick={() => updateRow(advancedRow.id, { baseUrl: null })}>
              {zh ? '恢复使用共用地址' : 'Use shared URL'}
            </Button>
            {rows.length > 1 && <Button variant="danger" size="sm" onClick={() => {
              const nextRevealed = new Map(revealed)
              nextRevealed.delete(advancedRow.id)
              setRevealed(nextRevealed)
              focusAddAfterRemove.current = true
              setAdvancedId(null)
              writeRows(rows.filter(row => row.id !== advancedRow.id))
            }}>
              <Trash2 size={12} />{zh ? '移除密钥' : 'Remove key'}
            </Button>}
          </div>
        </Modal>
      )}
    </FieldBlock>
  )
}
