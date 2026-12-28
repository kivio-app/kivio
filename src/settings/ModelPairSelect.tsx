import { useEffect, useState } from 'react'
import { api, type ModelProvider, type ThinkingCapabilities } from '../api/tauri'
import { useT } from '../components/i18n'
import { providerConnectionLabel, type ProviderModelCandidate } from '../data/modelCatalog'
import { Select } from './components'
import { buildModelPairOptions, modelPairValue, parseModelPairValue } from './utils'

interface ModelPairSelectProps {
  providerId: string
  model: string
  connectionId?: string | null
  providers: ModelProvider[]
  onChange: (providerId: string, model: string, connectionId?: string) => void
  inheritLabel?: string
  offOption?: { label: string; selected: boolean; onSelect: () => void }
  className?: string
  ariaLabel?: string
  purpose?: 'chat'
  /** 可按实际来源的能力筛选模型，已有依赖供应商和模型名的谓词仍适用。 */
  filterModel?: (provider: ModelProvider, model: string, candidate: ProviderModelCandidate) => boolean
}

/** Reuses the request layer's model capabilities, including provider overrides. */
export function ModelEffortSelect({ providerId, model, connectionId, providers, value, onChange }: {
  providerId: string
  model: string
  connectionId?: string | null
  providers: ModelProvider[]
  value: string
  onChange: (value: string) => void
}) {
  const t = useT()
  const [result, setResult] = useState<{ key: string; capabilities: ThinkingCapabilities } | null>(null)
  const key = JSON.stringify([providerId, model, connectionId, providers])
  useEffect(() => {
    let active = true
    if (providerId && model) {
      const request = connectionId == null
        ? api.thinkingCapabilitiesForModel(model, providerId)
        : api.thinkingCapabilitiesForModel(model, providerId, connectionId)
      void request.then((capabilities) => {
        if (active) setResult({ key, capabilities })
      }).catch(() => {
        if (active) setResult(null)
      })
    }
    return () => { active = false }
  }, [key, providerId, model, connectionId])
  const current = result?.key === key ? result.capabilities : null
  if (!current) return null
  const supportsOff = current.offMode !== 'unsupported' && current.offMode !== 'not_applicable'
  if (!current.levels.length && !supportsOff) return null
  const options = [
    { value: '', label: t.promptUsingDefault },
    ...(supportsOff ? [{ value: 'off', label: current.offMode === 'upfront_only' ? 'Off (up-front)' : 'Off' }] : []),
    ...current.levels.map((level) => ({ value: level, label: level })),
  ]
  return (
    <Select
      className="w-32"
      ariaLabel={t.reasoningEffort}
      title={t.reasoningEffort}
      value={options.some((option) => option.value === value) ? value : ''}
      options={options}
      onChange={onChange}
    />
  )
}

export function ModelPairSelect({
  providerId,
  model,
  connectionId,
  providers,
  onChange,
  inheritLabel,
  offOption,
  className = 'kv-ctl',
  ariaLabel,
  purpose,
  filterModel,
}: ModelPairSelectProps) {
  const t = useT()
  const filtered = buildModelPairOptions(providers, filterModel, purpose)
  const currentValue = modelPairValue(providerId, model, connectionId)
  const hasBinding = Boolean(providerId || model)
  const hasCurrent = filtered.some(option => option.value === currentValue)
  const options = [
    ...(offOption ? [{ value: 'off', label: offOption.label }] : []),
    ...(inheritLabel ? [{ value: modelPairValue('', ''), label: inheritLabel }] : []),
    ...filtered,
  ]

  // 旧绑定和失效来源仍显示在按钮上。只有可用候选能写回配置。
  let placeholder = t.chatSelectModel
  if (hasBinding && !hasCurrent) {
    const provider = providers.find(candidate => candidate.id === providerId)
    const connections = provider?.connections ?? []
    const index = connectionId ? connections.findIndex(connection => connection.id === connectionId) : -1
    const source = index >= 0 ? ` (${providerConnectionLabel(connections, index)})` : ''
    const hasLegacyMatch = !connectionId && filtered.some(option => {
      const [id, modelId] = parseModelPairValue(option.value)
      return id === providerId && modelId === model
    })
    const status = hasLegacyMatch ? '' : ` (${t.workspaceShortUnavailable})`
    placeholder = `${provider?.name ?? providerId}${source} - ${model}${status}`
  }
  const selectedValue = hasCurrent || (!hasBinding && inheritLabel) ? currentValue : ''

  return (
    <Select
      className={className}
      ariaLabel={ariaLabel}
      disabled={filtered.length === 0 && !inheritLabel && !offOption}
      value={offOption?.selected ? 'off' : selectedValue}
      placeholder={placeholder}
      onChange={(value) => {
        if (value === 'off' && offOption) {
          offOption.onSelect()
          return
        }
        const [nextProviderId, nextModel, nextConnectionId] = parseModelPairValue(value)
        if (nextConnectionId) onChange(nextProviderId, nextModel, nextConnectionId)
        else onChange(nextProviderId, nextModel)
      }}
      options={options}
    />
  )
}
