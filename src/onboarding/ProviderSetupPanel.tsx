import { providerConnectionInput, providerModelCandidates, providerModelLabel, redactProviderKey, type ProviderModelCandidate } from '../data/modelCatalog'
import { useEffect, useRef, useState } from 'react'
import { Check, Loader2, Plus, RefreshCw, Trash2 } from 'lucide-react'
import { api, isOpenCodeFree, providerAuthenticationReady, type DefaultModelSelection, type ModelProvider, type ProviderApiFormat, type Settings } from '../api/tauri'
import { ErrorNotice } from '../components/AppNotice'
import { ModelPairSelect, ProviderModelsPicker, useProviderCatalogController } from '../settings/public/modelSelection'
import { Button, IconButton } from '../components/Button'
import { Modal } from '../components/Modal'
import { Input, Label, Select } from '../settings/public/controls'
import type { I18n, Lang } from '../components/i18n'
import { PROVIDER_PRESETS, type ProviderPreset } from '../settings/public/modelSelection'
import { applyProviderDraftIntent, ProviderKeyList, ProviderModelTestModal, ProviderOAuthPanel } from '../settings/public/providers'
import { ProviderIcon } from '../components/ModelIcon'
import { OnboardingBlock } from './OnboardingStepFrame'
import { isProviderModelBindingUsable, onboardingChatBinding, onboardingConnectionSources, onboardingModelCandidates } from './validation'

type ProviderSetupPanelProps = {
  t: I18n
  lang: Lang
  settings: Settings
  onChange: (settings: Settings | ((prev: Settings) => Settings)) => void
}

const resetModelCatalog = { availableModels: [], enabledModels: [], enabledModelsConfigured: true, modelInfo: {} }

function filterChatSource(provider: ModelProvider, _model: string, candidate: ProviderModelCandidate) {
  return onboardingConnectionSources(provider).some(connection => connection?.id === candidate.connectionId)
}

function newProviderId(): string {
  return `provider-${Date.now()}`
}

function isPresetMatch(provider: ModelProvider, preset: ProviderPreset): boolean {
  return provider.name === preset.name && provider.baseUrl === preset.baseUrl
}

function isCustomProvider(provider: ModelProvider): boolean {
  return !PROVIDER_PRESETS.some((preset) => isPresetMatch(provider, preset))
}

function resolveActiveProviderId(settings: Settings): string {
  const chatId = onboardingChatBinding(settings).providerId.trim()
  if (chatId) {
    const byChat = settings.providers.find((item) => item.id === chatId)
    if (byChat) return byChat.id
  }

  const configured = settings.providers.find((item) =>
    onboardingModelCandidates(item, 'chat').length > 0,
  )
  if (configured) return configured.id

  return settings.providers[0]?.id ?? ''
}

function setChatBinding(settings: Settings, chat: DefaultModelSelection): Settings {
  return {
    ...settings,
    defaultModels: { ...settings.defaultModels, chat },
    chatProviderId: chat.providerId,
    chatModel: chat.model,
  }
}

function modelBinding(providerId: string, model: string, connectionId?: string): DefaultModelSelection {
  return { providerId, model, ...(connectionId ? { connectionId } : {}) }
}

function updateProviderInSettings(
  settings: Settings,
  providerId: string,
  patch: Partial<ModelProvider> | ((provider: ModelProvider) => Partial<ModelProvider>),
): Settings {
  const provider = settings.providers.find(item => item.id === providerId)
  if (!provider) return settings
  return applyProviderDraftIntent(settings, {
    type: 'update', id: providerId, updates: typeof patch === 'function' ? patch(provider) : patch,
  })
}

type ModelSelectionIntent = Extract<Parameters<typeof applyProviderDraftIntent>[1], {
  type: 'add-model' | 'add-models' | 'remove-model'
}>

