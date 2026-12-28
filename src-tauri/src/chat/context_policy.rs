use super::context_estimate::{request_image_tokens, runtime_message_image_tokens};
#[cfg(test)]
use crate::chat::agent::history::import_history;
use crate::chat::agent::history::{export_history, RuntimeMessage};
use crate::chat::agent::{
    control::AgentRunHandle,
    events::CompactionFact,
    session::{ContextPreparation, ContextReason, ContextSnapshot, ContextUpdate, PolicyProgress},
};
use crate::chat::agent_preparation::{estimate_tokens, estimate_value_tokens};
#[cfg(test)]
use crate::chat::model::{MessagePart, ModelMessage};
use crate::chat::model_metadata::{chat_max_output_tokens_on_wire, context_window_for_model};
use crate::chat::types::{CompactionBoundaryRecord, CompactionReplay, ConversationContextSummary};
use crate::state::AppState;
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

pub use kivio_chat_core::context_policy::{
    adapt_main_user_input_with_note, compression_target_fingerprint, decay_warning_for,
    estimate_chat_message_tokens, estimate_messages_tokens, estimate_runtime_message_tokens,
    is_reasoning_parameter_rejection, is_replayable, prune_runtime_images, read_reminders,
    replacement_body, resolve_compression_target, BudgetState, IMAGE_BYTES_BUDGET,
    OUTPUT_FIT_HEADWAY_TOKENS, PERSISTED_SUMMARY_PREFIX, SUMMARY_OUTPUT_TOKENS,
};

#[derive(Clone)]
pub(crate) struct MainRequestProjection {
    pub app: crate::host::AppHandle,
    pub include_video: bool,
    pub image_omission: Option<String>,
    pub user_message_id: Option<String>,
    pub video_reports: Vec<String>,
    pub language: String,
}

impl MainRequestProjection {
    fn project(
        &self,
        conversation_id: &str,
        history: &[RuntimeMessage],
    ) -> Result<Vec<RuntimeMessage>, String> {
        let mut input = history.to_vec();
        adapt_main_user_input(
            &mut input,
            self.image_omission.as_deref(),
            self.user_message_id.as_deref(),
            if self.include_video {
                &[]
            } else {
                &self.video_reports
            },
            &self.language,
        )?;
        let messages = crate::chat::commands::context::project_canonical_history(
            Some(&self.app),
            conversation_id,
            &input,
            self.include_video,
        )?;
        Ok(messages)
    }
}

fn adapt_main_user_input(
    messages: &mut [RuntimeMessage],
    image_omission: Option<&str>,
    user_message_id: Option<&str>,
    video_reports: &[String],
    language: &str,
) -> Result<(), String> {
    let note = (!video_reports.is_empty())
        .then(|| crate::chat::video_analysis::saved_reports_note(video_reports, language));
    adapt_main_user_input_with_note(messages, image_omission, user_message_id, note)
}

pub(crate) struct ContextPolicy<'a> {
    state: &'a AppState,
    host: &'a dyn crate::chat::tool_runtime::ApplicationHost,
    provider: crate::settings::ModelProvider,
    model: String,
    compression_selection: crate::settings::ModelSelection,
    compression_provider: Option<crate::settings::ModelProvider>,
    settings: crate::settings::Settings,
    conversation_id: String,
    message_id: String,
    max_output_tokens: u32,
    compression_target: String,
    budget_state: BudgetState,
    pub(crate) summary_failure: Option<crate::chat::model::ModelError>,
    last_prompt_tokens: Option<(usize, bool)>,
    tool_schema_tokens: usize,
    candidate: Option<CompactionCandidate>,
    boundaries: Vec<CompactionBoundaryRecord>,
    summary: Option<ConversationContextSummary>,
    projection: Option<MainRequestProjection>,
}

struct CompactionCandidate {
    source_until_message_id: Option<String>,
    summary: String,
    provider_id: String,
    model: String,
    before: usize,
    after: usize,
    window: usize,
    trigger: &'static str,
    completed_tool_rounds: u32,
    rapid_refills: u32,
}

impl<'a> ContextPolicy<'a> {
    pub(crate) fn new(
        state: &'a AppState,
        config: &crate::chat::session_policy::ApplicationRunConfig<'_>,
        host: &'a dyn crate::chat::tool_runtime::ApplicationHost,
    ) -> Self {
        let (compression_selection, compression_provider) = resolve_compression_target(
            &config.settings,
            crate::settings::SessionModel {
                provider_id: &config.provider.id,
                model: &config.model,
                connection_id: config.connection_id.as_deref(),
            },
            Some(&config.provider),
        );
        let compression_target =
            compression_target_fingerprint(&compression_selection, compression_provider.as_ref());
        let remembered_failures =
            host.auto_compact_failures_for_target(&config.conversation_id, &compression_target);
        Self {
            state,
            host,
            provider: config.provider.clone(),
            model: config.model.clone(),
            compression_selection,
            compression_provider,
            settings: config.settings.clone(),
            conversation_id: config.conversation_id.clone(),
            message_id: config.message_id.clone(),
            max_output_tokens: config.max_output_tokens,
            compression_target,
            summary_failure: None,
            budget_state: BudgetState::new(
                remembered_failures,
                config.initial_anchor_total_tokens,
                config.initial_anchor_trailing_estimate,
            ),
            last_prompt_tokens: None,
            tool_schema_tokens: 0,
            candidate: None,
            boundaries: Vec::new(),
            summary: None,
            projection: config.request_projection.clone(),
        }
    }

