import type { ToolBrandId } from '../components/ToolBrandIcon'

export const BRAND_TOKEN_MAP: Record<string, ToolBrandId> = {
  x: 'x',
  twitter: 'x',
  google: 'google',
  gdocs: 'google',
  gsheets: 'google',
  gslides: 'google',
  gmail: 'google',
  gcal: 'google',
  gdrive: 'google',
  gemini: 'google',
  github: 'github',
  gh: 'github',
  notion: 'notion',
  figma: 'figma',
  linear: 'linear',
  slack: 'slack',
  chrome: 'chrome',
  chromedevtools: 'chrome',
  playwright: 'chrome',
  tavily: 'tavily',
  exa: 'exa',
  examcp: 'exa',
  perplexity: 'perplexity',
  grok: 'grok',
  xai: 'grok',
  openai: 'openai',
  claude: 'claude',
  anthropic: 'claude',
  kimi: 'kimi',
  moonshot: 'kimi',
  deepseek: 'deepseek',
  ollama: 'ollama',
  zhipu: 'zhipu',
  chatglm: 'zhipu',
  glm: 'zhipu',
  brave: 'brave',
  bravesearch: 'brave',
  bocha: 'bocha',
  serper: 'serper',
  tinyfish: 'tinyfish',
  tinyfishmcp: 'tinyfish',
  searchapi: 'searchapi',
  searxng: 'searxng',
  sofya: 'sofya',
  specstream: 'specstream',
  keenable: 'keenable',
  vercel: 'vercel',
  cloudflare: 'cloudflare',
  huggingface: 'huggingface',
  hf: 'huggingface',
  aws: 'aws',
  azure: 'azure',
  onedrive: 'azure',
  outlook: 'azure',
  sharepoint: 'azure',
  gcp: 'google',
  obsidian: 'obsidian',
  snowflake: 'snowflake',
  zapier: 'zapier',
}

export function matchBrandToken(value: string): ToolBrandId | null {
  const trimmed = value.trim().toLowerCase()
  if (!trimmed) return null
  const compact = trimmed.replace(/[_\-\s]+/g, '')
  if (BRAND_TOKEN_MAP[compact]) return BRAND_TOKEN_MAP[compact]
  for (const part of trimmed.split(/[^a-z0-9]+/)) {
    if (!part || part === 'mcp' || part === 'server' || part === 'plugin' || part === 'official') continue
    if (BRAND_TOKEN_MAP[part]) return BRAND_TOKEN_MAP[part]
  }
  return null
}
