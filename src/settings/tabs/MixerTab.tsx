import { useModelDatabase } from '../../data/useModelDatabase'
import { useEffect, useState } from 'react'
import { api, type SubAgentModelSelection, type ThinkingCapabilities } from '../../api/tauri'
import { Select } from '../public/controls'
import { Toggle, SettingRow, SettingsGroup } from '../components'
import { Button } from '../../components/Button'
import { ModelPairSelect } from '../ModelPairSelect'
import { PromptField } from '../ScreenshotTranslationSettings'
import { providerModelCandidates } from '../../data/modelCatalog'
import type { I18n, Lang } from '../../components/i18n'
import type { Settings as SettingsData, ChatToolsConfig } from '../../api/tauri'

interface MixerTabProps {
  settings: SettingsData
  t: I18n
  lang: Lang
  chatTools: ChatToolsConfig
  /** 是否已配好聊天供应商；未配好时显示引导文案。 */
  hasChatProvider: boolean
  defaultPromptOptimize?: string
  onUpdateDefaultModel: (
    key: keyof SettingsData['defaultModels'],
    providerId: string,
    model: string,
    connectionId?: string,
  ) => void
  onUpdateChatTools: (updates: Partial<ChatToolsConfig> | ((current: ChatToolsConfig) => Partial<ChatToolsConfig>)) => void
  onUpdateChat: (updates: Partial<NonNullable<SettingsData['chat']>>) => void
}

