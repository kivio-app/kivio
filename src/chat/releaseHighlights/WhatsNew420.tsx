import type { ReleaseHighlightEntry } from './catalog'
import {
  CodingGuardrailScene,
  ContextGovernanceScene,
  DesignAndPerfScene,
  LspAndRewindScene,
  SubagentSessionScene,
} from './Scenes420'

export const whatsNew420: ReleaseHighlightEntry = {
  id: 'release-4.2.0-agent-engine-ui',
  version: '4.2.',
  slides: [
    {
      eyebrow: { zh: 'v4.2.0 · 单轨子代理架构', en: 'v4.2.0 · Unified Subagents' },
      title: { zh: '单轨子代理，并发探索与续聊', en: 'Unified subagents that explore & resume' },
      paragraphs: [
        {
          zh: '内置子代理收敛为持久化子会话单轨架构：单一 task 工具默认前台并发返回结果，支持按会话 ID 多轮续聊、后台唤醒与本地 CLI 桥接。',
          en: 'Built-in subagents now run on a single persisted child-session stack: parallel foreground tasks return inline, resume via session_id, or bridge to local CLIs.',
        },
      ],
      features: [
        {
          title: { zh: 'explore 与 general 双核心角色', en: 'Focused explore & general roles' },
          desc: {
            zh: 'explore 专职快速只读检索，general 独立承担多步修改与验证，主上下文保持清爽。',
            en: 'Use read-only explore for fast codebase scans and general for isolated multi-step edits.',
          },
        },
        {
          title: { zh: '会话 ID 持久续聊与重启回看', en: 'Persisted session_id & history' },
          desc: {
            zh: '每次派工对应独立持久化子会话，可跨轮传入 session_id 追问，重启应用后仍可查看记录。',
            en: 'Every child session persists on disk so follow-ups resume cleanly and transcripts survive restarts.',
          },
        },
        {
          title: { zh: '无缝桥接本地 CLI 与工作树', en: 'Bridge to local CLIs & worktrees' },
          desc: {
            zh: '同一入口可按需切至后台异步唤醒，或直接委派给本机编码 CLI 与独立 Git 工作树。',
            en: 'Switch to background wakeups or dispatch directly to local coding CLIs and isolated Git worktrees.',
          },
        },
      ],
      visual: { kind: 'custom', render: (lang) => <SubagentSessionScene lang={lang} /> },
      secondaryLabel: { zh: '跳过', en: 'Skip' },
    },
    {
      eyebrow: { zh: '精准编码与安全护栏', en: 'Precision Coding & Guardrails' },
      title: { zh: '先读后改，4 级缩进感知替换', en: 'Read-before-edit & 4-stage smart patching' },
      paragraphs: [
        {
          zh: '新增会话级文件新鲜度校验与 4 级渐进编辑匹配，自动发现层级 AGENTS.md 规范并在连续重复失败时智能熔断。',
          en: 'Session file freshness tracking pairs with a 4-stage indentation-aware replacer, hierarchical AGENTS.md discovery, and loop circuit breaking.',
        },
      ],
      features: [
        {
          title: { zh: '先读后改与并发改动保护', en: 'Read-before-write & conflict guard' },
          desc: {
            zh: '自动拦截未读盲覆盖与局部读取后的全文件覆盖，外部修改文件后立即提醒重读。',
            en: 'Blocks unread or partial-read full overwrites and catches external file modifications automatically.',
          },
        },
        {
          title: { zh: '4 级匹配与自动缩进平移', en: '4-stage indentation-aware edit' },
          desc: {
            zh: '支持行尾空白容错、按目标块缩进自动对齐新代码及智能标点匹配，大幅降低编辑失败率。',
            en: 'Automatically aligns replacement block indentation and tolerates trailing spaces or smart quotes.',
          },
        },
        {
          title: { zh: '层级 AGENTS.md 与循环熔断', en: 'Hierarchical AGENTS.md & loop fuse' },
          desc: {
            zh: '自动注入仓库层级规则并在读取子目录时按需补齐；连续重复失败自动触发熔断提醒与软收尾。',
            en: 'Loads root-to-cwd AGENTS.md rules with lazy subdirectory discovery and halts runaway repeat loops.',
          },
        },
      ],
      visual: { kind: 'custom', render: (lang) => <CodingGuardrailScene lang={lang} /> },
    },
    {
      eyebrow: { zh: '双层上下文治理', en: 'Dual-Layer Context Governance' },
      title: { zh: '缓存友好剪枝，后台无感预压缩', en: 'Cache-aware pruning & zero-stall compaction' },
      paragraphs: [
        {
          zh: '两层渐进管理长对话：先在保持缓存前缀稳定的前提下批量折叠早期大段工具输出，再于后台提前预热摘要。',
          en: 'Two-layer context management folds older bulky tool outputs without thrashing prompt caches, then pre-warms summaries in the background.',
        },
      ],
      features: [
        {
          title: { zh: '65% 批量剪枝稳住缓存命中', en: '65% cache-preserving batch prune' },
          desc: {
            zh: '达到阈值后一次性冻结折叠早期大体积工具结果，保护近期上下文与技能/计划关键输出。',
            en: 'Commits a single frozen prune boundary for older bulky tool outputs while protecting recent turns and skills.',
          },
        },
        {
          title: { zh: '75% 后台投机预热摘要', en: '75% background speculative summary' },
          desc: {
            zh: '在模型继续工作的同时异步生成历史摘要，避免触及窗口上限时长时间阻塞等待。',
            en: 'Pre-computes conversation summaries asynchronously while you keep working to eliminate compaction stalls.',
          },
        },
        {
          title: { zh: '全结构指纹核验秒级切换', en: 'Fingerprint-verified instant swap' },
          desc: {
            zh: '严格校验工具调用、结果与媒体全结构指纹，到达压缩线时零等待安全切换。',
            en: 'Verifies full message and tool fingerprints before swapping pre-warmed summaries in O(1) time.',
          },
        },
      ],
      visual: { kind: 'custom', render: (lang) => <ContextGovernanceScene lang={lang} /> },
    },
    {
      eyebrow: { zh: 'LSP 诊断 · 代码回滚 · 权限规则', en: 'LSP · Workspace Rewind · Rules' },
      title: { zh: '改完即见诊断，回溯同步退回代码', en: 'Inline LSP errors & one-click code rewind' },
      paragraphs: [
        {
          zh: '零配置探测本机语言服务并在编辑后 350ms 内联回传语法与类型错误；对话「回到这里」支持一键原子回滚工作区代码。',
          en: 'Auto-detects local language servers to return compile errors inline within 350ms, while message rewind can atomically roll back file edits.',
        },
      ],
      features: [
        {
          title: { zh: '零配置 LSP 350ms 内联报错', en: 'Zero-config 350ms inline LSP' },
          desc: {
            zh: '自动识别本机 Rust、TS、Python、Go、C/C++ 语言服务，文件写入当轮即获错误反馈并保持热态。',
            en: 'Detects installed Rust, TS, Python, Go, and C/C++ LSP servers and appends errors right to edit results.',
          },
        },
        {
          title: { zh: '回到这里同步原子回滚文件', en: 'Atomic workspace rollback on rewind' },
          desc: {
            zh: '回溯历史提问时可勾选同步回滚对应轮次的文件改动，不污染 Git 暂存区，遇冲突自动安全恢复。',
            en: 'Optionally revert workspace file changes from rewound turns without touching .git/index, restoring cleanly on conflict.',
          },
        },
        {
          title: { zh: '声明式权限规则与只读 Git 免扰', en: 'Declarative rules & quiet git reads' },
          desc: {
            zh: '支持按工具与通配路径配置 Allow / Ask / Deny（Deny 最高优先），工作区内只读 Git 检查免弹窗。',
            en: 'Configure pattern-based Allow / Ask / Deny rules with Deny precedence and zero-prompt read-only git checks.',
          },
        },
      ],
      visual: { kind: 'custom', render: (lang) => <LspAndRewindScene lang={lang} /> },
    },
    {
      eyebrow: { zh: '统一视觉体系与极速工作台', en: 'Unified Design & Faster Workbench' },
      title: { zh: '统一设计令牌，聊天渲染更轻快', en: 'Unified design tokens & isolated rendering' },
      paragraphs: [
        {
          zh: '全面收敛全局语义配色与共享控件原语，按窗口按需加载样式并隔离聊天工作台流式渲染，模型定价库同步换新。',
          en: 'Unified semantic design tokens and shared UI primitives pair with per-window CSS loading, isolated chat streaming, and updated model data.',
        },
      ],
      features: [
        {
          title: { zh: '全局语义配色与共享原语收敛', en: 'Semantic tokens & shared controls' },
          desc: {
            zh: '统一按钮、状态胶囊、输入框与面板层次令牌，明暗主题过渡更干净一致。',
            en: 'Refined buttons, status pills, inputs, and surface tokens for crisp light and dark themes.',
          },
        },
        {
          title: { zh: '窗口级样式分包与渲染隔离', en: 'Per-window CSS & render isolation' },
          desc: {
            zh: '拆分主窗、浮窗与辅助工具样式包并隔离高频流式状态，降低启动体积与长对话重绘开销。',
            en: 'Splits per-window stylesheets and isolates high-frequency streaming updates for snappier long chats.',
          },
        },
        {
          title: { zh: '窗口最大化记忆与模型库更新', en: 'Window state restore & fresh models' },
          desc: {
            zh: '关闭重开后完整恢复窗口最大化状态，内置模型能力库更新并支持直开 Bot 目录。',
            en: 'Preserves maximized window state across restarts, refreshes the model catalog, and opens Bot folders directly.',
          },
        },
      ],
      visual: { kind: 'custom', render: (lang) => <DesignAndPerfScene lang={lang} /> },
      primaryCta: { label: { zh: '开始使用', en: 'Get Started' }, action: { kind: 'dismiss' } },
    },
  ],
}
