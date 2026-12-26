import { useEffect, useRef, useState } from 'react'
import { X, RefreshCw, Check } from 'lucide-react'
import { api, type ModelProvider } from '../api/tauri'
import { providerCatalogConnections, providerConnectionInput, providerConnectionLabel, providerModelCandidates, redactProviderKey } from '../data/modelCatalog'
import { ModelIcon } from '../components/ModelIcon'
import { Button, IconButton } from '../components/Button'
import { Modal } from '../components/Modal'
import type { VerifiedModelIntent } from './providerDraftIntents'
import { Checkbox } from './components'
import { MODEL_TEST_CONCURRENCY, runPool } from '../components/providerModelTestPool'

type Lang = 'zh' | 'en'
type Result = { status: 'queued' | 'testing' | 'ok' | 'fail'; error?: string }

/**
 * 供应商「测试连接」弹窗：勾选已添加的模型批量测试。
 * 每个模型发一条短对话请求（后端 test_provider_connection 带 model），
 * 失败时展示后端原始报错（含 404/503 等状态码）。
 */
export function ProviderModelTestModal({ provider, lang, onClose, onVerified }: {
  onVerified?: (intent: VerifiedModelIntent) => void
  provider: ModelProvider
  lang: Lang
  onClose: () => void
}) {
  const connections = provider.request?.oauth ? [] : provider.connections ?? []
  const candidates = providerModelCandidates({ ...provider, enabled: true, connections }, 'chat')
  const sources = connections.length > 0 ? providerCatalogConnections({ ...provider, connections }) : [undefined]
  const targets = sources.flatMap(connection => {
    const sourceLabel = connection ? providerConnectionLabel(connections, connections.indexOf(connection)) : ''
    const models = candidates.filter(item => item.connectionId === connection?.id)
    const modelIds: (string | undefined)[] = models.length > 0 ? models.map(item => item.model) : [undefined]
    return modelIds.map(model => {
      const name = model ?? (lang === 'zh' ? '检查连接' : 'Check connection')
      return { key: JSON.stringify([connection?.id, model]), model, connection,
        label: sourceLabel ? name + ' · ' + sourceLabel : name }
    })
  })
  const targetKeys = targets.map(target => target.key)
  const [selected, setSelected] = useState(() => new Set(targetKeys))
  const [results, setResults] = useState<Record<string, Result>>({})
  const [running, setRunning] = useState(false)
  const runIdRef = useRef(0)

  useEffect(() => () => {
    runIdRef.current += 1
  }, [])

  const t = {
    title: lang === 'zh' ? '测试模型' : 'Test Models',
    selectAll: lang === 'zh' ? '全选' : 'Select all',
    empty: lang === 'zh' ? '没有可测试的连接。' : 'No connections available to test.',
    run: lang === 'zh' ? '开始测试' : 'Run test',
    running: lang === 'zh' ? '测试中…' : 'Testing…',
    ok: lang === 'zh' ? '正常' : 'OK',
    fail: lang === 'zh' ? '失败' : 'Failed',
    close: lang === 'zh' ? '关闭' : 'Close',
    selectedCount: (n: number) => (lang === 'zh' ? `已选 ${n}` : `${n} selected`),
    progress: (done: number, total: number) =>
      lang === 'zh' ? `${done}/${total}` : `${done}/${total}`,
  }

  const selectedCount = targetKeys.filter(key => selected.has(key)).length
  const allChecked = targets.length > 0 && selectedCount === targets.length
  const toggle = (m: string) =>
    setSelected((prev) => {
      const next = new Set(prev)
      if (next.has(m)) next.delete(m)
      else next.add(m)
      return next
    })
  const toggleAll = () => setSelected(allChecked ? new Set() : new Set(targetKeys))

  const finishedCount = Object.values(results).filter(
    (r) => r.status === 'ok' || r.status === 'fail',
  ).length

  const runTests = async () => {
    const selectedTargets = targets.filter(target => selected.has(target.key))
    if (selectedTargets.length === 0 || running) return
    const runId = ++runIdRef.current
    setRunning(true)
    setResults(
      Object.fromEntries(selectedTargets.map(({ key }) => [key, { status: 'queued' as const }])),
    )
    await runPool(selectedTargets, MODEL_TEST_CONCURRENCY, async ({ key, model, connection }) => {
      if (runIdRef.current !== runId) return
      setResults((prev) => ({ ...prev, [key]: { status: 'testing' } }))
      const catalogInfo = connection ? connection.modelInfo : provider.modelInfo
      const input = {
        ...providerConnectionInput(provider, connection),
        model,
        advertisedProtocols: model === undefined ? undefined : catalogInfo?.[model]?.advertisedProtocols,
        verifiedProtocol: model === undefined ? undefined : catalogInfo?.[model]?.verifiedProtocol,
      }
      try {
        const r = await api.testProviderConnection(provider.id, input)
        if (runIdRef.current !== runId) return
        if (r.success && model && r.verifiedProtocol) {
          onVerified?.({ type: 'verified-model', provider, connectionId: connection?.id, model, protocol: r.verifiedProtocol })
        }
        setResults((prev) => ({
          ...prev,
          [key]: r.success ? { status: 'ok' } : { status: 'fail', error: r.error && redactProviderKey(r.error, input.apiKeys) },
        }))
      } catch (e) {
        if (runIdRef.current !== runId) return
        setResults((prev) => ({
          ...prev,
          [key]: { status: 'fail', error: redactProviderKey(e instanceof Error ? e.message : String(e), input.apiKeys) },
        }))
      }
    })
    if (runIdRef.current === runId) setRunning(false)
  }

  const statusClass = (status: Result['status'] | undefined) => {
    if (status === 'ok') return 'kv-mtest-status kv-mtest-status--ok'
    if (status === 'fail') return 'kv-mtest-status kv-mtest-status--fail'
    return 'kv-mtest-status'
  }

  return (
    <Modal
      open
      onClose={onClose}
      className="kv-model-test-modal"
      ariaLabelledBy="kv-mtest-title"
    >
      <div className="kv-mtest-head">
          <h3 id="kv-mtest-title" className="kv-mtest-title">{t.title}</h3>
          <IconButton size="xs" onClick={onClose} label={t.close} data-tauri-drag-region="false">
            <X size={14} />
          </IconButton>
        </div>

        {targets.length === 0 ? (
          <p className="kv-mtest-empty">{t.empty}</p>
        ) : (
          <>
            <div className="kv-mtest-toolbar">
              <Checkbox checked={allChecked} indeterminate={!allChecked && selectedCount > 0} onChange={toggleAll} disabled={running}>
                {t.selectAll}
              </Checkbox>
              <span className="kv-row-desc">
                {running
                  ? t.progress(finishedCount, selectedCount)
                  : t.selectedCount(selectedCount)}
              </span>
            </div>

            <ul className="kv-mtest-list custom-scrollbar">
              {targets.map(({ key, model, label }) => {
                const res = results[key]
                return (
                  <li key={key} className="kv-mtest-item">
                    <div className="kv-mtest-row">
                      <input
                        type="checkbox"
                        className="kv-checkbox"
                        aria-label={label}
                        checked={selected.has(key)}
                        onChange={() => toggle(key)}
                        disabled={running}
                      />
                      {model && <ModelIcon model={model} size={16} />}
                      <span className="kv-mtest-name" title={label}>{label}</span>
                      <span className={statusClass(res?.status)}>
                        {res?.status === 'testing' && (
                          <RefreshCw size={12} className="animate-spin" />
                        )}
                        {res?.status === 'ok' && (
                          <><Check size={13} strokeWidth={2.5} />{t.ok}</>
                        )}
                        {res?.status === 'fail' && (
                          <><X size={13} strokeWidth={2.5} />{t.fail}</>
                        )}
                      </span>
                    </div>
                    {res?.status === 'fail' && res.error && (
                      <pre className="kv-mtest-error">{res.error}</pre>
                    )}
                  </li>
                )
              })}
            </ul>
          </>
        )}

        <div className="kv-mtest-foot">
          <Button variant="ghost" onClick={onClose} data-tauri-drag-region="false">{t.close}</Button>
          {targets.length > 0 && (
            <Button
              variant="primary"
              onClick={runTests}
              disabled={running || selectedCount === 0}
              data-tauri-drag-region="false"
            >
              <RefreshCw size={12} className={running ? 'animate-spin' : ''} />
              {running ? t.running : t.run}
            </Button>
          )}
        </div>
    </Modal>
  )
}
