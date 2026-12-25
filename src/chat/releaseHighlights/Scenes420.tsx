import type { ReactNode } from 'react'
import {
  CircleCheck,
  FileCheck2,
  FolderGit2,
  Gauge,
  GitBranch,
  Layers,
  Palette,
  RotateCcw,
  Search,
  ShieldCheck,
  Sparkles,
  Wrench,
  Zap,
} from 'lucide-react'
import type { Lang } from '../../components/i18n'
import './scenes420.css'

type Props = { lang: Lang }

function Scene({ tone, children }: { tone: string; children: ReactNode }) {
  return (
    <div aria-hidden="true" className={`rh420 rh420-${tone}`}>
      <div className="rh420-frame">{children}</div>
    </div>
  )
}

export function SubagentSessionScene({ lang }: Props) {
  const zh = lang === 'zh'
  return (
    <Scene tone="subagents">
      <div className="rh420-paper rh420-parent-card">
        <div className="rh420-head-between">
          <strong>{zh ? '统一 task 子会话并发' : 'Unified Child-Session Dispatch'}</strong>
          <span className="rh420-pill">
            <Sparkles />
            {zh ? '单轨架构' : 'Single-track'}
          </span>
        </div>

        <div className="rh420-lane-grid">
          <div className="rh420-child-box">
            <div className="rh420-role-tag">
              <Search />
              <span>@explore</span>
            </div>
            <p>{zh ? '只读并发扫描调用链与依赖边界' : 'Read-only parallel symbol & call-graph scan'}</p>
            <div className="rh420-child-meta">conv_sub_8f2a · 25 steps</div>
          </div>

          <div className="rh420-child-box is-general">
            <div className="rh420-role-tag">
              <Wrench />
              <span>@general</span>
            </div>
            <p>{zh ? '独立上下文完成模块修改与单测' : 'Isolated worker for edits & unit tests'}</p>
            <div className="rh420-child-meta">conv_sub_c419 · 40 steps</div>
          </div>
        </div>
      </div>

      <div className="rh420-paper rh420-resume-card">
        <div className="rh420-head-between" style={{ marginBottom: '0.48em' }}>
          <span className="rh420-row" style={{ fontSize: '0.84em', fontWeight: 650, color: '#34447c' }}>
            <GitBranch />
            {zh ? '按 session_id 原地续聊或桥接 CLI' : 'Resume via session_id or bridge CLIs'}
          </span>
        </div>
        <div className="rh420-code-line">
          <span>session_id: &quot;conv_sub_8f2a&quot;</span>
          <span className="rh420-ok-badge">
            <CircleCheck />
            {zh ? '历史保留' : 'Persisted'}
          </span>
        </div>
      </div>
    </Scene>
  )
}

export function CodingGuardrailScene({ lang }: Props) {
  const zh = lang === 'zh'
  return (
    <Scene tone="coding">
      <div className="rh420-paper rh420-diff-card">
        <div className="rh420-head-between">
          <strong>{zh ? '4 级缩进感知替换' : '4-Stage Smart Patching'}</strong>
          <span className="rh420-teal-pill">
            <ShieldCheck />
            {zh ? '先读后改已核验' : 'Read verified'}
          </span>
        </div>

        <div className="rh420-diff-block">
          <div className="rh420-diff-del">- let score = compute(input);</div>
          <div className="rh420-diff-add">+ let score = compute_checked(input)?;</div>
          <div className="rh420-diff-add">+tracing::debug!(score, &quot;validated&quot;);</div>
        </div>
      </div>

      <div className="rh420-paper rh420-rules-card">
        <div className="rh420-row" style={{ fontSize: '0.88em', color: '#0f674e' }}>
          <FileCheck2 />
          <strong>{zh ? '层级规则与死循环熔断' : 'Hierarchical Rules & Loop Fuse'}</strong>
        </div>
        <div className="rh420-rule-tags">
          <span className="rh420-rule-chip">AGENTS.md</span>
          <span className="rh420-rule-chip">{zh ? '子目录按需加载' : 'Lazy subdir rules'}</span>
          <span className="rh420-rule-chip">{zh ? '重复失败自动熔断' : 'Loop circuit breaker'}</span>
        </div>
      </div>
    </Scene>
  )
}

