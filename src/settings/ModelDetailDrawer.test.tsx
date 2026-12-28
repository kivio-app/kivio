import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, it, vi } from 'vitest'
import { ModelDetailDrawer } from './ModelDetailDrawer'
import { applyModelDatabaseSnapshot } from '../data/modelMatching'

it('saves a billing reference without changing the request model and can clear it', async () => {
  const save = vi.fn()
  const { rerender } = render(<ModelDetailDrawer modelName="gateway-model" lang="zh" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  const input = screen.getByRole('textbox', { name: '计费参考型号' })
  await userEvent.type(input, ' deepseek-flash ')
  await userEvent.click(screen.getByRole('button', { name: /保存/ }))
  expect(save).toHaveBeenLastCalledWith('gateway-model', expect.objectContaining({ pricingModel: 'deepseek-flash' }))
  rerender(<ModelDetailDrawer modelName="gateway-model" overrides={{ 'gateway-model': { pricingModel: 'deepseek-flash' } }} lang="zh" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  await userEvent.clear(input)
  await userEvent.click(screen.getByRole('button', { name: /保存/ }))
  expect(save).toHaveBeenLastCalledWith('gateway-model', expect.objectContaining({ pricingModel: undefined }))
})

it('refreshes untouched model defaults while preserving an open edited draft', async () => {
  const publish = (revision: number, contextWindow: number) => applyModelDatabaseSnapshot({
    revision, version: `2026-10-13.${revision}`, database: {
      'snapshot-model': { displayName: 'Snapshot model', contextWindow, capabilities: { vision: true } },
    },
  })
  publish(1, 100)
  const save = vi.fn()
  render(<ModelDetailDrawer modelName="snapshot-model" lang="zh" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  expect(screen.getByDisplayValue('100')).toBeTruthy()
  act(() => publish(2, 200))
  await waitFor(() => expect(screen.getByDisplayValue('200')).toBeTruthy())
  const name = screen.getByDisplayValue('Snapshot model')
  await userEvent.clear(name)
  await userEvent.type(name, 'My draft')
  act(() => publish(3, 300))
  expect(screen.getByDisplayValue('My draft')).toBeTruthy()
  expect(screen.getByDisplayValue('200')).toBeTruthy()
  await userEvent.click(screen.getByRole('button', { name: /保存/ }))
  expect(save).toHaveBeenCalledWith('snapshot-model', expect.objectContaining({ displayName: 'My draft', contextWindow: 200 }))
})

it('preserves billing references when catalog defaults exist without turning default prices into overrides', async () => {
  applyModelDatabaseSnapshot({ revision: 20, version: '2026-11-15.20', database: {
    'priced-model': { displayName: 'Priced model', contextWindow: 100, pricing: { input: 2, output: 8 } },
  } })
  const save = vi.fn()
  render(<ModelDetailDrawer modelName="priced-model" overrides={{ 'priced-model': { pricingModel: 'reference-model' } }} lang="zh" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  const reference = screen.getByRole('textbox', { name: '计费参考型号' })
  expect(reference).toHaveValue('reference-model')
  await userEvent.clear(reference)
  await userEvent.type(reference, 'new-reference')
  await userEvent.click(screen.getByRole('button', { name: /保存/ }))
  expect(save).toHaveBeenCalledWith('priced-model', expect.objectContaining({ pricingModel: 'new-reference', pricing: undefined }))
})

it('requires complete non-negative custom pricing and preserves explicit zero', async () => {
  const save = vi.fn()
  render(<ModelDetailDrawer modelName="unlisted-model" lang="zh" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  const [input, output] = screen.getAllByPlaceholderText('0.00')
  await userEvent.type(input, '0')
  expect(screen.getByRole('alert')).toHaveTextContent('同时填写输入和输出单价')
  expect(screen.getByRole('button', { name: /保存/ })).toBeDisabled()
  await userEvent.type(output, '0')
  await userEvent.click(screen.getByRole('button', { name: /保存/ }))
  expect(save).toHaveBeenCalledWith('unlisted-model', expect.objectContaining({ pricing: { input: 0, output: 0 } }))
})

it('keeps inherited rates on display and saves a complete connection price only when edited', async () => {
  const modelName = 'migrated-custom-model'
  const save = vi.fn()
  render(<ModelDetailDrawer modelName={modelName} overrides={{ [modelName]: { displayName: 'Connection name' } }}
    parentOverride={{ pricing: { input: 5, output: 20, cachedInput: 1 } }}
    lang="en" onSave={save} onReset={vi.fn()} onClose={vi.fn()} />)
  const [input, output] = screen.getAllByPlaceholderText('0.00')
  expect(input).toHaveValue(5)
  expect(output).toHaveValue(20)
  expect(screen.getByDisplayValue('1')).toBeInTheDocument()
  await userEvent.type(screen.getByDisplayValue('Connection name'), ' updated')
  const saveButton = screen.getByRole('button', { name: 'Save' })
  await userEvent.click(saveButton)
  expect(save).toHaveBeenLastCalledWith(modelName, expect.objectContaining({ pricing: undefined, pricingModel: undefined }))
  await userEvent.clear(input)
  await userEvent.type(input, '6')
  await userEvent.click(saveButton)
  expect(save).toHaveBeenLastCalledWith(modelName, expect.objectContaining({ pricing: { input: 6, output: 20, cachedInput: 1 } }))
})

it('treats rates and billing references as a group when overriding or resetting a connection', async () => {
  const modelName = 'gateway-custom-model'
  const save = vi.fn()
  const reset = vi.fn()
  const parentOverride = { pricingModel: 'parent-reference' }
  const props = { modelName, parentOverride, lang: 'en' as const, onSave: save, onReset: reset, onClose: vi.fn() }
  const { rerender } = render(<ModelDetailDrawer {...props} />)
  const alias = screen.getByRole('textbox', { name: 'Billing reference model' })
  expect(alias).toHaveValue('parent-reference')
  await userEvent.type(screen.getByPlaceholderText(modelName), 'Custom display')
  await userEvent.click(screen.getByRole('button', { name: 'Save' }))
  expect(save).toHaveBeenLastCalledWith(modelName, expect.objectContaining({ pricing: undefined, pricingModel: undefined }))
  const [input, output] = screen.getAllByPlaceholderText('0.00')
  await userEvent.type(input, '6')
  await userEvent.type(output, '20')
  await userEvent.click(screen.getByRole('button', { name: 'Save' }))
  expect(save).toHaveBeenLastCalledWith(modelName, expect.objectContaining({ pricing: { input: 6, output: 20 }, pricingModel: undefined }))
  rerender(<ModelDetailDrawer {...props} overrides={{ [modelName]: { pricing: { input: 6, output: 20 } } }} />)
  expect(alias).toHaveValue('')
  await userEvent.click(screen.getByRole('button', { name: 'Reset to Defaults' }))
  expect(reset).toHaveBeenCalledWith(modelName)
  expect(alias).toHaveValue('parent-reference')
  rerender(<ModelDetailDrawer {...props} parentOverride={{ pricing: { input: 5, output: 20 } }}
    overrides={{ [modelName]: { pricingModel: 'local-reference' } }} />)
  expect(alias).toHaveValue('local-reference')
  expect(input).toHaveValue(null)
  expect(output).toHaveValue(null)
  await userEvent.click(screen.getByRole('button', { name: 'Reset to Defaults' }))
  expect(input).toHaveValue(5)
  expect(output).toHaveValue(20)
  await userEvent.type(alias, 'new-reference')
  await userEvent.click(screen.getByRole('button', { name: 'Save' }))
  expect(save).toHaveBeenLastCalledWith(modelName, expect.objectContaining({ pricing: undefined, pricingModel: 'new-reference' }))
})

it('displays inherited request options without freezing them when only the connection label changes', async () => {
  const save = vi.fn()
  const modelName = 'private-chat'
  render(<ModelDetailDrawer modelName={modelName} lang="en" onSave={save} onReset={vi.fn()} onClose={vi.fn()}
    parentOverride={{ displayName: 'Original', contextWindow: 44444, extraBody: { flag: true },
      temperature: 0.25, capabilities: { vision: true } }}
    overrides={{ [modelName]: { advertisedVideoInput: true, capabilities: { streaming: false } } }} />)
  expect(screen.getByDisplayValue('44444')).toBeInTheDocument()
  expect(screen.getByDisplayValue('0.25')).toBeInTheDocument()
  expect(screen.getByDisplayValue(/"flag": true/)).toBeInTheDocument()
  await userEvent.type(screen.getByDisplayValue('Original'), ' updated')
  await userEvent.click(screen.getByRole('button', { name: 'Save' }))
  const saved = JSON.parse(JSON.stringify(save.mock.calls[0][1]))
  expect(saved).toEqual({ displayName: 'Original updated', advertisedVideoInput: true, capabilities: { streaming: false } })
})