/** 模型分工（Mixer）标签页。纯展示：状态留在 SettingsShell。 */
export function MixerTab({
  settings,
  t,
  lang,
  chatTools,
  hasChatProvider,
  defaultPromptOptimize = '',
  onUpdateDefaultModel,
  onUpdateChatTools,
  onUpdateChat,
}: MixerTabProps) {
  useModelDatabase()
  return (
    <>
      <SettingsGroup
        title={t.mixerSection}
        description={t.mixerSectionHint || undefined}
        actions={
          <Button
            size="sm"
            onClick={() => {
              onUpdateDefaultModel('vision', '', '')
              onUpdateDefaultModel('videoAnalysis', '', '')
              onUpdateDefaultModel('titleSummary', '', '')
              onUpdateDefaultModel('compression', '', '')
              onUpdateDefaultModel('imageGeneration', '', '')
              onUpdateDefaultModel('promptOptimize', '', '')
            }}
            data-tauri-drag-region="false"
          >
            {t.mixerResetAuto}
          </Button>
        }
      >
        <SettingRow
          label={t.auxiliaryVisionModel}
        >
          <ModelPairSelect
            providerId={settings.defaultModels.vision.providerId || ''}
            model={settings.defaultModels.vision.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerAutoVisionModel}
            filterModel={(_provider, _model, { info }) =>
              info.capabilities?.vision === true && info.capabilities.imageGeneration !== true
            }
            connectionId={settings.defaultModels.vision.connectionId}
            onChange={(...selection) => onUpdateDefaultModel('vision', ...selection)}
          />
        </SettingRow>
        <SettingRow label={t.videoAnalysisModel} description={t.videoAnalysisModelHint}>
          <ModelPairSelect
            providerId={settings.defaultModels.videoAnalysis?.providerId || ''}
            model={settings.defaultModels.videoAnalysis?.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerAutoVisionModel}
            offOption={{
              label: lang === 'zh' ? '关闭' : 'Off',
              selected: settings.chat?.videoAnalysisEnabled === false,
              onSelect: () => onUpdateChat({ videoAnalysisEnabled: false }),
            }}
            filterModel={(_provider, _model, { info }) => info.capabilities?.videoInput === true}
            connectionId={settings.defaultModels.videoAnalysis?.connectionId}
            onChange={(...selection) => {
              onUpdateDefaultModel('videoAnalysis', ...selection)
              onUpdateChat({ videoAnalysisEnabled: true })
            }}
          />
        </SettingRow>
        <SettingRow
          label={t.defaultTitleSummaryModel}
          description={t.defaultTitleSummaryModelHint}
        >
          <ModelPairSelect
            providerId={settings.defaultModels.titleSummary.providerId || ''}
            model={settings.defaultModels.titleSummary.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerAutoModel}
            connectionId={settings.defaultModels.titleSummary.connectionId}
            purpose="chat"
            onChange={(...selection) => onUpdateDefaultModel('titleSummary', ...selection)}
          />
        </SettingRow>
        <SettingRow
          label={t.defaultCompressionModel}
        >
          <ModelPairSelect
            providerId={settings.defaultModels.compression.providerId || ''}
            model={settings.defaultModels.compression.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerAutoModel}
            connectionId={settings.defaultModels.compression.connectionId}
            purpose="chat"
            onChange={(...selection) => onUpdateDefaultModel('compression', ...selection)}
          />
        </SettingRow>
        <SettingRow
          label={t.defaultImageGenerationModel}
          description={t.defaultImageGenerationModelHint}
        >
          <ModelPairSelect
            providerId={settings.defaultModels.imageGeneration.providerId || ''}
            model={settings.defaultModels.imageGeneration.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerNoImageGenerationModel}
            filterModel={(_provider, _model, { info }) => info.capabilities?.imageGeneration === true}
            connectionId={settings.defaultModels.imageGeneration.connectionId}
            onChange={(...selection) => onUpdateDefaultModel('imageGeneration', ...selection)}
          />
        </SettingRow>
        <SettingRow
          label={t.defaultPromptOptimizeModel}
          description={t.defaultPromptOptimizeModelHint}
        >
          <ModelPairSelect
            providerId={settings.defaultModels.promptOptimize?.providerId || ''}
            model={settings.defaultModels.promptOptimize?.model || ''}
            providers={settings.providers}
            inheritLabel={t.mixerAutoModel}
            connectionId={settings.defaultModels.promptOptimize?.connectionId}
            purpose="chat"
            onChange={(...selection) => onUpdateDefaultModel('promptOptimize', ...selection)}
          />
        </SettingRow>
        <PromptField
          label={t.promptOptimizePrompt}
          description={t.promptOptimizePromptHint}
          value={settings.chat?.promptOptimizePrompt || ''}
          defaultText={defaultPromptOptimize}
          t={t}
          onChange={(promptOptimizePrompt) => onUpdateChat({ promptOptimizePrompt })}
        />
        {!hasChatProvider && (
          <p className="kv-group-note">
            {lang === 'zh' ? '请先在「供应商」中添加并配置供应商。' : 'Add and configure a provider under Providers first.'}
          </p>
        )}
      </SettingsGroup>

      <SettingsGroup
        title={t.mixerSubAgentSection}
        description={lang === 'zh'
          ? '为子代理角色一起选择模型与推理强度。未单独配置的角色跟随 TASK；TASK 跟随主对话。已有子代理继续使用启动时的配置。'
          : 'Choose a model and reasoning effort for each role. Unassigned roles follow TASK, then the parent chat. Existing agents keep their launch configuration.'}
      >
        {([
          ['task', 'TASK', lang === 'zh' ? '通用、编码代理' : 'General-purpose and coding agents'],
          ['smol', 'SMOL', lang === 'zh' ? '研究代理 · 只读搜索与调查' : 'Research agents · read-only investigation'],
          ['slow', 'SLOW', lang === 'zh' ? '审查代理 · 分析正确性与风险' : 'Review agents · correctness and risk'],
        ] as const).map(([role, label, description]) => (
          <SettingRow key={role} label={label} description={description}>
            <SubAgentRoleSelect
              value={chatTools.subAgentModels?.[role] ?? { providerId: '', model: '' }}
              providers={settings.providers}
              lang={lang}
              role={label}
              inheritLabel={role === 'task' ? t.mixerFollowChatModel : (lang === 'zh' ? '跟随 TASK' : 'Follow TASK')}
              onChange={(selection) => onUpdateChatTools((current) => ({
                subAgentModels: { ...current.subAgentModels, [role]: selection },
              }))}
            />
          </SettingRow>
        ))}
      </SettingsGroup>

      <SettingsGroup title={t.mixerAdvisorSection}>
        <SettingRow
          label={t.defaultAdvisorModel}
          description={t.defaultAdvisorModelHint}
        >
          <Toggle
            checked={Boolean(settings.defaultModels.advisor.providerId)}
            onChange={(on) => {
              if (!on) {
                onUpdateDefaultModel('advisor', '', '')
              } else if (!settings.defaultModels.advisor.providerId) {
                // 开启时直接绑定第一个符合顾问用途的可用模型及其来源。
                for (const provider of settings.providers) {
                  const [candidate] = providerModelCandidates(provider, 'chat')
                  if (!candidate) continue
                  if (candidate.connectionId) onUpdateDefaultModel('advisor', provider.id, candidate.model, candidate.connectionId)
                  else onUpdateDefaultModel('advisor', provider.id, candidate.model)
                  return
                }
                onUpdateDefaultModel('advisor', '', '')
              }
            }}
          />
        </SettingRow>
        {Boolean(settings.defaultModels.advisor.providerId) && (
          <SettingRow label={lang === 'zh' ? '顾问模型' : 'Advisor model'}>
            <ModelPairSelect
              providerId={settings.defaultModels.advisor.providerId || ''}
              model={settings.defaultModels.advisor.model || ''}
              connectionId={settings.defaultModels.advisor.connectionId}
              providers={settings.providers}
              purpose="chat"
              onChange={(...selection) => onUpdateDefaultModel('advisor', ...selection)}
            />
          </SettingRow>
        )}
      </SettingsGroup>
    </>
  )
}

