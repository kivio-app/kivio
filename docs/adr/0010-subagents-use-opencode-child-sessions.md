---
status: accepted
supersedes: 0007
---

# 子代理统一为 Child-Session 单轨架构

2026-12-25，用户确认：内置运行时的子代理体系废除繁重的 OMP 多状态机实现与双轨派工入口，统一收敛为基于持久化子会话（Child Session，`conv_sub_<uuid>`）的单轨子代理架构。本决定取代 [ADR-0007](0007-subagents-follow-omp.md)。

## 主要决策

1. **子代理即持久化子会话（Child Session）**：
   - 每个子代理由一条独立的 `Conversation`（ID 前缀 `conv_sub_`，记录所属父对话与角色定义）承载，直接复用 `ConversationRepository`、`SessionHistory`、`FileReadTracker` 与 `run_session` 主循环。
   - 子会话完成单轮后直接落盘结束，内存中不保留驻留会话或 7 分钟 `parked` 冷复活定时器；向同一子代理追问或续做，只需在 `task` 工具传入上轮返回的 `session_id`（兼容 `task_id` 别名）。
   - `conv_sub_*` 仅作为父对话的内部协作子会话，可通过 ID 直接读取或续跑，不进入侧栏顶层对话列表、对话库、Bot 子话题列表或收件箱提醒；删除父对话时级联清理其名下子会话。

2. **单一 `task` 委派入口，移除 `wait` / `eval` / `write agent://`**：
   - 内置 Kivio Agent 只保留一个 `task` 工具，参数为 `{ agent?, description, prompt, session_id?, background?, runtime? }`（兼容 `subagent_type`、`task_id` 别名）。
   - **默认前台并行汇合（`background = false`，`parallel_safe = true`）**：同一模型步内并发调用多个 `task` 时并行执行，完成后当场返回 `session_id` 与 `<task_result>` 正文，父模型无需调用 `wait` 即可在下一步直接汇总结果。
   - **可选显式后台执行（`background = true`）**：仅用于耗时独立后台任务；启动后立即返回运行回执与 `session_id`，完成时通过响应式注入/空闲续轮自动向父对话投递 `<task_result>`。用户手动停止父回合后抑制自动唤醒，直至下一次用户发言解除抑制。
   - 移除 `wait` 常驻工具、`eval` 按需内核与 `write agent://<id>` / `read agent://` 虚拟协议；内置 Kivio Agent 默认不再重复暴露同机 `delegate_task` / `task_status` / `task_cancel`，当 `task` 显式指定 `runtime`（本机外部 CLI 或 `worktree` 隔离）时直接桥接至编排委派层，`Kivio-server` MCP 对外部 CLI 的接口保持不变。

3. **精简内置角色与自定义扩展**：
   - 内置子代理收敛为两个核心角色：
     - `explore`：高速只读代码与资料探索器（仅开放 `read`、`glob`、`grep`、`web_fetch`、`web_search`，步数上限 25，默认 `@smol` 档位模型，不强制 JSON Schema 校验）；
     - `general`：通用多步执行子代理（继承父会话已授权工具与 MCP，剔除 `ask_user`、`todo_*` 与默认递归 `task`，步数上限 40，默认 `@task` 档位模型）。
   - 继续支持通过项目 `.kivio/agents/*.md`、用户 `<appDataDir>/agents/*.md` 与插件 `agents/*.md` 定义或覆盖角色（支持 `steps` 步数上限与 `spawns` 递归白名单），并对旧角色名（`scout`、`reviewer`、`security-reviewer`、`seance`、`task`、`sonic`）提供只读/通用回退映射以兼容既有技能与插件。

## 取舍

- **放弃跨子代理自由点对点 IRC 聊天**：换取确定性的父子调用树、零死锁风险与大幅简化的运行时状态（裁撤约 700 KB 专用状态机与 JSONL 旁路日志）。
- **放弃内置探索角色的刚性 JSON Schema 校验**：避免子代理因字段格式微小偏差反复重试浪费 Token，直接向父代理交付高信噪比 Markdown 证据与行号引用。
