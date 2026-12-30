import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeAll, describe, expect, it, vi } from 'vitest'
import { SetDialog } from './SetDialog'

beforeAll(() => {
  HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute('open', '') }
})

const loadAssistants = async () => [{ id: 'writer', name: '写作助手', created_at: 1, updated_at: 1 }]

describe('SetDialog', () => {
  it('creates a set with only a name; the other fields stay optional', async () => {
    const user = userEvent.setup()
    const onSave = vi.fn()
    render(<SetDialog loadAssistants={loadAssistants} onSave={onSave} onClose={vi.fn()} />)

    const create = screen.getByRole('button', { name: '创建' })
    expect(create).toBeDisabled()
    const name = screen.getByLabelText('集名称')
    expect(name).toHaveFocus()
    await user.type(name, '写作{Enter}')

    expect(onSave).toHaveBeenCalledWith('写作', '', null, null)
  })

  it('saves color, prompt and default assistant, and submits with Ctrl+Enter from the prompt', async () => {
    const user = userEvent.setup()
    const onSave = vi.fn()
    render(<SetDialog loadAssistants={loadAssistants} onSave={onSave} onClose={vi.fn()} />)

    await user.type(screen.getByLabelText('集名称'), '翻译')
    await user.click(screen.getAllByRole('radio')[2])
    await user.click(screen.getByRole('button', { name: '默认助手' }))
    await user.click(await screen.findByRole('option', { name: '写作助手' }))
    await user.type(screen.getByLabelText(/系统提示词/), '译成中文{Control>}{Enter}{/Control}')

    expect(onSave).toHaveBeenCalledWith('翻译', '译成中文', 'writer', '#2f6ff0')
  })

  it('keeps the existing default and unsaved edits when retrying an assistant load', async () => {
    const user = userEvent.setup()
    const onSave = vi.fn()
    const load = vi.fn(loadAssistants).mockRejectedValueOnce(new Error('读取助手失败'))
    const set = { id: 'set', name: '写作', default_assistant_id: 'writer', created_at: 1, updated_at: 1 }
    render(<SetDialog set={set} loadAssistants={load} onSave={onSave} onClose={vi.fn()} />)

    expect(await screen.findByText('读取助手失败')).toBeInTheDocument()
    await user.type(screen.getByLabelText(/系统提示词/), '润色')
    await user.click(screen.getByRole('button', { name: '重试' }))
    expect(onSave).not.toHaveBeenCalled()
    expect(await screen.findByRole('button', { name: '默认助手' })).toHaveTextContent('写作助手')
    await user.click(screen.getByRole('button', { name: '保存' }))
    expect(onSave).toHaveBeenCalledWith('写作', '润色', 'writer', null)
  })

  it('closes from the close button without saving', async () => {
    const user = userEvent.setup()
    const onSave = vi.fn()
    const onClose = vi.fn()
    render(<SetDialog loadAssistants={loadAssistants} onSave={onSave} onClose={onClose} />)
    await user.click(screen.getAllByRole('button', { name: '取消' })[0])
    expect(onClose).toHaveBeenCalledOnce()
    expect(onSave).not.toHaveBeenCalled()
  })
})
