import { describe, expect, it } from 'vitest'
import type { Settings } from '../api/tauri'
import { createProviderRequestDraft } from '../settings/public/providerDraft'
import {
  canCompleteOnboarding,
  isProviderModelBindingUsable,
  providerHasUsableConfig,
  validateProviderStep,
  webSearchConfigured,
} from './validation'

function baseSettings(overrides: Partial<Settings> = {}): Settings {
  return {
    hotkey: 'CommandOrControl+Alt+T',
    theme: 'system',
    themeColor: 'neutral',
    targetLang: 'auto',
    source: 'openai',
    autoPaste: true,
    launchAtStartup: false,
    translatorProviderId: '',
    translatorModel: '',
    chatProviderId: '',
    chatModel: '',
    defaultModels: {
      chat: { providerId: '', model: '' },
      vision: { providerId: '', model: '' },
      videoAnalysis: { providerId: '', model: '' },
      titleSummary: { providerId: '', model: '' },
      compression: { providerId: '', model: '' },
      imageGeneration: { providerId: '', model: '' },
      promptOptimize: { providerId: '', model: '' },
      advisor: { providerId: '', model: '' },
    },
    providers: [],
    chatTools: {
      servers: [],
      nativeTools: {},
      approvalPolicy: 'auto',
    },
    retryEnabled: true,
    retryAttempts: 3,
    screenshotTranslation: {
      enabled: true,
      hotkey: 'CommandOrControl+Shift+A',
      textHotkey: 'CommandOrControl+Shift+T',
      providerId: '',
      model: '',
    },
    lens: {
      enabled: true,
      hotkey: 'CommandOrControl+Shift+G',
      providerId: '',
      model: '',
    },
    onboardingStatus: 'pending',
    ...overrides,
  } as Settings
}

const testProvider = {
  id: 'p1',
  name: 'Test',
  apiKeys: ['sk-test'],
  baseUrl: 'https://api.example.com/v1',
  availableModels: ['gpt-4o'],
  enabledModels: ['gpt-4o'],
  modelInfo: { 'gpt-4o': { purpose: 'chat', supportsChat: true } },
  enabled: true,
  apiFormat: 'openai_chat' as const,
  request: createProviderRequestDraft(),
}

const configuredBindings = {
  providers: [testProvider],
  screenshotTranslation: {
    enabled: true,
    hotkey: 'CommandOrControl+Shift+A',
    textHotkey: 'CommandOrControl+Shift+T',
    providerId: 'p1',
    model: 'gpt-4o',
  },
  lens: {
    enabled: true,
    hotkey: 'CommandOrControl+Shift+G',
    providerId: 'p1',
    model: 'gpt-4o',
  },
  defaultModels: {
    chat: { providerId: 'p1', model: 'gpt-4o' },
    vision: { providerId: '', model: '' },
    videoAnalysis: { providerId: '', model: '' },
    titleSummary: { providerId: '', model: '' },
    compression: { providerId: '', model: '' },
    imageGeneration: { providerId: '', model: '' },
    promptOptimize: { providerId: '', model: '' },
    advisor: { providerId: '', model: '' },
  },
}

describe('onboarding validation', () => {
  it('detects usable provider config', () => {
    const settings = baseSettings({
      providers: [testProvider],
    })
    expect(providerHasUsableConfig(settings)).toBe(true)
    expect(validateProviderStep(settings).ok).toBe(false)
  })

  it('requires a Chat default model binding rather than auxiliary screen tool bindings', () => {
    const withoutChat = baseSettings({
      ...configuredBindings,
      defaultModels: {
        ...configuredBindings.defaultModels,
        chat: { providerId: '', model: '' },
      },
      chatProviderId: '',
      chatModel: '',
    })
    expect(canCompleteOnboarding(withoutChat)).toBe(false)

    const withoutScreenTools = baseSettings({
      ...configuredBindings,
      screenshotTranslation: {
        enabled: true,
        hotkey: '',
        textHotkey: '',
        providerId: '',
        model: '',
      },
      lens: {
        enabled: true,
        hotkey: '',
        providerId: '',
        model: '',
      },
    })
    expect(canCompleteOnboarding(withoutScreenTools)).toBe(true)
  })

  it.each([{ apiKeys: [] }, { apiKeys: [''] }, { apiKeys: [' ', '\t'] }])('accepts an anonymous provider with key pool $apiKeys', ({ apiKeys }) => {
    const settings = baseSettings({
      ...configuredBindings,
      providers: [{
        ...testProvider,
        apiKeys,
      }],
    })
    expect(isProviderModelBindingUsable(settings, 'p1', 'gpt-4o')).toBe(true)
    expect(canCompleteOnboarding(settings)).toBe(true)
  })

  it('still requires OAuth login even when an API key is present', () => {
    const settings = baseSettings({
      ...configuredBindings,
      providers: [{
        ...testProvider,
        request: { ...testProvider.request, oauth: { provider: 'chatgpt' } },
      }],
    })
    expect(isProviderModelBindingUsable(settings, 'p1', 'gpt-4o')).toBe(false)
    expect(canCompleteOnboarding(settings)).toBe(false)
  })

  it('rejects bindings that point to providers without a base URL', () => {
    const settings = baseSettings({
      ...configuredBindings,
      providers: [{
        ...testProvider,
        baseUrl: '   ',
      }],
    })
    expect(isProviderModelBindingUsable(settings, 'p1', 'gpt-4o')).toBe(false)
    expect(canCompleteOnboarding(settings)).toBe(false)
  })

  it('rejects a cleared or disabled explicit source when another Key offers the same model', () => {
    const source = {
      id: 'key-a', label: 'Key A', apiKey: 'key-a', enabled: true, apiFormat: 'openai_chat' as const,
      enabledModelsConfigured: true, availableModels: ['gpt-4o'], enabledModels: ['gpt-4o'],
      modelInfo: testProvider.modelInfo,
    }
    const binding = { providerId: 'p1', model: 'gpt-4o', connectionId: 'key-b' }
    const settings = baseSettings({
      ...configuredBindings,
      defaultModels: { ...configuredBindings.defaultModels, chat: binding },
    })
    const withSource = (patch: Partial<typeof source>) => ({
      ...settings,
      providers: [{ ...testProvider, connections: [source, { ...source, ...patch, id: 'key-b', apiKey: 'key-b' }] }],
    })
    expect(canCompleteOnboarding(withSource({}))).toBe(true)
    expect(canCompleteOnboarding(withSource({ enabled: false }))).toBe(false)
    expect(canCompleteOnboarding(withSource({ enabledModels: [] }))).toBe(false)
  })

  it('keeps an explicitly empty Chat default clear even with old mirror fields set', () => {
    const settings = baseSettings({
      ...configuredBindings,
      defaultModels: { ...configuredBindings.defaultModels, chat: { providerId: '', model: '' } },
      chatProviderId: 'p1', chatModel: 'gpt-4o',
    })
    expect(canCompleteOnboarding(settings)).toBe(false)
  })

  it('detects configured web search keys', () => {
    const settings = baseSettings({
      lens: {
        enabled: true,
        hotkey: 'CommandOrControl+Shift+G',
        webSearch: {
          enabled: true,
          provider: 'tavily',
          tavilyApiKey: 'tvly-test',
          exaApiKey: '',
          maxResults: 5,
          searchDepth: 'basic',
        },
      },
    })
    expect(webSearchConfigured(settings)).toBe(true)
  })

})