function updateModelSelection(settings: Settings, intent: ModelSelectionIntent): Settings {
  const next = applyProviderDraftIntent(settings, intent)
  if (next === settings) return settings
  const binding = onboardingChatBinding(settings)
  if (intent.type === 'remove-model') {
    // 设置的旧单源兼容逻辑可能改选首项。引导先清空已移除的绑定，等待下一次明确选模。
    return binding === onboardingChatBinding(next) ? next : setChatBinding(next, { providerId: '', model: '' })
  }
  const provider = next.providers.find(item => item.id === intent.id)
  if (!provider) return next
  const candidates = onboardingModelCandidates(provider, 'chat').filter(candidate =>
    !intent.connectionId || candidate.connectionId === intent.connectionId,
  )
  let result = next
  const first = candidates[0]
  if (first && !binding.connectionId && !isProviderModelBindingUsable(next, binding.providerId, binding.model)) {
    result = setChatBinding(next, modelBinding(provider.id, first.model, first.connectionId))
  }

  // 旧引导会补齐屏幕工具的初始绑定。按各工具用途挑选，并保留已有配置和来源。
  const vision = candidates.find(({ info }) => info.capabilities?.vision === true)
  const screenshot = result.screenshotTranslation
  const usesLocalOcr = screenshot.ocrMode ? screenshot.ocrMode !== 'cloud_vision' : screenshot.useSystemOcr === true
  const screenshotModel = usesLocalOcr ? first : vision
  if (screenshotModel && !screenshot.providerId && !screenshot.model) {
    result = { ...result, screenshotTranslation: { ...screenshot, ...modelBinding(provider.id, screenshotModel.model, screenshotModel.connectionId) } }
  }
  if (vision && !result.lens.providerId && !result.lens.model) {
    result = { ...result, lens: { ...result.lens, ...modelBinding(provider.id, vision.model, vision.connectionId) } }
  }
  return result
}

