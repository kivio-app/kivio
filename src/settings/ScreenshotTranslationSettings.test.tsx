import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ComponentProps } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { ScreenshotTranslationSettings } from './ScreenshotTranslationSettings'
import { makeProvider, makeSettings } from './tabs/testFixtures'
import { api, type ReplaceTranslationPackStatus } from '../api/tauri'
import { i18n } from '../components/i18n'

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn().mockResolvedValue(() => {}) }))
vi.mock('../api/tauri', async (importOriginal) => ({
  ...await importOriginal<typeof import('../api/tauri')>(),
  api: { thinkingCapabilitiesForModel: vi.fn().mockResolvedValue({ levels: ['low', 'high'], offMode: 'supported' }) },
}))

describe('ScreenshotTranslationSettings', () => {
  it('hides the previous download error after the offline pack is verified', () => {
    const error = 'HTTP onnxruntime.dll: 404 Not Found'
    const missing: ReplaceTranslationPackStatus = {
      tier: 'standard',
      ready: false,
      readyBytes: 0,
      totalBytes: 100,
      missingBytes: 100,
      files: [],
    }
    const props = {
      settings: makeSettings({ providers: [makeProvider()] }),
      isMac: false,
      hasSystemOcr: true,
      defaultPrompts: null,
      rapidOcrStatus: null,
      rapidOcrDownloadState: 'idle',
      rapidOcrDownloadError: '',
      replacePackDownloadState: 'failed',
      replacePackDownloadError: error,
      replacePackProgress: null,
      t: i18n.zh,
      onUpdate: vi.fn(),
      onRefreshRapidOcrStatus: vi.fn(),
      onDownloadRapidOcr: vi.fn(),
      onRefreshReplacePack: vi.fn(),
      onDownloadReplacePack: vi.fn(),
    } satisfies Omit<ComponentProps<typeof ScreenshotTranslationSettings>, 'replacePackStatus'>
    const { rerender } = render(<ScreenshotTranslationSettings {...props} replacePackStatus={missing} />)
    expect(screen.getByText(error, { exact: false })).toBeTruthy()

    rerender(<ScreenshotTranslationSettings {...props} replacePackStatus={{
      ...missing,
      ready: true,
      readyBytes: 100,
      missingBytes: 0,
    }} />)
    expect(screen.getByText(i18n.zh.replaceTranslatePackReady)).toBeTruthy()
    expect(screen.queryByText(error, { exact: false })).toBeNull()
  })

  it('saves effort beside the selected model and clears it when changing models', async () => {
    const onUpdate = vi.fn()
    const model = 'gpt-4o'
    const first = {
      id: 'key-a', label: '账号 A', apiKey: '', enabled: true, apiFormat: 'openai_chat' as const,
      availableModels: [model], enabledModels: [model],
    }
    const second = { ...first, id: 'key-b', label: '账号 B', apiFormat: 'gemini' as const }
    const settings = makeSettings({ providers: [makeProvider({ connections: [first, second] })] })
    settings.screenshotTranslation.connectionId = second.id
    render(<ScreenshotTranslationSettings
      settings={settings}
      isMac={false}
      hasSystemOcr={false}
      defaultPrompts={null}
      rapidOcrStatus={null}
      rapidOcrDownloadState="idle"
      rapidOcrDownloadError=""
      replacePackStatus={null}
      replacePackDownloadState="idle"
      replacePackDownloadError=""
      replacePackProgress={null}
      t={i18n.zh}
      onUpdate={onUpdate}
      onRefreshRapidOcrStatus={vi.fn()}
      onDownloadRapidOcr={vi.fn()}
      onRefreshReplacePack={vi.fn()}
      onDownloadReplacePack={vi.fn()}
    />)
    expect(screen.queryByText(i18n.zh.screenshotTranslationThinking)).toBeNull()
    expect(screen.queryByText(i18n.zh.screenshotTranslationStream)).toBeNull()
    await userEvent.click(await screen.findByRole('button', { name: i18n.zh.reasoningEffort }))
    expect(api.thinkingCapabilitiesForModel).toHaveBeenLastCalledWith(model, 'p1', second.id)
    await userEvent.click(screen.getByRole('option', { name: 'high' }))
    expect(onUpdate).toHaveBeenCalledWith({ thinkingLevel: 'high' })
    const modelButton = screen.getByRole('button', { name: i18n.zh.sectionModel })
    expect(modelButton).toHaveTextContent(/账号 B.*gpt-4o/i)
    await userEvent.click(modelButton)
    await userEvent.click(screen.getByRole('option', { name: /账号 A.*gpt-4o/i }))
    expect(onUpdate).toHaveBeenLastCalledWith({ providerId: 'p1', model, connectionId: first.id, thinkingLevel: '' })
  })
})
