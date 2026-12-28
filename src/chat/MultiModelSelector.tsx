import { memo, useEffect, useRef, useState } from 'react'
import { Layers } from 'lucide-react'
import { useT } from '../components/i18n'
import { ModelIcon } from '../components/ModelIcon'
import { IconButton } from '../components/Button'
import { BuiltinModelList } from './ModelSelector'
import { favKey, modelConnectionLabel, useBuiltinModelCatalog, type BuiltinModelCatalog } from './builtinModelCatalog'
import { MAX_REPLY_MODELS } from './messageGroups'
import { useModelPickerPosition } from './modelPickerPosition'
import type { ModelRef } from './types'
import { usePopoverMenu } from './usePopoverMenu'

interface MultiModelSelectorProps {
  // 当前会话级多答模型集（含单模型时的会话主模型 0/1 个）。
  value: ModelRef[]
  onChange: (models: ModelRef[]) => void
  // 弹层方向：footer 朝上、inline 朝下。
  placement?: 'up' | 'down'
}

// 旧记录没有来源时只匹配首个兼容候选。明确指定的来源即使已停用，也不能改指同名模型。
function sourceId(catalog: BuiltinModelCatalog, ref: ModelRef) {
  return ref.connection_id ?? ref.connectionId ?? catalog.visibleProviders
    .find(entry => entry.provider.id === ref.provider_id)?.models.find(row => row.model === ref.model)?.connectionId
}

/** 多答可以移除已选项；换模型回答只能追加，已占用的来源仍然标出但不可点。 */
export function ReplyModelList({ catalog, value, onSelect, onRemove }: {
  catalog: BuiltinModelCatalog
  value: ModelRef[]
  onSelect: (providerId: string, model: string, connectionId?: string) => void
  onRemove?: (ref: ModelRef) => void
}) {
  const current = onRemove ? value[0] : value.at(-1)
  const selected = new Map(value.map(ref => [favKey(ref.provider_id, ref.model, sourceId(catalog, ref)), ref]))
  return (
    <BuiltinModelList
      catalog={catalog}
      currentProviderId={current?.provider_id ?? ''}
      currentModel={current?.model ?? ''}
      currentConnectionId={current?.connection_id ?? current?.connectionId}
      alwaysShowSearch
      autoFocusSearch
      isModelSelected={(...args) => selected.has(favKey(...args))}
      canSelectModel={(...args) => selected.has(favKey(...args)) ? Boolean(onRemove) : value.length < MAX_REPLY_MODELS}
      onSelect={(...args) => {
        const ref = selected.get(favKey(...args))
        if (ref) onRemove?.(ref)
        else onSelect(...args)
      }}
    />
  )
}

function MultiModelSelectorBase({ value, onChange, placement = 'up' }: MultiModelSelectorProps) {
  const t = useT()
  const [open, setOpen] = useState(false)
  const triggerRef = useRef<HTMLDivElement>(null)
  const popoverRef = useRef<HTMLDivElement>(null)
  const catalog = useBuiltinModelCatalog(value[0]?.provider_id ?? '')
  usePopoverMenu(open, () => setOpen(false), popoverRef)
  const position = useModelPickerPosition(open, triggerRef, popoverRef, placement, false)

  useEffect(() => {
    if (!open) return
    const onDown = (event: MouseEvent) => {
      if (!triggerRef.current?.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener('mousedown', onDown)
    return () => document.removeEventListener('mousedown', onDown)
  }, [open])

  function remove(ref: ModelRef) {
    onChange(value.filter(item => item !== ref))
  }

  return (
    <div ref={triggerRef} className="relative flex min-w-0 items-center gap-1" data-tauri-drag-region="false">
      <span className="inline-flex shrink-0">
        <IconButton
          size="sm"
          shape="circle"
          variant="ghost"
          tone={value.length >= 2 ? 'success' : 'default'}
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          aria-haspopup="dialog"
          label={t.chatMultiModelLabel.replace('{max}', String(MAX_REPLY_MODELS))}
        >
          <Layers size={18} strokeWidth={1.75} className="shrink-0" />
        </IconButton>
      </span>

      {value.length > 0 && (
        <div className="group/stack flex items-center pl-0.5" data-tauri-drag-region="false">
          {value.map((ref, index) => {
            const provider = catalog.providers.find(item => item.id === ref.provider_id)
            const connectionId = sourceId(catalog, ref)
            const connection = modelConnectionLabel(provider, connectionId)?.label
            const source = [provider?.name ?? ref.provider_id, connection].filter(Boolean).join(' · ')
            return (
              <button
                key={favKey(ref.provider_id, ref.model, connectionId)}
                type="button"
                onClick={() => remove(ref)}
                aria-label={t.chatRemoveNamed.replace('{name}', [ref.model, source].join(' · '))}
                className="chat-model-stack-item relative -ml-2 transition-[margin,transform] duration-[var(--kv-dur-normal)] ease-[var(--kv-ease-standard)] first:ml-0 hover:scale-110 active:scale-95 group-hover/stack:ml-1 group-hover/stack:first:ml-0"
                style={{ zIndex: value.length - index }}
                title={t.chatModelChipHint.replace('{model}', ref.model).replace('{provider}', source)}
              >
                <span className="grid size-6 place-items-center rounded-full border border-neutral-200 bg-neutral-50 dark:border-neutral-600">
                  <ModelIcon model={ref.model} size={14} />
                </span>
              </button>
            )
          })}
        </div>
      )}

      {open && (
        <div
          ref={popoverRef}
          className="chat-motion-popover kv-menu absolute z-50 flex flex-col overflow-hidden"
          style={position}
          data-tauri-drag-region="false"
          role="dialog"
          aria-label={t.chatMultiModelLabel.replace('{max}', String(MAX_REPLY_MODELS))}
        >
          <ReplyModelList
            catalog={catalog}
            value={value}
            onRemove={remove}
            onSelect={(providerId, model, connectionId) => onChange([...value, {
              provider_id: providerId, model, ...(connectionId ? { connection_id: connectionId } : {}),
            }])}
          />
          <div className="shrink-0 border-t border-[var(--theme-surface-border)] px-2.5 py-1 text-[0.75rem] text-[var(--text-muted)]">
            {t.chatMultiModelHint.replace('{n}', String(value.length)).replace('{max}', String(MAX_REPLY_MODELS))}
          </div>
        </div>
      )}
    </div>
  )
}

export const MultiModelSelector = memo(MultiModelSelectorBase)