/** Both selectors edit one assignment; changing models clears the old model's effort. */
function SubAgentRoleSelect({ value, providers, lang, role, inheritLabel, onChange }: {
  value: SubAgentModelSelection
  providers: SettingsData['providers']
  lang: Lang
  role: string
  inheritLabel: string
  onChange: (value: SubAgentModelSelection) => void
}) {
  const [capability, setCapability] = useState<{ key: string; capabilities: ThinkingCapabilities } | null>(null)
  const { providerId, model, connectionId } = value
  const key = JSON.stringify([providerId, model, connectionId, providers])
  useEffect(() => {
    let active = true
    if (providerId && model) {
      const request = connectionId
        ? api.thinkingCapabilitiesForModel(model, providerId, connectionId)
        : api.thinkingCapabilitiesForModel(model, providerId)
      void request.then((capabilities) => {
        if (active) setCapability({ key, capabilities })
      }).catch(() => {
        if (active) setCapability(null)
      })
    }
    return () => { active = false }
  }, [key, providerId, model, connectionId])
  const current = capability?.key === key ? capability.capabilities : null
  const levels = current?.levels
  const supportsOff = current && current.offMode !== 'unsupported' && current.offMode !== 'not_applicable'
  const canClearOverride = Boolean(current && value.thinkingLevel)
  const selected = Boolean(providerId && model)
  const options = [
    { value: '', label: lang === 'zh' ? '模型设置' : 'Model setting' },
    ...(supportsOff ? [{ value: 'off', label: current.offMode === 'upfront_only' ? 'Off (up-front)' : 'Off' }] : []),
    ...(levels ?? []).map((level) => ({ value: level, label: level })),
  ]
  if (value.thinkingLevel && !(value.thinkingLevel === 'off' && !supportsOff) && !options.some((option) => option.value === value.thinkingLevel)) {
    options.push({ value: value.thinkingLevel, label: value.thinkingLevel })
  }
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <ModelPairSelect
        providerId={providerId}
        model={model}
        connectionId={connectionId}
        providers={providers}
        inheritLabel={inheritLabel}
        purpose="chat"
        onChange={(providerId, model, connectionId) => onChange({
          providerId, model, ...(connectionId ? { connectionId } : {}), thinkingLevel: null,
        })}
      />
      {selected && (
        <Select
          className="w-32"
          ariaLabel={`${role} ${lang === 'zh' ? '推理强度' : 'reasoning effort'}`}
          value={value.thinkingLevel ?? ''}
          triggerLabel={value.thinkingLevel === 'off' && current?.offMode === 'unsupported' ? 'Off (unavailable)' : undefined}
          options={options}
          disabled={!levels?.length && !supportsOff && !canClearOverride}
          title={levels?.length === 0 && !supportsOff ? (lang === 'zh' ? '此模型不支持调整推理强度' : 'This model has no adjustable reasoning effort') : undefined}
          onChange={(thinkingLevel) => onChange({ ...value, thinkingLevel: thinkingLevel || null })}
        />
      )}
    </div>
  )
}