export function ContextGovernanceScene({ lang }: Props) {
  const zh = lang === 'zh'
  return (
    <Scene tone="context">
      <div className="rh420-paper rh420-meter-card">
        <div className="rh420-head-between" style={{ marginBottom: 0 }}>
          <strong>{zh ? '双层上下文治理' : 'Dual-Layer Context Governance'}</strong>
          <span className="rh420-pill">
            <Zap />
            {zh ? '缓存命中 94%' : '94% Cache Hit'}
          </span>
        </div>

        <div className="rh420-bar-track">
          <span className="rh420-bar-prefix" />
          <span className="rh420-bar-pruned" />
          <span className="rh420-bar-tail" />
        </div>

        <div className="rh420-legend-row">
          <span>{zh ? '稳定缓存前缀' : 'Stable cache prefix'}</span>
          <span>{zh ? '65% 批量折叠旧输出' : '65% ToolPrune'}</span>
          <span>{zh ? '近期保护窗口' : 'Protected tail'}</span>
        </div>
      </div>

      <div className="rh420-paper rh420-spec-card">
        <div className="rh420-row" style={{ fontSize: '0.88em', color: '#1e3a8a' }}>
          <Layers />
          <strong>{zh ? '75% 后台投机预热摘要' : '75% Background Speculative Summary'}</strong>
        </div>
        <div className="rh420-spec-row">
          <span>{zh ? '全结构指纹核验通过 → 0 等待切换' : 'Fingerprint verified → instant O(1) swap'}</span>
          <CircleCheck />
        </div>
      </div>
    </Scene>
  )
}

export function LspAndRewindScene({ lang }: Props) {
  const zh = lang === 'zh'
  return (
    <Scene tone="lsp-rewind">
      <div className="rh420-paper rh420-lsp-card">
        <div className="rh420-head-between">
          <strong>{zh ? '零配置 LSP 内联诊断' : 'Zero-Config Inline LSP'}</strong>
          <span className="rh420-amber-pill">rust-analyzer · 180ms</span>
        </div>
        <div className="rh420-diag-box">
          error[E0308]: mismatched types at src/engine.rs:42:16
        </div>
      </div>

      <div className="rh420-paper rh420-rewind-card">
        <div className="rh420-row" style={{ fontSize: '0.9em', color: '#9a3412' }}>
          <RotateCcw />
          <strong>{zh ? '回到这里 · 同步退回代码' : 'Rewind Conversation & Code'}</strong>
        </div>
        <div className="rh420-check-row">
          <span className="rh420-check-mark">✓</span>
          <span>
            {zh
              ? '同时回滚这些轮次修改的工作区文件'
              : 'Also revert workspace file changes'}
          </span>
        </div>
      </div>
    </Scene>
  )
}

export function DesignAndPerfScene({ lang }: Props) {
  const zh = lang === 'zh'
  return (
    <Scene tone="design">
      <div className="rh420-paper rh420-token-card">
        <div className="rh420-head-between" style={{ marginBottom: 0 }}>
          <span className="rh420-row">
            <Palette />
            <strong>{zh ? '统一语义令牌与视觉原语' : 'Semantic Tokens & Shared Primitives'}</strong>
          </span>
        </div>

        <div className="rh420-swatches">
          <div className="rh420-swatch">
            <i style={{ background: '#4f46e5' }} />
            <span>Accent</span>
          </div>
          <div className="rh420-swatch">
            <i style={{ background: '#0f766e' }} />
            <span>Success</span>
          </div>
          <div className="rh420-swatch">
            <i style={{ background: '#f1f5f9' }} />
            <span>Surface</span>
          </div>
          <div className="rh420-swatch">
            <i style={{ background: '#1e293b' }} />
            <span>Ink</span>
          </div>
        </div>
      </div>

      <div className="rh420-paper rh420-perf-card">
        <div className="rh420-row" style={{ fontSize: '0.88em', color: '#3f2d9c' }}>
          <Gauge />
          <strong>{zh ? '窗口级分包与工作台流式隔离' : 'Per-Window Bundles & Render Isolation'}</strong>
        </div>
        <div className="rh420-perf-pills">
          <span className="rh420-perf-pill">
            <FolderGit2 />
            {zh ? '样式按需加载' : 'Scoped window CSS'}
          </span>
          <span className="rh420-perf-pill">
            {zh ? '最大化状态记忆' : 'Maximized state restore'}
          </span>
          <span className="rh420-perf-pill">
            {zh ? '模型库 2026-12' : 'Models 2026-12'}
          </span>
        </div>
      </div>
    </Scene>
  )
}
