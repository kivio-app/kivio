use super::*;
use crate::provider_oauth::usage::{provider_connection_usage, provider_saved_connection_usage};
use axum::{extract::Request, response::IntoResponse, Router};
use kivio_host_core::settings::{ModelProvider, ProviderConnection};
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

type RecordedRequests = mpsc::UnboundedReceiver<(String, String, Option<String>)>;

async fn server(status: StatusCode, value: Value) -> (String, RecordedRequests, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (send, requests) = mpsc::unbounded_channel();
    let app = Router::new().fallback(move |request: Request| {
        let auth = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let _ = send.send((
            request.method().to_string(),
            request.uri().to_string(),
            auth,
        ));
        let value = value.clone();
        async move {
            let mut response = (status, axum::Json(value)).into_response();
            if status.is_redirection() {
                response.headers_mut().insert(
                    axum::http::header::LOCATION,
                    axum::http::HeaderValue::from_static("/redirect-target"),
                );
            }
            response
        }
    });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, requests, task)
}

fn connection(id: &str, key: &str, base_url: &str, opt_in: bool) -> ProviderConnection {
    ProviderConnection {
        id: id.to_owned(),
        api_key: key.to_owned(),
        base_url: Some(base_url.to_owned()),
        usage_provider: opt_in.then(|| "sub2api".to_owned()),
        ..ProviderConnection::default()
    }
}

#[test]
fn sub2api_usage_url_uses_gateway_version_and_preserves_prefix() {
    for (base, expected) in [
        ("https://example.test", "https://example.test/v1/usage"),
        ("https://example.test/v1/", "https://example.test/v1/usage"),
        (
            "https://example.test/relay/v1beta",
            "https://example.test/relay/v1/usage",
        ),
        (
            "https://example.test/relay/v1beta/openai/",
            "https://example.test/relay/v1/usage",
        ),
        (
            "https://example.test/relay/v1beta/models/gemini:generateContent?key=synthetic#suffix",
            "https://example.test/relay/v1/usage",
        ),
        (
            "https://example.test/relay%20path/v1/chat/completions",
            "https://example.test/relay%20path/v1/usage",
        ),
        (
            "https://example.test/relay/backend-api/codex",
            "https://example.test/relay/v1/usage",
        ),
        (
            "http://localhost:8080/relay/antigravity/v1beta",
            "http://localhost:8080/relay/antigravity/v1/usage",
        ),
        (
            "https://example.test/v1/usage",
            "https://example.test/v1/usage",
        ),
    ] {
        assert_eq!(usage_url(base).unwrap().as_str(), expected);
    }
    for base in [
        "ftp://example.test/relay",
        "example.test/relay",
        "https://fake:credential@example.test/v1",
    ] {
        assert!(usage_url(base).is_none());
    }
}

#[test]
fn sub2api_key_quota_keeps_zero_rates_expiry_and_current_key_cost() {
    let usage = parse(
        &json!({
            "mode": "quota_limited", "isValid": true, "status": "quota_exhausted",
            "expires_at": "2027-01-01T00:00:00Z",
            "quota": {"limit": 10, "used": 11, "remaining": 0, "unit": "USD"},
            "rate_limits": [
                {"window": "5h", "limit": 5, "used": 0, "reset_at": "2026-12-25T13:00:00Z"},
                {"window": "1d", "limit": 10, "remaining": 8.5},
                {"window": "7d", "limit": 20}
            ],
            "usage": {"today": {"actual_cost": 0}, "total": {"actual_cost": 2.25, "cost": 100}}
        }),
        100,
    )
    .unwrap();
    assert_eq!(usage.scope, Some(UsageScope::Key));
    assert_eq!(usage.account_status, Some(AccountStatus::Exhausted));
    assert!(usage.expires_at.is_some());
    assert_eq!(usage.balances[0].amount, 0.0);
    assert_eq!(usage.windows[0].used, Some(11.0));
    assert_eq!(usage.windows[0].used_percent, Some(100.0));
    assert_eq!(usage.windows[1].used_percent, Some(0.0));
    assert!(usage.windows[1].resets_at.is_some());
    assert_eq!(usage.windows[2].used, Some(1.5));
    assert_eq!(usage.windows[3].used_percent, None);
    let cost = usage.key_usage.unwrap();
    assert_eq!(cost.today_cost, Some(0.0));
    assert_eq!(cost.total_cost, Some(2.25));
}