    fn failed(&mut self, trigger: &str, persist_breaker: bool, progress: &dyn PolicyProgress) {
        self.budget_state.failed();
        if persist_breaker {
            self.host.set_auto_compact_failures_for_target(
                &self.conversation_id,
                &self.compression_target,
                self.budget_state.failures,
            );
        }
        let error_text = self.summary_failure.as_ref().map(|error| {
            let card = crate::chat::recovery_policy::summary_failure_card(
                error,
                &crate::settings::resolve_chat_language(&self.settings),
            );
            match card.detail {
                Some(detail) => format!("{}\n{detail}", card.reason),
                None => card.reason,
            }
        });
        progress.compaction_failed(Some(trigger), error_text.as_deref());
    }

    pub(crate) fn transform_context(
        &self,
        history: &[RuntimeMessage],
    ) -> Result<Vec<RuntimeMessage>, String> {
        let mut messages = self.project(history)?;
        prune_runtime_images(&mut messages, IMAGE_BYTES_BUDGET);
        Ok(messages)
    }

    fn project(&self, history: &[RuntimeMessage]) -> Result<Vec<RuntimeMessage>, String> {
        let mut messages = match &self.projection {
            Some(projection) => projection.project(&self.conversation_id, history)?,
            None => history.to_vec(),
        };
        if crate::chat::model_metadata::model_supports_vision(Some(&self.provider), &self.model)
            == Some(false)
        {
            for message in &mut messages {
                if let Some(model) = message.model_message_mut() {
                    model.content.retain(|part| {
                        !matches!(
                            part,
                            crate::chat::model::MessagePart::Image { .. }
                                | crate::chat::model::MessagePart::ImageUrl { .. }
                        )
                    });
                }
            }
        }
        Ok(messages)
    }

