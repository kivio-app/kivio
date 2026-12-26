use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::chat::agent::loop_::tests::{test_provider, MockModelServer, MockResponse};
use crate::chat::commands::ChatSendReservation;
use crate::chat::repository::{repository, ConversationRepository};
use crate::chat::sub_agent::background::BackgroundJobStatus;
use crate::chat::sub_agent::commands::{chat_subagent_send, chat_subagent_snapshot};
use crate::settings::{DefaultModelSelection, ProviderConnection, SubAgentModelSelection};

const HOME: &str = "conv_bot_home";
const CHILD: &str = "conv_sub_bot_role";

fn open_host(root: &Path) -> AppHandle {
    let app = AppHandle::new(root.join("app"));
    app.manage(AppState::new_headless(Default::default(), root.join("app")));
    app.manage(ConversationRepository::default());
    app.manage(Bots::load(root.join("bots")).unwrap());
    app
}

fn external_bot_runtime() -> BotUpdateInput {
    BotUpdateInput {
        runtime: Some(types::BotRuntimeSelection {
            follow_default: false,
            agent_runtime: AgentRuntimeConfig {
                kind: AgentRuntimeKind::External,
                external_agent_id: Some("codex".into()),
                ..Default::default()
            },
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn bot_runtime_switch_preserves_persisted_child_on_resume() {
    let dir = tempfile::tempdir().unwrap();
    let app = open_host(dir.path());
    app.state::<AppState>()
        .update_settings_for_test(|settings| {
            settings.default_models.chat = DefaultModelSelection {
                provider_id: "test-provider".into(),
                model: "bot-after".into(),
                connection_id: Some("bot-source".into()),
            };
        });
    let (bot, _) = service(&app)
        .store
        .create_bot(BotCreateInput {
            name: "Switching Bot".into(),
            ..Default::default()
        })
        .unwrap();
    let repo = repository(&app);
    let home = serde_json::from_value(json!({
        "id": HOME, "bot_id": bot.id, "title": "Bot Home", "provider_id": "test-provider",
        "model": "bot-before", "connection_id": "old-bot-source",
        "messages": [], "created_at": 1, "updated_at": 1
    }))
    .unwrap();
    repo.create(&app, home).await.unwrap();
    service(&app)
        .store
        .set_home_conversation_id(&bot.id, HOME)
        .unwrap();
    let child = serde_json::from_value(json!({
        "id": CHILD, "bot_id": bot.id, "title": "@general", "provider_id": "test-provider",
        "model": "role-model", "connection_id": "role-source", "thinking_level": "off",
        "assistant_id": "subagent:general", "agent_runtime": {"kind": "builtin"},
        "forked_from": {"conversation_id": HOME, "message_id": "Main", "title": "Bot Home"},
        "messages": [{"id": "msg_prior", "role": "user", "content": "previous role prompt", "timestamp": 1}],
        "created_at": 1, "updated_at": 1
    }))
    .unwrap();
    let child = repo.create(&app, child).await.unwrap();

    update_bot_and_sync(&app, &bot.id, external_bot_runtime())
        .await
        .unwrap();
    let home = repo.get(&app, HOME).await.unwrap();
    assert_eq!(home.model, "bot-after");
    assert_eq!(home.connection_id.as_deref(), Some("bot-source"));
    assert_eq!(home.agent_runtime.kind, AgentRuntimeKind::External);
    assert_eq!(
        repo.get(&app, CHILD).await.unwrap().revision,
        child.revision
    );
    let store = &service(&app).store;
    assert_eq!(store.pending_runtime_owner(CHILD).unwrap(), None);

    let state = app.state::<AppState>();
    let busy = ChatSendReservation::try_acquire(&state, CHILD).unwrap();
    update_bot_and_sync(&app, &bot.id, external_bot_runtime())
        .await
        .unwrap();
    assert_eq!(store.pending_runtime_owner(CHILD).unwrap(), None);
    drop(busy);

    // 模拟旧版已写入的子会话同步记录，重开宿主后从实际取轮入口回放。
    store
        .update_bot_with_topics(&bot.id, external_bot_runtime(), &[CHILD.into()])
        .unwrap();
    drop(app);
    let app = open_host(dir.path());
    let store = &service(&app).store;
    assert_eq!(store.pending_runtime_owner(CHILD).unwrap(), Some(bot.id));
    let state = app.state::<AppState>();
    let reservation = ChatSendReservation::try_acquire(&state, CHILD).unwrap();
    let reopened = load_conversation_for_turn(&app, CHILD).await.unwrap();
    assert_eq!(reopened.revision, child.revision);
    assert_eq!(reopened.provider_id, "test-provider");
    assert_eq!(reopened.connection_id.as_deref(), Some("role-source"));
    assert_eq!(reopened.model, "role-model");
    assert_eq!(reopened.agent_runtime.kind, AgentRuntimeKind::Builtin);
    assert_eq!(reopened.thinking_level.as_deref(), Some("off"));
    assert_eq!(store.pending_runtime_owner(CHILD).unwrap(), None);
    drop(reservation);

    let server = MockModelServer::start(vec![MockResponse::Sse(vec![
        r#"{"choices":[{"delta":{"content":"continued"},"finish_reason":"stop"}]}"#.into(),
        "[DONE]".into(),
    ])]);
    state.update_settings_for_test(|settings| {
        let mut provider = test_provider("http://127.0.0.1:1/v1");
        provider.request.proxy_mode = crate::settings::ProviderProxyMode::Direct;
        provider.connections = vec![
            ProviderConnection {
                id: "bot-source".into(),
                api_key: "bot-fixture".into(),
                available_models: vec!["bot-after".into()],
                ..Default::default()
            },
            ProviderConnection {
                id: "role-source".into(),
                api_key: "role-fixture".into(),
                base_url: Some(server.base_url.clone()),
                available_models: vec!["role-model".into()],
                ..Default::default()
            },
        ];
        settings.providers = vec![provider];
        settings.chat_tools.sub_agent_models.insert(
            "task".into(),
            SubAgentModelSelection {
                provider_id: "test-provider".into(),
                model: "bot-after".into(),
                connection_id: Some("bot-source".into()),
                thinking_level: None,
            },
        );
    });
    // 装入内置角色目录，避免测试扫描本机安装的插件和技能。
    state
        .chat_resources()
        .load(HOME, false, || {
            Ok(crate::chat::resources::Catalog {
                agents: crate::agents::builtin_agent_definitions(),
                ..Default::default()
            })
        })
        .await
        .unwrap();
    let (settled, mut done) = tokio::sync::watch::channel(false);
    state.sub_agents.jobs.set_settled_hook(Arc::new(move |_| {
        let _ = settled.send(true);
    }));
    let roster = chat_subagent_snapshot(app.clone(), HOME.into())
        .await
        .unwrap();
    assert_eq!(roster.agents[0].id, CHILD);
    let receipt = chat_subagent_send(app.clone(), HOME.into(), CHILD.into(), 0, "continue".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), done.wait_for(|done| *done))
        .await
        .expect("子会话续跑应结束")
        .unwrap();
    let job = state.sub_agents.jobs.get(&receipt.id).unwrap();
    assert_eq!(job.status, BackgroundJobStatus::Completed, "{job:?}");
    assert_eq!(job.result.as_deref(), Some("continued"));
    let requests = server.captured_bodies();
    assert_eq!(requests.len(), 1);
    let request: Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(request["model"], "role-model");
    assert!(requests[0].contains("previous role prompt"));
    let continued = repository(&app).get(&app, CHILD).await.unwrap();
    assert_eq!(continued.agent_runtime.kind, AgentRuntimeKind::Builtin);
    assert_eq!(continued.connection_id.as_deref(), Some("role-source"));
    let reply = continued.messages.last().unwrap();
    assert_eq!(reply.role, "assistant");
    assert_eq!(reply.connection_id.as_deref(), Some("role-source"));
}