#[test]
fn sub2api_wallet_and_subscription_are_shared_and_missing_amounts_stay_unknown() {
    let wallet = parse(
        &json!({"mode": "unrestricted", "planName": "钱包余额", "remaining": 99, "balance": 0}),
        100,
    )
    .unwrap();
    assert_eq!(wallet.scope, Some(UsageScope::Wallet));
    assert_eq!(wallet.balances.len(), 1);
    assert_eq!(wallet.balances[0].amount, 0.0);
    let debt = parse(&json!({"mode": "unrestricted", "balance": -1.25}), 100).unwrap();
    assert_eq!(debt.balances[0].amount, -1.25);
    let subscription = parse(&json!({
        "mode": "unrestricted", "planName": "Pro", "remaining": -1,
        "subscription": {"daily_usage_usd": 0, "daily_limit_usd": 10, "weekly_limit_usd": 15,
            "monthly_usage_usd": 0, "monthly_limit_usd": null, "expires_at": "1970-01-01T00:01:30Z"}
    }), 100).unwrap();
    assert_eq!(subscription.scope, Some(UsageScope::Subscription));
    assert_eq!(subscription.account_status, Some(AccountStatus::Expired));
    assert_eq!(subscription.windows.len(), 2);
    assert_eq!(subscription.windows[0].used_percent, Some(0.0));
    assert_eq!(subscription.windows[1].used_percent, None);
    assert!(subscription.balances.is_empty());
    let missing = parse(&json!({"mode": "unrestricted", "planName": "Pro"}), 100).unwrap();
    assert!(missing.windows.is_empty());
    assert!(missing.balances.is_empty());
    assert!(missing.key_usage.is_none());
    assert!(parse(&json!({"balance": 900}), 100).is_err());
}

#[tokio::test]
async fn sub2api_discovers_only_on_saved_connections_using_their_own_keys() {
    let (url, mut requests, task) = server(
        StatusCode::OK,
        json!({"mode": "unrestricted", "balance": 25}),
    )
    .await;
    let mut provider: ModelProvider =
        serde_json::from_value(json!({"id":"synthetic","name":"Fixture","baseUrl":url})).unwrap();
    provider.request.proxy_mode = ProviderProxyMode::Direct;
    provider.connections = vec![
        connection("default", "dummy-first", &url, false),
        connection(
            "selected",
            "dummy-second",
            &format!("{url}/relay/v1beta?secret=unused"),
            true,
        ),
        ProviderConnection {
            enabled: false,
            ..connection("disabled", "dummy-disabled", &url, true)
        },
    ];
    for id in ["default", "selected"] {
        let usage = provider_connection_usage(provider.clone(), Some(id))
            .await
            .unwrap();
        assert_eq!(usage.status, Some(UsageStatus::Unsupported));
        assert!(requests.try_recv().is_err());
    }
    for (id, expected) in [
        ("missing", UsageStatus::Unconfigured),
        ("disabled", UsageStatus::Unconfigured),
    ] {
        let usage = provider_saved_connection_usage(provider.clone(), Some(id))
            .await
            .unwrap();
        assert_eq!(usage.status, Some(expected));
        assert!(requests.try_recv().is_err());
    }
    let automatic = provider_saved_connection_usage(provider.clone(), Some("default"))
        .await
        .unwrap();
    assert_eq!(automatic.balances[0].amount, 25.0);
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "GET".into(),
            "/v1/usage".into(),
            Some("Bearer dummy-first".into())
        )
    );
    let usage = provider_saved_connection_usage(provider, Some("selected"))
        .await
        .unwrap();
    assert_eq!(usage.balances[0].amount, 25.0);
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "GET".into(),
            "/relay/v1/usage".into(),
            Some("Bearer dummy-second".into())
        )
    );
    assert!(requests.try_recv().is_err());
    task.abort();
}