    pub(crate) async fn prepare_context(
        &mut self,
        reason: ContextReason,
        run: ContextSnapshot<'_>,
        control: AgentRunHandle,
        progress: &dyn PolicyProgress,
    ) -> Result<ContextPreparation, String> {
        self.summary_failure = None;
        let mut messages = self.project(run.history)?;
        let saved_bytes = prune_runtime_images(&mut messages, IMAGE_BYTES_BUDGET);
        let window = context_window_for_model(Some(&self.provider), &self.model).0;
        let window = if window == 0 { 200_000 } else { window };
        let schema_tokens = run
            .tools
            .iter()
            .map(|tool| estimate_value_tokens(&tool.to_openai_tool()))
            .sum();
        self.tool_schema_tokens = schema_tokens;
        let estimate_full = estimate_runtime_request_tokens(&messages, &self.provider, &self.model)
            .saturating_add(schema_tokens);
        let decision = self.budget_state.assess(
            reason,
            &run,
            window,
            self.max_output_tokens,
            self.host.compaction_threshold(window),
            &self.provider.api_format,
            estimate_full,
            saved_bytes > 0,
        );
        self.last_prompt_tokens = Some((decision.before, decision.anchored));
        let estimated = decision.before;
        let budget = decision.budget;
        let trigger = decision.trigger;
        let rapid_refills = decision.rapid_refills;
        let mut result = ContextPreparation {
            update: None,
            blocked: control.active() && decision.blocked,
        };
        if !decision.summarize {
            if matches!(reason, ContextReason::BeforeRequest) {
                if let Some(pruned_calls) =
                    kivio_agent_sdk::context::plan_batch_tool_prune(run.history, window, estimated)
                {
                    self.last_prompt_tokens = None;
                    result.update = Some(ContextUpdate::ToolPruned(pruned_calls));
                    return Ok(result);
                }
                if budget > 0
                    && estimated >= budget.saturating_mul(75) / 100
                    && run.history.len() >= 6
                {
                    self.maybe_spawn_speculative_compaction(
                        run.history,
                        &messages,
                        window,
                        budget,
                        schema_tokens,
                    );
                }
            }
            return Ok(result);
        }
        if matches!(reason, ContextReason::BeforeRequest) {
            if let Some(ready) = self
                .state
                .chat_resources()
                .take_speculative_compaction(&self.conversation_id)
            {
                let end = ready.plan.covered.end;
                if end <= run.history.len()
                    && runtime_slice_fingerprint(&run.history[..end], &self.compression_target)
                        == ready.covered_hash
                {
                    let mut compacted = run.history.to_vec();
                    compacted.splice(ready.plan.covered.clone(), ready.plan.replacement.clone());
                    if let Ok(mut projected) = self.project(&compacted) {
                        prune_runtime_images(&mut projected, IMAGE_BYTES_BUDGET);
                        let after = estimate_runtime_request_tokens(
                            &projected,
                            &self.provider,
                            &self.model,
                        )
                        .saturating_add(schema_tokens);
                        if self.budget_state.accepts(estimate_full, after, budget) {
                            let source_until_message_id =
                                run.history.iter().rev().find_map(|message| {
                                    message
                                        .source
                                        .get("_ui_message_id")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                });
                            progress.compaction("started", Some(trigger), None);
                            self.candidate = Some(CompactionCandidate {
                                source_until_message_id,
                                summary: ready.summary,
                                provider_id: ready.provider_id,
                                model: ready.model,
                                before: estimated,
                                after,
                                window,
                                trigger,
                                completed_tool_rounds: run.completed_tool_rounds,
                                rapid_refills,
                            });
                            self.last_prompt_tokens = None;
                            result.update = Some(ContextUpdate::Compacted(ready.plan));
                            result.blocked = false;
                            return Ok(result);
                        }
                    }
                }
            }
        }
        progress.compaction("started", Some(trigger), None);
        let model = self.compression_selection.model.clone();
        let Some(provider) = self.compression_provider.as_ref() else {
            let provider_id = &self.compression_selection.provider_id;
            self.summary_failure = Some(crate::chat::model::ModelError::with_kind(
                format!("Compression provider '{provider_id}' or its selected connection is unavailable"),
                crate::chat::model::ModelErrorKind::InvalidRequest,
            ));
            self.failed(trigger, true, progress);
            return Ok(result);
        };
        let outcome = summarize_runtime_history(
            self.state,
            provider,
            &model,
            &messages,
            true,
            Some(kivio_agent_sdk::context::HistoryBudget::new(
                kivio_agent_sdk::context::request_context_budget(window, self.max_output_tokens),
                budget,
                schema_tokens,
                &|input| estimate_request_tokens(input, Some(&self.provider), &self.model),
            )),
            chat_max_output_tokens_on_wire(
                Some(provider),
                &model,
                self.settings.chat.max_output_tokens,
            )
            .min(SUMMARY_OUTPUT_TOKENS),
            &self.conversation_id,
            &self.message_id,
            Some(Box::pin(control.wait_inactive())),
            Some(progress),
        )
        .await;
        match outcome {
            Ok(Some((plan, summary))) => {
                let source_until_message_id = run.history.iter().rev().find_map(|message| {
                    message
                        .source
                        .get("_ui_message_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                let mut compacted = run.history.to_vec();
                compacted.splice(plan.covered.clone(), plan.replacement.clone());
                let mut compacted = self.project(&compacted)?;
                prune_runtime_images(&mut compacted, IMAGE_BYTES_BUDGET);
                let after =
                    estimate_runtime_request_tokens(&compacted, &self.provider, &self.model)
                        .saturating_add(schema_tokens);
                if !self.budget_state.accepts(estimate_full, after, budget) {
                    self.failed(trigger, true, progress);
                    return Ok(result);
                }
                self.candidate = Some(CompactionCandidate {
                    source_until_message_id,
                    summary,
                    provider_id: provider.id.clone(),
                    model,
                    before: estimated,
                    after,
                    window,
                    trigger,
                    completed_tool_rounds: run.completed_tool_rounds,
                    rapid_refills,
                });
                self.last_prompt_tokens = None;
                result.update = Some(ContextUpdate::Compacted(plan));
                result.blocked = false;
            }
            Ok(None) => progress.compaction("skipped", Some(trigger), None),
            Err(error) if error.is_cancelled() => {
                progress.compaction("interrupted", Some(trigger), None);
                result.blocked = false;
            }
            Err(error) => {
                let persist_breaker = !matches!(
                    error.kind,
                    crate::chat::model::ModelErrorKind::RateLimited
                        | crate::chat::model::ModelErrorKind::Timeout
                        | crate::chat::model::ModelErrorKind::Transport
                        | crate::chat::model::ModelErrorKind::ProviderUnavailable
                );
                self.summary_failure = Some(error);
                self.failed(trigger, persist_breaker, progress);
            }
        }
        result.blocked &= control.active();
        Ok(result)
    }

    /// Fits the request's output cap beside its prompt. The window, not the model's
    /// output cap, decides when to compact (Pi/OMP); a large cap only shrinks per request.
    pub(crate) fn fit_request_output(
        &self,
        call: &mut kivio_agent_sdk::agent::provider_runtime::ModelCall,
    ) -> Result<(), String> {
        let window = context_window_for_model(Some(&self.provider), &self.model).0;
        let window = if window == 0 { 200_000 } else { window };
        let prompt = if let Some((reported, true)) = self.last_prompt_tokens {
            reported.saturating_add(OUTPUT_FIT_HEADWAY_TOKENS)
        } else {
            let mut messages = self.project(&call.history)?;
            prune_runtime_images(&mut messages, IMAGE_BYTES_BUDGET);
            let local = estimate_runtime_request_tokens(&messages, &self.provider, &self.model)
                .saturating_add(
                    call.tools
                        .iter()
                        .map(|tool| estimate_value_tokens(&tool.to_openai_tool()))
                        .sum::<usize>(),
                );
            // Character estimates are only a fallback when no provider usage report exists.
            local
                .saturating_add(local.div_ceil(10))
                .saturating_add(OUTPUT_FIT_HEADWAY_TOKENS)
        };
        call.options.max_tokens =
            kivio_agent_sdk::context::fit_output_tokens(window, prompt, call.options.max_tokens);
        Ok(())
    }

    pub(crate) fn request_blocked(
        &self,
        history: &[RuntimeMessage],
        additional: &[RuntimeMessage],
    ) -> bool {
        let window = context_window_for_model(Some(&self.provider), &self.model).0;
        let window = if window == 0 { 200_000 } else { window };
        let mut request = Vec::with_capacity(history.len() + additional.len());
        request.extend_from_slice(history);
        request.extend_from_slice(additional);
        let Ok(mut request) = self.project(&request) else {
            return true;
        };
        prune_runtime_images(&mut request, IMAGE_BYTES_BUDGET);
        estimate_runtime_request_tokens(&request, &self.provider, &self.model)
            .saturating_add(self.tool_schema_tokens)
            > kivio_agent_sdk::context::hard_context_limit(window, self.max_output_tokens)
    }

    pub(crate) async fn checkpoint_compaction(
        &mut self,
        identity: kivio_agent_sdk::agent::events::AgentRunIdentity<'_>,
        history: &kivio_agent_sdk::agent::SessionHistory,
    ) -> Result<(), String> {
        let candidate = self.candidate.as_ref().ok_or("No prepared compaction")?;
        // A long tool run can summarize its last UI-tagged input. Until the reply
        // is saved, later tool rounds have no UI id of their own.
        let records = candidate
            .source_until_message_id
            .as_ref()
            .or_else(|| self.boundaries.last().map(|b| &b.source_until_message_id))
            .cloned()
            .map(|source_until_message_id| {
                let created_at = chrono::Local::now().timestamp();
                let summary = ConversationContextSummary {
                    id: format!("ctxsum_{}", uuid::Uuid::new_v4()),
                    content: candidate.summary.clone(),
                    source_message_ids: Vec::new(),
                    source_until_message_id: source_until_message_id.clone(),
                    token_estimate_before: candidate.before,
                    token_estimate_after: estimate_tokens(&candidate.summary),
                    created_at,
                    provider_id: candidate.provider_id.clone(),
                    model: candidate.model.clone(),
                    stale: false,
                    file_ledger: None,
                    replay: None,
                };
                let boundary = CompactionBoundaryRecord {
                    id: format!("ctxbd_{}", uuid::Uuid::new_v4()),
                    display_after_message_id: Some(source_until_message_id.clone()),
                    source_until_message_id,
                    token_estimate_before: candidate.before,
                    token_estimate_after: candidate.after,
                    summary_content: candidate.summary.clone(),
                    trigger: candidate.trigger.to_string(),
                    created_at,
                };
                (boundary, summary)
            });
        self.host
            .checkpoint_compaction(identity, history, records.as_ref())
            .await?;
        if let Some((boundary, mut summary)) = records {
            summary.replay = Some(CompactionReplay {
                through_message_id: self.message_id.clone(),
                messages: Vec::new(),
            });
            self.boundaries.push(boundary);
            self.summary = Some(summary);
        }
        Ok(())
    }

    pub(crate) fn context_applied(&mut self, progress: &dyn PolicyProgress) {
        let Some(candidate) = self.candidate.take() else {
            return;
        };
        self.last_prompt_tokens = None;
        self.budget_state
            .applied(candidate.completed_tool_rounds, candidate.rapid_refills);
        self.host.set_auto_compact_failures_for_target(
            &self.conversation_id,
            &self.compression_target,
            0,
        );
        progress.context_reset(Some(candidate.window as u64));
        if let Some(boundary) = self.boundaries.last() {
            progress.compaction(
                "completed",
                Some(candidate.trigger),
                Some(CompactionFact {
                    id: &boundary.id,
                    covered_through: &boundary.source_until_message_id,
                    history_tail: boundary.display_after_message_id.as_deref(),
                    tokens_before: boundary.token_estimate_before,
                    tokens_after: boundary.token_estimate_after,
                    summary: &boundary.summary_content,
                    trigger: &boundary.trigger,
                    created_at: boundary.created_at,
                }),
            );
        } else {
            progress.compaction("completed", Some(candidate.trigger), None);
        }
    }

    pub(crate) fn context_rejected(&mut self, phase: &str, progress: &dyn PolicyProgress) {
        if let Some(candidate) = self.candidate.take() {
            progress.compaction(phase, Some(candidate.trigger), None);
        }
    }

    pub(crate) fn finish_run(
        &mut self,
        history: &[RuntimeMessage],
    ) -> (
        Vec<CompactionBoundaryRecord>,
        Option<ConversationContextSummary>,
    ) {
        if let Some(replay) = self
            .summary
            .as_mut()
            .and_then(|summary| summary.replay.as_mut())
        {
            replay.messages = replacement_body(&export_history(history));
        }
        (std::mem::take(&mut self.boundaries), self.summary.take())
    }

    fn maybe_spawn_speculative_compaction(
        &self,
        raw_history: &[RuntimeMessage],
        projected_messages: &[RuntimeMessage],
        window: usize,
        budget: usize,
        schema_tokens: usize,
    ) {
        use crate::host::Manager;
        let Some(projection) = &self.projection else {
            return;
        };
        let snapshot_hash = runtime_slice_fingerprint(raw_history, &self.compression_target);
        if !self
            .state
            .chat_resources()
            .try_begin_speculative_compaction(&self.conversation_id, snapshot_hash, |ready| {
                let end = ready.plan.covered.end;
                end <= raw_history.len()
                    && runtime_slice_fingerprint(&raw_history[..end], &self.compression_target)
                        == ready.covered_hash
            })
        {
            return;
        }
        let comp_model = self.compression_selection.model.clone();
        let Some(comp_provider) = self.compression_provider.clone() else {
            self.state.chat_resources().finish_speculative_compaction(
                &self.conversation_id,
                snapshot_hash,
                None,
            );
            return;
        };
        let app = projection.app.clone();
        let conversation_id = self.conversation_id.clone();
        let message_id = self.message_id.clone();
        let session_provider = self.provider.clone();
        let session_model = self.model.clone();
        let max_output_tokens = self.max_output_tokens;
        let summary_max_tokens = chat_max_output_tokens_on_wire(
            Some(&comp_provider),
            &comp_model,
            self.settings.chat.max_output_tokens,
        )
        .min(SUMMARY_OUTPUT_TOKENS);
        let compression_target = self.compression_target.clone();
        let raw_snapshot = raw_history.to_vec();
        let messages_snapshot = projected_messages.to_vec();

        crate::host::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            let outcome = summarize_runtime_history(
                state.inner(),
                &comp_provider,
                &comp_model,
                &messages_snapshot,
                true,
                Some(kivio_agent_sdk::context::HistoryBudget::new(
                    kivio_agent_sdk::context::request_context_budget(window, max_output_tokens),
                    budget,
                    schema_tokens,
                    &|input| {
                        estimate_request_tokens(input, Some(&session_provider), &session_model)
                    },
                )),
                summary_max_tokens,
                &conversation_id,
                &message_id,
                None,
                None,
            )
            .await;
            let ready = match outcome {
                Ok(Some((plan, summary))) if plan.covered.end <= raw_snapshot.len() => {
                    let covered_hash = runtime_slice_fingerprint(
                        &raw_snapshot[..plan.covered.end],
                        &compression_target,
                    );
                    Some(crate::chat::resources::SpeculativeCompactionReady {
                        covered_hash,
                        plan,
                        summary,
                        provider_id: comp_provider.id.clone(),
                        model: comp_model,
                    })
                }
                _ => None,
            };
            state.chat_resources().finish_speculative_compaction(
                &conversation_id,
                snapshot_hash,
                ready,
            );
        });
    }
}

fn runtime_slice_fingerprint(messages: &[RuntimeMessage], compression_target: &str) -> u64 {
    use crate::chat::model::MessagePart;
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // 同一段历史在切换压缩来源后不能继续使用先前连接的预压缩结果。
    compression_target.hash(&mut hasher);
    messages.len().hash(&mut hasher);
    for msg in messages {
        msg.role().map(|r| r.as_str()).hash(&mut hasher);
        msg.source
            .get("_ui_message_id")
            .and_then(Value::as_str)
            .hash(&mut hasher);
        if let Some(model) = msg.model_message() {
            model.content.len().hash(&mut hasher);
            for part in &model.content {
                match part {
                    MessagePart::Text { text } => {
                        0u8.hash(&mut hasher);
                        text.hash(&mut hasher);
                    }
                    MessagePart::Reasoning { text } => {
                        1u8.hash(&mut hasher);
                        text.hash(&mut hasher);
                    }
                    MessagePart::ToolCall {
                        id,
                        name,
                        arguments_raw,
                        ..
                    } => {
                        2u8.hash(&mut hasher);
                        id.hash(&mut hasher);
                        name.hash(&mut hasher);
                        arguments_raw.hash(&mut hasher);
                    }
                    MessagePart::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                        artifacts,
                    } => {
                        3u8.hash(&mut hasher);
                        tool_call_id.hash(&mut hasher);
                        is_error.hash(&mut hasher);
                        content.hash(&mut hasher);
                        artifacts.len().hash(&mut hasher);
                    }
                    MessagePart::Image {
                        mime_type,
                        data,
                        path,
                        ..
                    } => {
                        4u8.hash(&mut hasher);
                        mime_type.hash(&mut hasher);
                        path.hash(&mut hasher);
                        data.len().hash(&mut hasher);
                        data.get(..data.len().min(128)).hash(&mut hasher);
                    }
                    MessagePart::ImageUrl { url, .. } => {
                        5u8.hash(&mut hasher);
                        url.hash(&mut hasher);
                    }
                    MessagePart::Video {
                        mime_type,
                        data,
                        path,
                    } => {
                        6u8.hash(&mut hasher);
                        mime_type.hash(&mut hasher);
                        path.hash(&mut hasher);
                        data.len().hash(&mut hasher);
                    }
                    other => {
                        7u8.hash(&mut hasher);
                        if let Ok(serialized) = serde_json::to_string(other) {
                            serialized.hash(&mut hasher);
                        }
                    }
                }
            }
        } else {
            msg.text_content().hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[cfg(test)]
use kivio_agent_sdk::context::summary_message;

pub(crate) fn estimate_request_tokens(
    messages: &[Value],
    provider: Option<&crate::settings::ModelProvider>,
    model: &str,
) -> usize {
    estimate_messages_tokens(messages).saturating_add(
        messages
            .iter()
            .map(|m| request_image_tokens(m, provider, model))
            .sum::<usize>(),
    )
}

fn estimate_runtime_request_tokens(
    messages: &[RuntimeMessage],
    provider: &crate::settings::ModelProvider,
    model: &str,
) -> usize {
    messages
        .iter()
        .map(|m| {
            estimate_runtime_message_tokens(m)
                + runtime_message_image_tokens(m, Some(provider), model)
        })
        .sum()
}

struct AppSummaryProjection<'a> {
    provider: &'a crate::settings::ModelProvider,
}
impl kivio_agent_sdk::context::SummaryProjection for AppSummaryProjection<'_> {
    fn estimate_request_tokens(&self, messages: &[Value], model: &str) -> usize {
        estimate_request_tokens(messages, Some(self.provider), model)
    }
    fn supplemental(&self, old: &[Value], kept: &[Value], budget: usize) -> Vec<Value> {
        let mut context = Vec::new();
        if crate::chat::agent_preparation::latest_runtime_context(kept).is_none() {
            if let Some(runtime) = crate::chat::agent_preparation::latest_runtime_context(old) {
                context.push(runtime.clone());
            }
        }
        let remaining = budget.saturating_sub(estimate_messages_tokens(&context));
        context.extend(read_reminders(old, kept, remaining));
        context
    }
}
#[allow(clippy::too_many_arguments)]
pub(crate) async fn summarize_runtime_history(
    state: &AppState,
    provider: &crate::settings::ModelProvider,
    model: &str,
    messages: &[RuntimeMessage],
    automatic: bool,
    history_budget: Option<kivio_agent_sdk::context::HistoryBudget<'_>>,
    max_output: u32,
    conversation_id: &str,
    message_id: &str,
    cancel: Option<crate::chat::agent::session::PolicyFuture<'_, ()>>,
    progress: Option<&dyn PolicyProgress>,
) -> kivio_agent_sdk::context::SummaryResult {
    summarize_runtime_history_with_instructions(
        state,
        provider,
        model,
        messages,
        automatic,
        history_budget,
        max_output,
        conversation_id,
        message_id,
        None,
        cancel,
        progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn summarize_runtime_history_with_instructions(
    state: &AppState,
    provider: &crate::settings::ModelProvider,
    model: &str,
    messages: &[RuntimeMessage],
    automatic: bool,
    history_budget: Option<kivio_agent_sdk::context::HistoryBudget<'_>>,
    max_output: u32,
    conversation_id: &str,
    message_id: &str,
    custom_instructions: Option<&str>,
    cancel: Option<crate::chat::agent::session::PolicyFuture<'_, ()>>,
    progress: Option<&dyn PolicyProgress>,
) -> kivio_agent_sdk::context::SummaryResult {
    // Allow one transient reconnect per batch when retries are enabled. The
    // summary planner alone handles overflow by changing the batch, never HTTP.
    let attempts = crate::api::effective_retry_attempts(&state.settings_read()).min(2);
    let runtime = crate::chat::model::agent_runtime::AppAgentModel::new(state, provider, attempts);
    let (thinking_enabled, thinking_level) =
        crate::chat::model_metadata::lightweight_thinking_for_model(Some(provider), model);
    let off_mode =
        crate::chat::model_metadata::thinking_capabilities_for_model(Some(provider), model)
            .off_mode;
    let reasoning_supported =
        (off_mode == crate::chat::model_metadata::ThinkingOffMode::NotApplicable).then_some(false);
    let mut options = kivio_agent_sdk::context::SummaryOptions::new(
        &provider.id,
        model,
        context_window_for_model(Some(provider), model).0,
    );
    options.options.max_tokens = max_output;
    options.options.thinking_enabled = thinking_enabled;
    options.options.thinking_level = thinking_level;
    options.automatic = automatic;
    options.custom_instructions = custom_instructions
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    options.capabilities = Some(crate::chat::model::ModelCapabilities {
        reasoning: reasoning_supported,
        vision: crate::chat::model_metadata::model_supports_vision(Some(provider), model),
        ..Default::default()
    });
    options.metadata.conversation_id = Some(conversation_id.into());
    options.metadata.message_id = Some(message_id.into());
    let projection = AppSummaryProjection { provider };
    let can_fallback_without_effort = off_mode
        == crate::chat::model_metadata::ThinkingOffMode::Unknown
        && options.options.thinking_level.is_some();
    let mut cancel = cancel;
    let first_cancel = cancel
        .as_mut()
        .map(|fut| Box::pin(fut.as_mut()) as crate::chat::agent::session::PolicyFuture<'_, ()>);
    let outcome = kivio_agent_sdk::context::summarize_history_with_budget(
        &runtime,
        &options,
        messages,
        first_cancel,
        progress,
        Some(&projection),
        history_budget,
    )
    .await;
    if can_fallback_without_effort
        && matches!(
            outcome,
            Err(ref error)
                if error.kind == crate::chat::model::ModelErrorKind::InvalidRequest
                    && is_reasoning_parameter_rejection(&error.message)
        )
    {
        options.options.thinking_level = None;
        return kivio_agent_sdk::context::summarize_history_with_budget(
            &runtime,
            &options,
            messages,
            cancel,
            progress,
            Some(&projection),
            history_budget,
        )
        .await;
    }
    outcome
}

#[cfg(test)]
pub(crate) enum CompactOutcome {
    Compacted(Vec<Value>, String),
    Skipped,
    Cancelled,
    Failed,
}
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn summarize_history(
    state: &AppState,
    provider: &crate::settings::ModelProvider,
    model: &str,
    messages: &[Value],
    automatic: bool,
    _tools: &[crate::chat::model::ModelTool],
    max_output: u32,
    conversation_id: &str,
    message_id: &str,
    cancel: Option<crate::chat::agent::session::PolicyFuture<'_, ()>>,
    progress: Option<&dyn PolicyProgress>,
) -> CompactOutcome {
    let mut runtime = import_history(messages.to_vec());
    match summarize_runtime_history(
        state,
        provider,
        model,
        &runtime,
        automatic,
        None,
        max_output,
        conversation_id,
        message_id,
        cancel,
        progress,
    )
    .await
    {
        Ok(Some((plan, text))) => {
            runtime.splice(plan.covered, plan.replacement);
            CompactOutcome::Compacted(export_history(&runtime), text)
        }
        Ok(None) => CompactOutcome::Skipped,
        Err(error) if error.is_cancelled() => CompactOutcome::Cancelled,
        Err(_) => CompactOutcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::agent::loop_::tests::{test_app_state, test_run_config, TestHost};

    #[test]
    fn compaction_and_prefetch_pin_the_selected_source_even_for_the_same_model() {
        let app = test_app_state();
        let mut config = test_run_config(&app, "http://unused.invalid");
        let mut provider = config.provider.clone();
        provider.connections = ["a", "b"]
            .into_iter()
            .map(|id| crate::settings::ProviderConnection {
                id: id.into(),
                api_key: format!("fixture-{id}"),
                enabled_models: vec![config.model.clone()],
                ..Default::default()
            })
            .collect();
        config.provider = provider.resolve_connection_for_model_id(&config.model, Some("a"));
        config.connection_id = Some("a".into());
        config.settings.providers = vec![provider.clone()];
        let host = TestHost::default();
        let initial = ContextPolicy::new(&app, &config, &host);
        assert_eq!(
            initial.compression_provider.as_ref().unwrap().connections[0].id,
            "a"
        );
        config.settings.default_models.compression = crate::settings::DefaultModelSelection {
            provider_id: provider.id,
            model: config.model.clone(),
            connection_id: Some("b".into()),
        };
        let pinned = ContextPolicy::new(&app, &config, &host);
        assert_eq!(
            pinned.compression_provider.as_ref().unwrap().connections[0].id,
            "b"
        );
        assert_ne!(
            runtime_slice_fingerprint(&[], &initial.compression_target),
            runtime_slice_fingerprint(&[], &pinned.compression_target)
        );
        config.settings.providers[0].connections[1].enabled = false;
        assert!(ContextPolicy::new(&app, &config, &host)
            .compression_provider
            .is_none());
    }

    #[tokio::test]
    async fn repeated_compaction_keeps_latest_summary_after_ui_anchor_is_summarized() {
        use kivio_agent_sdk::agent::{
            events::AgentRunIdentity, session::CompactionPlan, SessionHistory,
        };

        struct ExpectedBoundary(&'static str);
        impl PolicyProgress for ExpectedBoundary {
            fn compaction(
                &self,
                phase: &str,
                _: Option<&str>,
                boundary: Option<CompactionFact<'_>>,
            ) {
                assert_eq!(phase, "completed");
                let boundary = boundary.expect("the completed event must carry the new checkpoint");
                assert_eq!(boundary.covered_through, "question");
                assert_eq!(boundary.summary, self.0);
            }
            fn context_reset(&self, _: Option<u64>) {}
        }

        let app = test_app_state();
        let config = test_run_config(&app, "http://unused.invalid");
        let host = TestHost::default();
        let mut policy = ContextPolicy::new(&app, &config, &host);
        let identity = AgentRunIdentity {
            conversation_id: &config.conversation_id,
            run_id: &config.run_id,
            message_id: &config.message_id,
            generation: config.generation,
        };
        let mut history = SessionHistory::from(import_history(vec![
            json!({"role":"user","content":"task","_ui_message_id":"question"}),
        ]));
        for (id, summary, anchor) in [("one", "first", Some("question")), ("two", "second", None)] {
            let end = history.context().len();
            history.extend(import_history(vec![
                json!({"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"read","arguments":"{}"}}]}),
                json!({"role":"tool","tool_call_id":id,"content":id}),
            ]));
            history
                .compact(CompactionPlan {
                    covered: 0..end,
                    replacement: import_history(vec![summary_message(summary)]),
                })
                .unwrap();
            policy.candidate = Some(CompactionCandidate {
                source_until_message_id: anchor.map(str::to_owned),
                summary: summary.into(),
                provider_id: config.provider.id.clone(),
                model: config.model.clone(),
                before: 1000,
                after: 300,
                window: 4096,
                trigger: "agent_loop",
                completed_tool_rounds: 1,
                rapid_refills: 0,
            });
            policy
                .checkpoint_compaction(identity, &history)
                .await
                .unwrap();
            policy.context_applied(&ExpectedBoundary(summary));
        }
        let (boundaries, summary) = policy.finish_run(history.context());
        let summary = summary.unwrap();
        assert_eq!(summary.content, "second");
        assert_eq!(summary.source_until_message_id, "question");
        assert_eq!(
            summary.replay.unwrap().messages,
            export_history(&history.context()[1..])
        );
        assert_eq!(boundaries.len(), 2);
        assert_ne!(boundaries[0].id, boundaries[1].id);
        assert_eq!(boundaries[1].summary_content, "second");
    }

    #[test]
    fn media_observations_only_adapt_the_target_user_request() {
        let facts = import_history(vec![
            json!({"role":"user", "content":[{"type":"text", "text":"look"}, {"type":"image_url", "image_url":{"url":"https://example.org/a.png"}}], "_ui_message_id":"u1"}),
            json!({"role":"assistant", "tool_calls":[{"id":"call", "type":"function", "function":{"name":"read", "arguments":"{}"}}]}),
            json!({"role":"tool", "tool_call_id":"call", "content":"saved result"}),
            json!({"role":"user", "content":"<kivio_runtime_context>resources</kivio_runtime_context>"}),
        ]);
        let mut request = facts.clone();
        adapt_main_user_input(
            &mut request,
            Some("u1"),
            Some("u1"),
            &["The car is blue".into()],
            "en",
        )
        .unwrap();
        assert_eq!(request.len(), facts.len());
        assert_eq!(&request[1..], &facts[1..]);
        assert_eq!(request[0].source, facts[0].source);
        let wire = export_history(&request);
        assert!(wire[0].to_string().contains("The car is blue"));
        assert!(!wire[0].to_string().contains("image_url"));
        assert!(export_history(&facts)[0].to_string().contains("image_url"));
        assert!(!export_history(&facts)[0]
            .to_string()
            .contains("The car is blue"));
    }

    #[test]
    fn text_only_projection_omits_historical_images_without_changing_facts() {
        let app = test_app_state();
        let mut config = test_run_config(&app, "http://unused.invalid");
        let host = TestHost::default();
        let mut facts = import_history(vec![
            json!({"role":"user", "content":[{"type":"text", "text":"look"}, {"type":"image_url", "image_url":{"url":"https://example.org/a.png"}}], "_ui_message_id":"u1"}),
            json!({"role":"assistant", "content":"Auxiliary vision observed a blue car"}),
            json!({"role":"user", "content":"Explain more", "_ui_message_id":"u2"}),
        ]);
        facts.push(RuntimeMessage::model(ModelMessage {
            role: ModelRole::Tool,
            content: vec![
                MessagePart::ToolResult {
                    tool_call_id: "read".into(),
                    content: "saved tool observation".into(),
                    is_error: false,
                    artifacts: Vec::new(),
                },
                MessagePart::Image {
                    mime_type: "image/png".into(),
                    data: "AAAA".into(),
                    path: None,
                    detail: None,
                },
            ],
        }));
        let canonical = facts.clone();
        let model = config.model.clone();
        for vision in [Some(false), Some(true), None] {
            config.provider.model_overrides.insert(
                model.clone(),
                crate::settings::ModelInfo {
                    capabilities: Some(crate::settings::ModelCapabilities {
                        vision,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
            let policy = ContextPolicy::new(&app, &config, &host);
            let projected = policy.transform_context(&facts).unwrap();
            let mut expected = facts.clone();
            if vision == Some(false) {
                expected[0].model_message_mut().unwrap().content.truncate(1);
                expected[3].model_message_mut().unwrap().content.truncate(1);
            }
            assert_eq!(projected, expected, "vision {vision:?}");
            assert_eq!(policy.transform_context(&facts).unwrap(), expected);
            assert_eq!(facts, canonical);
        }
    }

    #[test]
    fn request_budget_includes_input_received_after_summary() {
        let app = test_app_state();
        let config = test_run_config(&app, "http://unused.invalid");
        let host = TestHost::default();
        let policy = ContextPolicy::new(&app, &config, &host);
        let compacted = import_history(vec![json!({"role":"user", "content":"summary"})]);
        let incoming = import_history(vec![
            json!({"role":"user", "content":"x".repeat(1_000_000)}),
        ]);
        assert!(!policy.request_blocked(&compacted, &[]));
        assert!(policy.request_blocked(&compacted, &incoming));
        assert!(policy.request_blocked(&[compacted, incoming].concat(), &[]));
    }
    #[test]
    fn request_budget_prunes_duplicate_and_oversized_images_without_changing_facts() {
        let app = test_app_state();
        let config = test_run_config(&app, "http://unused.invalid");
        let host = TestHost::default();
        let mut policy = ContextPolicy::new(&app, &config, &host);
        let window = context_window_for_model(Some(&policy.provider), &policy.model).0;
        let image = |data: String| {
            RuntimeMessage::model(ModelMessage {
                role: ModelRole::User,
                content: vec![MessagePart::Image {
                    mime_type: "image/png".into(),
                    data,
                    path: None,
                    detail: None,
                }],
            })
        };
        let history = vec![image("AAAA".into())];
        let additional = history.clone();
        policy.max_output_tokens = (window - 2000) as u32;
        assert!(
            estimate_runtime_request_tokens(
                &[history.clone(), additional.clone()].concat(),
                &policy.provider,
                &policy.model
            ) > 2000
        );
        assert!(!policy.request_blocked(&history, &additional));
        assert_eq!(history, additional);
        assert!(
            matches!(&history[0].model_message().unwrap().content[0],MessagePart::Image {data,..} if data=="AAAA")
        );

        let oversized = vec![image("A".repeat(IMAGE_BYTES_BUDGET))];
        policy.max_output_tokens = (window - 1000) as u32;
        assert!(
            estimate_runtime_request_tokens(&oversized, &policy.provider, &policy.model) > 1000
        );
        assert!(!policy.request_blocked(&oversized, &[]));
        assert!(
            matches!(&oversized[0].model_message().unwrap().content[0],MessagePart::Image {data,..} if data.len()==IMAGE_BYTES_BUDGET)
        );
    }
    use crate::chat::model::ModelRole;

    #[test]
    fn fresh_request_budget_includes_images_without_usage_anchor() {
        let provider: crate::settings::ModelProvider = serde_json::from_value(json!({
            "id":"fixture", "name":"fixture", "baseUrl":"https://api.openai.com/v1", "apiKeys":[], "apiFormat":"openai_chat"
        })).unwrap();
        let text = json!({"role":"user", "content":[{"type":"text","text":"look"}]});
        let images = json!({"role":"user", "content":[{"type":"text","text":"look"}, {"type":"image_url", "image_url":{"url":"https://example.org/image.png", "detail":"low"}}]});
        assert!(
            estimate_request_tokens(&[images], Some(&provider), "gpt-4o")
                >= estimate_request_tokens(&[text], Some(&provider), "gpt-4o") + 85
        );
    }
}