export function ProviderSetupPanel({ t, lang, settings, onChange }: ProviderSetupPanelProps) {
  const settingsRef = useRef(settings)
  settingsRef.current = settings
  const [activeProviderId, setActiveProviderId] = useState(() => resolveActiveProviderId(settings))
  const [modelPickerOpen, setModelPickerOpen] = useState(false)
  const [keyEditorOpen, setKeyEditorOpen] = useState(false)
  const [modelTestOpen, setModelTestOpen] = useState(false)
  const catalog = useProviderCatalogController({
    fetch: api.fetchModelCatalog,
    getProvider: id => settingsRef.current.providers.find(item => item.id === id),
    apply: (id, derive) => onChange(prev => updateProviderInSettings(prev, id, derive)),
  })
  const [testing, setTesting] = useState(false)
  const [testFeedback, setTestFeedback] = useState<{ providerId: string; ok: boolean; message: string } | null>(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const testGenRef = useRef(0)

  useEffect(() => () => {
    testGenRef.current += 1
  }, [])

  const provider = settings.providers.find(item => item.id === activeProviderId)
  const primaryKey = provider?.apiKeys[0]?.trim()
  const primaryKeyDisabled = Boolean(primaryKey && !provider?.request.oauth && provider?.disabledKeyIndices?.includes(0))

  const sources = provider ? onboardingConnectionSources(provider) : []
  const useKeyEditor = keyEditorOpen || Boolean(provider?.connections?.length)
  const enabledModels = provider ? providerModelCandidates(provider) : []

  useEffect(() => {
    if (activeProviderId && settings.providers.some((item) => item.id === activeProviderId)) return
    const resolvedId = resolveActiveProviderId(settings)
    setActiveProviderId(resolvedId)
  }, [activeProviderId, settings])

  const resetTestFeedback = () => {
    testGenRef.current += 1
    setTesting(false)
    setTestFeedback(null)
  }

  const selectProvider = (providerId: string) => {
    resetTestFeedback()
    setActiveProviderId(providerId)
    setModelPickerOpen(false)
    setKeyEditorOpen(false)
    setModelTestOpen(false)
    setConfirmDelete(false)
  }

  const addProvider = (preset?: ProviderPreset) => {
    const id = newProviderId()
    onChange(prev => {
      const next = applyProviderDraftIntent(prev, { type: 'add', id, preset })
      if (preset) return next
      const count = prev.providers.filter(isCustomProvider).length
      const suffix = count ? ' ' + (count + 1) : ''
      const name = (lang === 'zh' ? '自定义服务商' : 'Custom Provider') + suffix
      return updateProviderInSettings(next, id, { name })
    })
    selectProvider(id)
  }

  const updateProvider = (id: string, patch: Partial<ModelProvider>) => {
    if (
      patch.baseUrl !== undefined
      || patch.apiKeys !== undefined
      || patch.disabledKeyIndices !== undefined
      || patch.apiFormat !== undefined
      || patch.request !== undefined
      || patch.connections !== undefined
    ) resetTestFeedback()
    onChange(prev => updateProviderInSettings(prev, id, patch))
  }

  const editModelSelection = (intent: ModelSelectionIntent) => {
    resetTestFeedback()
    onChange(prev => updateModelSelection(prev, intent))
  }

  const handleDeleteProvider = () => {
    if (!provider) return
    onChange(prev => applyProviderDraftIntent(prev, { type: 'delete', id: provider.id }))
    selectProvider('')
  }

  const handleTestConnection = async () => {
    if (!provider || sources.length === 0 || (!provider.connections?.length && primaryKeyDisabled)) return
    if (sources.length > 1) {
      setModelTestOpen(true)
      return
    }
    const connection = sources[0]
    const targetProviderId = provider.id
    const binding = onboardingChatBinding(settings)
    const candidates = onboardingModelCandidates(provider, 'chat')
    const preferred = candidates.find(({ model, connectionId }) => binding.providerId === targetProviderId
      && binding.model === model && (!binding.connectionId || binding.connectionId === connectionId))
    const target = preferred ?? candidates[0]
    const input = {
      ...providerConnectionInput(provider, connection),
      ...(!connection ? { apiKeys: primaryKey && !provider.request.oauth ? [primaryKey] : [], disabledKeyIndices: [] } : {}),
      model: target?.model,
      ...(target?.info.verifiedProtocol ? { verifiedProtocol: target.info.verifiedProtocol } : {}),
      ...(target?.info.advertisedProtocols ? { advertisedProtocols: target.info.advertisedProtocols } : {}),
    }
    const generation = ++testGenRef.current
    setTesting(true)
    setTestFeedback(null)
    try {
      const result = await api.testProviderConnection(targetProviderId, input)
      if (testGenRef.current !== generation) return
      if (result.success) {
        const protocol = result.verifiedProtocol
        if (target && protocol) onChange(prev => applyProviderDraftIntent(prev, {
          type: 'verified-model', provider, model: target.model, connectionId: connection?.id, protocol,
        }))
        setTestFeedback({ providerId: targetProviderId, ok: true, message: t.connectionOk })
      } else {
        setTestFeedback({
          providerId: targetProviderId,
          ok: false,
          message: `${t.connectionFailed}${redactProviderKey(result.error || 'Unknown error', input.apiKeys)}`,
        })
      }
    } catch (err) {
      if (testGenRef.current !== generation) return
      const message = redactProviderKey(err instanceof Error ? err.message : String(err), input.apiKeys)
      setTestFeedback({ providerId: targetProviderId, ok: false, message: `${t.connectionFailed}${message}` })
    } finally {
      if (testGenRef.current === generation) setTesting(false)
    }
  }

  const chat = onboardingChatBinding(settings)
  const hasChatModels = settings.providers.some(item => onboardingModelCandidates(item, 'chat').length > 0)
  // 未添加过的预设直接以「+ 名称」虚线 chip 混排在服务商列表尾部，避免「已添加」和「快速添加」两块重复列表。
  const unaddedPresets = PROVIDER_PRESETS.filter(
    (preset) => !settings.providers.some((item) => isPresetMatch(item, preset)),
  )

  return (
    <>
      {catalog.error && <ErrorNotice message={catalog.error} />}
      <OnboardingBlock order={0} label={t.onboardingProviderList}>
        <div className="onboarding-pick-grid">
          {settings.providers.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`onboarding-pick${item.id === activeProviderId ? ' active' : ''}`}
              onClick={() => selectProvider(item.id)}
              data-tauri-drag-region="false"
            >
              <ProviderIcon name={item.name} baseUrl={item.baseUrl} size={14} />
              {item.name.trim() || item.id}
            </button>
          ))}
          {unaddedPresets.map((preset) => (
            <button
              key={preset.name}
              type="button"
              className="onboarding-pick onboarding-pick--add"
              onClick={() => addProvider(preset)}
              data-tauri-drag-region="false"
            >
              <ProviderIcon name={preset.name} baseUrl={preset.baseUrl} size={14} />
              {preset.label?.[lang] ?? preset.name}
            </button>
          ))}
          <button
            type="button"
            className="onboarding-pick onboarding-pick--add"
            onClick={() => addProvider()}
            data-tauri-drag-region="false"
          >
            <Plus size={12} />
            {t.onboardingProviderAddCustom}
          </button>
        </div>
        {settings.providers.length === 0 ? (
          <p className="onboarding-panel-note">{t.onboardingProviderEmpty}</p>
        ) : null}

      </OnboardingBlock>

      {provider ? (
        <OnboardingBlock
          order={1}
          className="onboarding-provider-card"
          label={(
            <span className="ob-provider-title">
              <ProviderIcon name={provider.name} baseUrl={provider.baseUrl} size={15} />
              {provider.name.trim() || provider.id}
            </span>
          )}
          aside={enabledModels.length > 0 ? t.onboardingProviderModelCount.replace('{n}', String(enabledModels.length)) : undefined}
        >
          <ProviderOAuthPanel
            key={'auth-' + provider.id}
            provider={provider}
            lang={lang}
            onFetchModels={catalog.fetchModels}
            settings={settings}
            authorizedNotice={t.onboardingProviderAuthorized}
            onUpdateProvider={updateProvider}
          />
          <div className="onboarding-provider-grid">
            <div className="onboarding-field">
              <Label>{t.onboardingProviderName}</Label>
              <Input
                aria-label={t.onboardingProviderName}
                value={provider.name}
                onChange={(value) => updateProvider(provider.id, { name: value })}
                placeholder={t.onboardingProviderCustom}
              />
            </div>
            <div className="onboarding-field">
              <Label>{t.baseUrl}</Label>
              <Input
                aria-label={t.baseUrl}
                value={provider.baseUrl}
                disabled={Boolean(provider.request.oauth)}
                onChange={(value) => {
                  const baseUrlChanged = value !== provider.baseUrl
                  updateProvider(provider.id, {
                    baseUrl: value,
                    ...(baseUrlChanged && !provider.connections?.length ? resetModelCatalog : {}),
                  })
                }}
                placeholder="https://api.example.com/v1"
                mono
              />
            </div>
          </div>

          {!useKeyEditor || provider.request.oauth ? <div className="onboarding-field">
            <Label>{t.onboardingProviderProtocol}</Label>
            <Select
              ariaLabel={t.onboardingProviderProtocol}
              value={provider.apiFormat}
              disabled={Boolean(provider.request.oauth)}
              onChange={(value) => updateProvider(provider.id, { apiFormat: value as ProviderApiFormat, ...resetModelCatalog })}
              options={[
                { value: 'auto', label: lang === 'zh' ? '自动识别协议' : 'Auto detect protocol' },
                { value: 'openai_chat', label: 'OpenAI Chat' },
                { value: 'openai_responses', label: 'OpenAI Responses' },
                { value: 'anthropic_messages', label: 'Anthropic' },
                { value: 'gemini', label: 'Gemini' },
                { value: 'xai_responses', label: 'Grok (xAI)' },
              ]}
            />
          </div> : null}
          {isOpenCodeFree(provider) ? <p className="onboarding-panel-note">{t.onboardingProviderFreeHint}</p> : null}
          {!provider.request.oauth && !isOpenCodeFree(provider) && (useKeyEditor ? (
            <ProviderKeyList key={'keys-' + provider.id} provider={provider} t={t} lang={lang} onUpdateProvider={updateProvider} />
          ) : <div className="onboarding-field">
            <Label>{t.onboardingProviderApiKey}</Label>
            <Input
              aria-label={t.onboardingProviderApiKey}
              type="password"
              autoComplete="off"
              spellCheck={false}
              value={provider.apiKeys[0] || ''}
              onChange={(value) => {
                const key = value.trim()
                updateProvider(provider.id, {
                  apiKeys: [key, ...provider.apiKeys.slice(1)],
                  disabledKeyIndices: key && key !== primaryKey
                    ? provider.disabledKeyIndices?.filter(index => index !== 0)
                    : provider.disabledKeyIndices,
                })
              }}
              placeholder="sk-..."
              mono
            />
            {primaryKeyDisabled && <Button variant="ghost" size="sm" onClick={() => updateProvider(provider.id, {
              disabledKeyIndices: provider.disabledKeyIndices?.filter(index => index !== 0),
            })}>{lang === 'zh' ? '启用此密钥' : 'Enable this key'}</Button>}
            <p className="onboarding-field-hint">{t.onboardingProviderKeyHint}</p>
            {(() => {
              // 命中快速预设 baseUrl 时，给出「获取 API Key」外链引导申请（与设置页一致）。
              const preset = PROVIDER_PRESETS.find(
                (p) => p.baseUrl === provider.baseUrl && p.apiKeyUrl,
              )
              if (!preset?.apiKeyUrl) return null
              return (
                <button
                  type="button"
                  onClick={() => void api.openExternal(preset.apiKeyUrl!)}
                  className="ob-link"
                  data-tauri-drag-region="false"
                >
                  {lang === 'zh' ? `获取 ${preset.name} API Key ↗` : `Get ${preset.name} API key ↗`}
                </button>
              )
            })()}
            <Button variant="ghost" size="sm" onClick={() => setKeyEditorOpen(true)}>
              {lang === 'zh' ? '管理多个 Key' : 'Manage multiple keys'}
            </Button>
          </div>)}

          <div className="onboarding-action-row">
            <Button
              onClick={() => void handleTestConnection()}
              disabled={testing || (!provider.connections?.length && primaryKeyDisabled) || sources.length === 0}
              data-tauri-drag-region="false"
            >
              {testing ? <Loader2 size={14} className="animate-spin" /> : <RefreshCw size={14} />}
              {t.onboardingProviderTest}
            </Button>
            <Button
              variant="primary"
              onClick={() => setModelPickerOpen(true)}
              disabled={(!provider.connections?.length || Boolean(provider.request.oauth)) && !providerAuthenticationReady(provider)}
              data-tauri-drag-region="false"
            >
              {t.onboardingProviderManageModels}
              {enabledModels.length > 0 ? ` · ${enabledModels.length}` : ''}
            </Button>
            {testFeedback?.providerId === provider.id ? (
              <span className={`kv-tag ${testFeedback.ok ? 'ok' : 'danger'}`}>{testFeedback.message}</span>
            ) : null}
            <span className="onboarding-action-trailing inline-flex">
              <IconButton
                variant="danger"
                size="xs"
                onClick={() => setConfirmDelete(true)}
                data-tauri-drag-region="false"
                title={t.deleteProvider}
                label={t.deleteProvider}
              >
                <Trash2 size={13} />
              </IconButton>
            </span>
          </div>

          {enabledModels.length > 0 ? (
            <div className="onboarding-model-list">
              {enabledModels.map(({ model, connectionId, connectionLabel, info }) => (
                <span key={JSON.stringify([connectionId, model])} className="onboarding-model-chip">
                  <Check size={12} />
                  {info.displayName || providerModelLabel(model, provider)}{connectionLabel && <> · {connectionLabel}</>}
                </span>
              ))}
            </div>
          ) : null}
        </OnboardingBlock>
      ) : null}

      {hasChatModels || chat.model ? (
        <OnboardingBlock order={2} label={t.onboardingProviderDefaultModels}>
          <div className="onboarding-defaults-grid">
            <div className="onboarding-default-cell">
              <span className="onboarding-field-label">{t.onboardingProviderChatModel}</span>
              <ModelPairSelect
                providerId={chat.providerId}
                model={chat.model}
                connectionId={chat.connectionId}
                providers={settings.providers}
                className="w-full"
                ariaLabel={t.onboardingProviderChatModel}
                purpose="chat"
                filterModel={filterChatSource}
                onChange={(providerId, model, connectionId) => {
                  resetTestFeedback()
                  onChange(prev => setChatBinding(prev, modelBinding(providerId, model, connectionId)))
                }}
              />
              <p className="onboarding-field-hint">{t.onboardingProviderChatHint}</p>
            </div>
          </div>
        </OnboardingBlock>
      ) : null}

      <Modal
        open={confirmDelete && Boolean(provider)}
        onClose={() => setConfirmDelete(false)}
        role="alertdialog"
        className="space-y-3"
        ariaLabel={t.confirmDeleteProvider}
      >
        <h3 className="text-[14px] font-semibold">{t.confirmDeleteProvider}</h3>
        <p className="kv-panel-body">{t.onboardingProviderDeleteDesc}</p>
        <div className="flex justify-end gap-2 pt-1">
          <Button
            onClick={() => setConfirmDelete(false)}
            data-tauri-drag-region="false"
          >
            {t.cancel}
          </Button>
          <Button
            variant="danger"
            onClick={handleDeleteProvider}
            data-tauri-drag-region="false"
          >
            {t.deleteProvider}
          </Button>
        </div>
      </Modal>

      {modelTestOpen && provider && <ProviderModelTestModal key={provider.id} provider={provider} lang={lang}
        onVerified={intent => onChange(prev => applyProviderDraftIntent(prev, intent))} onClose={() => setModelTestOpen(false)} />}

      {modelPickerOpen && provider ? (
        <ProviderModelsPicker
          key={provider.id}
          provider={provider}
          lang={lang}
          labels={{
            title: t.onboardingProviderManageModels,
            searchPlaceholder: lang === 'zh' ? '搜索模型或来源' : 'Search models or sources',
            fetchModels: t.fetchModels,
            fetching: t.fetching,
            addModel: t.addModel,
            manualAddModel: t.manualAddModel,
            noModels: lang === 'zh' ? '没有可用模型。点刷新重试，或手动添加。' : 'No models yet. Refresh or add one manually.',
            noSearchResults: lang === 'zh' ? '没有匹配的模型' : 'No matching models',
            enabled: t.enabled,
            addAllModels: lang === 'zh' ? '添加当前列表中的全部模型' : 'Add all models in the current list',
            close: lang === 'zh' ? '关闭' : 'Close',
          }}
          fetching={catalog.fetchingProviderIds.has(provider.id)}
          onClose={() => setModelPickerOpen(false)}
          getStatus={connectionId => catalog.getStatus(provider, connectionId)}
          onFetch={connectionId => void catalog.fetchModels(provider.id, connectionId)}
          onAdd={(model, connectionId, confirmChat) => editModelSelection({
            type: 'add-model', id: provider.id, model, connectionId, confirmChat,
          })}
          onAddAll={(models, connectionId) => editModelSelection({
            type: 'add-models', id: provider.id, models, connectionId,
          })}
          onRemove={(model, connectionId) => editModelSelection({
            type: 'remove-model', id: provider.id, model, connectionId,
          })}
        />
      ) : null}
    </>
  )
}