#[tokio::test]
async fn sub2api_separates_http_support_authorization_and_transport_errors() {
    for (http_status, expected) in [
        (StatusCode::NOT_FOUND, UsageStatus::Unsupported),
        (StatusCode::FORBIDDEN, UsageStatus::Unauthorized),
        (StatusCode::UNAUTHORIZED, UsageStatus::Unauthorized),
        (StatusCode::TEMPORARY_REDIRECT, UsageStatus::Unsupported),
    ] {
        let (url, mut requests, task) =
            server(http_status, json!({"message":"Bearer dummy-sensitive"})).await;
        assert_eq!(
            fetch(&url, "dummy-sensitive", ProviderProxyMode::Direct, true)
                .await
                .unwrap()
                .status,
            Some(expected)
        );
        assert_eq!(requests.try_recv().unwrap().1, "/v1/usage");
        assert!(requests.try_recv().is_err());
        task.abort();
    }
    for http_status in [
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::OK,
    ] {
        let (url, mut requests, task) =
            server(http_status, json!({"message":"Bearer dummy-sensitive"})).await;
        let error = fetch(&url, "dummy-sensitive", ProviderProxyMode::Direct, true)
            .await
            .unwrap_err();
        assert!(!error.contains("dummy-sensitive"));
        assert!(!error.contains(&url));
        assert_eq!(requests.try_recv().unwrap().1, "/v1/usage");
        assert!(requests.try_recv().is_err());
        task.abort();
    }
}

#[tokio::test]
async fn sub2api_drops_plan_names_that_echo_long_credentials() {
    let key = "synthetic-provider-key-".repeat(6);
    let (url, _, task) = server(
        StatusCode::OK,
        json!({"mode":"unrestricted", "planName": key}),
    )
    .await;
    let data = fetch(&url, &key, ProviderProxyMode::Direct, true)
        .await
        .unwrap();
    assert!(data.plan.is_none());
    assert!(!serde_json::to_string(&data)
        .unwrap()
        .contains("synthetic-provider-key"));
    task.abort();
}

#[tokio::test]
async fn automatic_discovery_distinguishes_unrelated_responses_from_wallets() {
    let (url, _, task) = server(StatusCode::OK, json!({"balance": 21.31557148})).await;
    assert_eq!(
        fetch(&url, "dummy-key", ProviderProxyMode::Direct, false)
            .await
            .unwrap()
            .status,
        Some(UsageStatus::Unsupported)
    );
    task.abort();
    let (url, _, task) = server(
        StatusCode::OK,
        json!({"mode": "unrestricted", "balance": 21.31557148}),
    )
    .await;
    let wallet = fetch(&url, "dummy-key", ProviderProxyMode::Direct, false)
        .await
        .unwrap();
    assert_eq!(wallet.balances[0].amount, 21.31557148);
    assert!(wallet.account_id.is_none());
    task.abort();
}

#[test]
fn account_identity_comes_from_explicit_account_fields_scoped_to_the_usage_endpoint() {
    let left = usage_url("https://example.test/team-a/v1/messages").unwrap();
    let right = usage_url("https://example.test/team-b/v1").unwrap();
    let a = json!({"account_id": 42, "balance": 21.31557148});
    let b = json!({"accountId": "42", "balance": 20.31557148});
    assert_eq!(
        account_id(&a, &left, "oa-key"),
        account_id(&b, &left, "ds-key")
    );
    assert_ne!(
        account_id(&a, &left, "oa-key"),
        account_id(&b, &right, "ds-key")
    );
    assert_ne!(
        account_id(&a, &left, "oa-key"),
        account_id(&json!({"account_id": 43}), &left, "oa-key")
    );
    assert!(account_id(&json!({"account_id": "oa-key"}), &left, "oa-key").is_none());
    assert!(account_id(&json!({"balance": 21.31557148}), &left, "oa-key").is_none());
}
