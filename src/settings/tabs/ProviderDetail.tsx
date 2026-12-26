import { useId } from 'react'
import { providerConnectionLabel, providerEnabledModelIds, providerModelLabel, providerProtocolLabel, providerSourceModelInfo } from '../../data/modelCatalog'
import { useModelDatabase } from '../../data/useModelDatabase'
import {
  Minus, Eye, Wrench, Brain,
  ArrowLeft, ChevronRight, SlidersHorizontal, List,
  Image as ImageIcon, Video, Clapperboard,
} from 'lucide-react'
import { SettingsGroup } from '../components'
import { FieldBlock, Input } from '../public/controls'
import { Button, IconButton } from '../../components/Button'
import { ModelIcon } from '../../components/ModelIcon'
import { ProviderKeyList, ProviderProtocolSelect } from '../ProviderKeyList'
import { ProviderRequestPanel } from '../ProviderRequestPanel'
import { ProviderOAuthPanel } from '../ProviderOAuthPanel'
import { ProviderUsageCard } from '../ProviderUsageCard'
import { isOpenCodeFree, providerAuthenticationReady } from '../../api/tauri'
import type { I18n, Lang } from '../../components/i18n'
import type { ModelProvider, Settings } from '../../api/tauri'

/** 右栏正文，按配置顺序排：连接（端点/协议/密钥）→ 账户用量 → 模型 → 高级（「请求配置」二级页入口）。 */
export function ProviderDetail({
  provider,
  settings,
  onFetchModels,
  t,
  lang,
  gzipInfoOpen,
  requestPageOpen,
  onRequestPageOpenChange,
  onUpdateProvider,
  onToggleGzipInfo,
  onOpenModelPicker,
  onOpenModelDrawer,
  onRemoveEnabledModel,
}: {
  provider: ModelProvider
  settings: Settings
  onFetchModels: (id: string) => Promise<boolean>
  t: I18n
  lang: Lang
  gzipInfoOpen: Set<string>
  /** 「请求配置」二级页是否打开。由供应商页持有：打开时它要收起自己的顶栏，换供应商时要退回一级页。 */
  requestPageOpen: boolean
  onRequestPageOpenChange: (open: boolean) => void
  onUpdateProvider: (id: string, updates: Partial<ModelProvider>) => void
  onToggleGzipInfo: (id: string) => void
  onOpenModelPicker: (id: string) => void
  onOpenModelDrawer: (target: { providerId: string; model: string; connectionId?: string }) => void
  onRemoveEnabledModel: (providerId: string, model: string, connectionId?: string) => void
}) {
  useModelDatabase()
  const endpointId = useId()
  const modelListId = useId()
  if (requestPageOpen) {
    return (
      <>
        <button
          type="button"
          onClick={() => onRequestPageOpenChange(false)}
          className="kv-subpage-back"
          data-tauri-drag-region="false"
        >
          <ArrowLeft size={14} />
          <span>{lang === 'zh' ? '返回' : 'Back'}</span>
          <span className="kv-subpage-back-title">{t.requestConfig}</span>
        </button>
        <ProviderRequestPanel
          key={provider.id}
          provider={provider}
          t={t}
          lang={lang}
          gzipInfoOpen={gzipInfoOpen}
          onToggleGzipInfo={onToggleGzipInfo}
          onUpdateProvider={onUpdateProvider}
        />
      </>
    )
  }

  const connections = provider.request?.oauth ? [] : provider.connections ?? []
  const showKeyList = !provider.request.oauth && !isOpenCodeFree(provider)
  const models = connections.length > 0
    ? connections.flatMap((connection, index) => providerEnabledModelIds(provider, connection).map(model => ({
      model, connection, source: providerConnectionLabel(connections, index),
    })))
    : providerEnabledModelIds(provider).map(model => ({ model, connection: undefined, source: undefined }))
  return (
    <>
    <SettingsGroup title={lang === 'zh' ? '连接' : 'Connection'}>
      <ProviderOAuthPanel key={provider.id} provider={provider} settings={settings} onFetchModels={onFetchModels} lang={lang} onUpdateProvider={onUpdateProvider} />
      <FieldBlock label={t.baseUrl} htmlFor={endpointId} description={showKeyList
        ? (lang === 'zh' ? '各 Key 默认使用此地址。' : 'Default URL for all API keys.') : undefined}>
        <div className="kv-provider-endpoint-row">
          <Input
            id={endpointId}
            value={provider.baseUrl}
            disabled={Boolean(provider.request.oauth)}
            onChange={(v) => onUpdateProvider(provider.id, { baseUrl: v })}
            placeholder="https://api.openai.com/v1"
            mono
          />
          {!showKeyList && connections.length === 0 && <ProviderProtocolSelect
            className="w-[13rem] max-w-full shrink-0"
            provider={provider}
            lang={lang}
            ariaLabel={lang === 'zh' ? '协议' : 'Protocol'}
            disabled={Boolean(provider.request.oauth)}
            onChange={apiFormat => onUpdateProvider(provider.id, { apiFormat })}
          />}
        </div>
      </FieldBlock>

      {isOpenCodeFree(provider) && <p className="kv-row-desc">{lang === 'zh' ? '免费模型，无需账号、API Key 或安装 OpenCode。管理模型可刷新当前免费列表。' : 'Free models: no account, API key or OpenCode installation required. Manage models to refresh the free catalog.'}</p>}
      {showKeyList && (
        <ProviderKeyList key={`keys-${provider.id}`} provider={provider} t={t} lang={lang} onUpdateProvider={onUpdateProvider} />
      )}

    </SettingsGroup>

    <ProviderUsageCard key={provider.id} provider={provider} lang={lang} />

    <SettingsGroup
      title={
        <>
          {lang === 'zh' ? '模型' : 'Models'}
          <span className="kv-tag tabular-nums">{models.length}</span>
        </>
      }
      actions={
        <Button
          size="sm"
          disabled={Boolean(provider.request.oauth) && !providerAuthenticationReady(provider)}
          onClick={() => onOpenModelPicker(provider.id)}
          data-tauri-drag-region="false"
        >
          <List size={12} />
          {lang === 'zh' ? '管理模型' : 'Manage models'}
        </Button>
      }
    >
        <ul className="kv-enabled-model-list">
          {models.length === 0 && (
            <li className="kv-enabled-model-empty">
              {lang === 'zh' ? '还没有模型。点「管理模型」拉取并添加。' : 'No models yet. Use “Manage models” to fetch and add some.'}
            </li>
          )}
          {models.map(({ model, connection, source }, index) => {
            const info = providerSourceModelInfo(model, provider, connection)
            const caps = info.capabilities
            const name = info.displayName || providerModelLabel(model, provider)
            const protocol = providerProtocolLabel(provider, connection, lang, model)
            const protocolId = `${modelListId}-${index}`
            const drawerTarget = { providerId: provider.id, model, ...(connection ? { connectionId: connection.id } : {}) }
            return (
              <li key={JSON.stringify([connection?.id, model])} className="kv-enabled-model-row">
                <Button
                  variant="ghost"
                  size="sm"
                  fullWidth
                  shrink
                  aria-label={source ? `${name} ${source}` : name}
                  aria-describedby={protocolId}
                  onClick={() => onOpenModelDrawer(drawerTarget)}
                  data-tauri-drag-region="false"
                >
                  <span className="flex min-w-0 flex-1 flex-wrap items-center gap-2 text-left">
                    <ModelIcon model={model} size={16} />
                    <span className="kv-enabled-model-name" title={model}>{name}</span>
                    {source && <span className="kv-tag kv-enabled-model-source" title={source}>{source}</span>}
                    <span id={protocolId} className="kv-tag kv-model-picker-protocol" title={protocol}>{protocol}</span>
                    <span className="kv-enabled-model-badges">
                      {caps?.videoInput && (
                        <span className="kv-badge-mini kv-badge-mini--vision" title={lang === 'zh' ? '视频输入' : 'Video input'}>
                          <Video size={11} strokeWidth={2} />
                        </span>
                      )}
                      {caps?.vision && (
                        <span className="kv-badge-mini kv-badge-mini--vision" title={lang === 'zh' ? '视觉' : 'Vision'}>
                          <Eye size={11} strokeWidth={2} />
                        </span>
                      )}
                      {caps?.functionCalling && (
                        <span className="kv-badge-mini kv-badge-mini--tools" title={lang === 'zh' ? '工具调用' : 'Tools'}>
                          <Wrench size={11} strokeWidth={2} />
                        </span>
                      )}
                      {caps?.reasoning && (
                        <span className="kv-badge-mini kv-badge-mini--reasoning" title={lang === 'zh' ? '推理' : 'Reasoning'}>
                          <Brain size={11} strokeWidth={2} />
                        </span>
                      )}
                      {caps?.imageGeneration && (
                        <span className="kv-badge-mini kv-badge-mini--image" title={lang === 'zh' ? '生图' : 'Image generation'}>
                          <ImageIcon size={11} strokeWidth={2} />
                        </span>
                      )}
                      {caps?.videoGeneration && (
                        <span className="kv-badge-mini kv-badge-mini--video" title={lang === 'zh' ? '生视频' : 'Video generation'}>
                          <Clapperboard size={11} strokeWidth={2} />
                        </span>
                      )}
                    </span>
                  </span>
                </Button>
                <IconButton
                  size="sm"
                  variant="danger"
                  label={`${t.removeModel} ${model}${source ? ` · ${source}` : ''}`}
                  onClick={() => {
                    if (connection) onRemoveEnabledModel(provider.id, model, connection.id)
                    else onRemoveEnabledModel(provider.id, model)
                  }}
                  data-tauri-drag-region="false"
                >
                  <Minus size={14} />
                </IconButton>
              </li>
            )
          })}
        </ul>
    </SettingsGroup>

    <SettingsGroup title={lang === 'zh' ? '高级' : 'Advanced'}>
      <button
        type="button"
        onClick={() => onRequestPageOpenChange(true)}
        className="kv-subpage-entry kv-subpage-entry--flush"
        data-tauri-drag-region="false"
      >
        <span className="kv-subpage-entry-body">
          <span className="kv-subpage-entry-title">
            <SlidersHorizontal size={13} strokeWidth={2} aria-hidden="true" />
            {t.requestConfig}
          </span>
          <span className="kv-subpage-entry-hint">{t.requestConfigHint}</span>
        </span>
        <span className="kv-subpage-entry-trail">
          {provider.request.customHeaders.length > 0 && (
            <span className="kv-tag ok tabular-nums">
              {lang === 'zh'
                ? `${provider.request.customHeaders.length} 个头`
                : `${provider.request.customHeaders.length} headers`}
            </span>
          )}
          <span className="kv-subpage-entry-go">
            {lang === 'zh' ? '配置' : 'Edit'}
            <ChevronRight size={14} aria-hidden="true" />
          </span>
        </span>
      </button>
    </SettingsGroup>
    </>
  )
}
