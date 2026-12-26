use super::{
    balance, http, now, number, reset, AccountStatus, AccountUsage, KeyUsage, UsageScope,
    UsageStatus, UsageWindow,
};
use kivio_host_core::settings::ProviderProxyMode;
use reqwest::StatusCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

/// Sub2API 的额度查询走网关的 /v1/usage，和选中的模型协议无关。
fn usage_url(base_url: &str) -> Option<Url> {
    let mut url = Url::parse(base_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let segments: Vec<_> = path.split('/').collect();
    let version = segments.iter().enumerate().rfind(|(i, segment)| {
        matches!(**segment, "v1" | "v1beta" | "v1alpha")
            && matches!(
                &segments[*i + 1..],
                [] | ["usage"]
                    | ["messages", ..]
                    | ["responses", ..]
                    | ["chat", "completions", ..]
                    | ["models", ..]
                    | ["openai", ..]
            )
    });
    let prefix = match version {
        Some((index, _)) => segments[..index].join("/"),
        None => path
            .strip_suffix("/backend-api/codex")
            .unwrap_or(path)
            .to_owned(),
    };
    url.set_path(&format!("{prefix}/v1/usage"));
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

pub(super) async fn fetch(
    base_url: &str,
    key: &str,
    proxy_mode: ProviderProxyMode,
    known_gateway: bool,
) -> Result<AccountUsage, String> {
    let Some(url) = usage_url(base_url) else {
        return Ok(AccountUsage::with_status(UsageStatus::Unsupported));
    };
    let response = http(proxy_mode)?
        .get(url.clone())
        .header("Accept", "application/json")
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| "Usage request failed; check your connection or proxy")?;
    match response.status() {
        status
            if status.is_redirection()
                || matches!(
                    status,
                    StatusCode::NOT_FOUND
                        | StatusCode::METHOD_NOT_ALLOWED
                        | StatusCode::NOT_IMPLEMENTED
                ) =>
        {
            Ok(AccountUsage::with_status(UsageStatus::Unsupported))
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Ok(AccountUsage::with_status(UsageStatus::Unauthorized))
        }
        status if status.is_success() => {
            let Ok(value) = response.json::<Value>().await else {
                return unrecognized(known_gateway);
            };
            let Ok(mut usage) = parse(&value, now()) else {
                return unrecognized(known_gateway);
            };
            usage.account_id = account_id(&value, &url, key);
            // 计划名由服务端返回，禁止把可能回显的鉴权凭据交给界面。
            usage.plan = usage
                .plan
                .filter(|name| !name.contains(key))
                .map(|name| name.chars().take(80).collect());
            Ok(usage)
        }
        status => Err(format!("Usage request failed (HTTP {})", status.as_u16())),
    }
}

fn unrecognized(known_gateway: bool) -> Result<AccountUsage, String> {
    if known_gateway {
        Err("Invalid Sub2API usage response".into())
    } else {
        Ok(AccountUsage::with_status(UsageStatus::Unsupported))
    }
}

/// 标准响应没有账户 ID。只认网关明确返回的账户字段，并限制在当前用量地址内比较。
fn account_id(value: &Value, endpoint: &Url, key: &str) -> Option<String> {
    for (namespace, fields) in [
        ("account", ["account_id", "accountId"]),
        ("user", ["user_id", "userId"]),
    ] {
        for field in fields {
            let id = match &value[field] {
                Value::String(id) => id.trim().to_owned(),
                Value::Number(id) if id.is_i64() || id.is_u64() => id.to_string(),
                _ => continue,
            };
            if id.is_empty() || id.len() > 128 || id.contains(key) {
                continue;
            }
            let mut digest = Sha256::new();
            digest.update(endpoint.as_str());
            digest.update([0]);
            digest.update(namespace);
            digest.update([0]);
            digest.update(id);
            return Some(format!("{:x}", digest.finalize()));
        }
    }
    None
}

fn amount(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|amount| amount.is_finite())
}

fn timestamp(value: &Value) -> Option<i64> {
    value
        .as_str()
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .map(|time| time.timestamp())
}

fn window(
    label: &str,
    used: Option<f64>,
    limit: Option<f64>,
    resets_at: Option<i64>,
) -> Option<UsageWindow> {
    if used.is_none() && limit.is_none() {
        return None;
    }
    Some(UsageWindow {
        label: label.into(),
        used_percent: used
            .zip(limit)
            .filter(|(_, limit)| *limit > 0.0)
            .map(|(used, limit)| (used / limit * 100.0).clamp(0.0, 100.0)),
        used,
        limit,
        resets_at,
        reset_hint: None,
        unit: Some("USD"),
    })
}

fn quota_window(label: &str, row: &Value, fetched: i64) -> Option<UsageWindow> {
    let limit = number(&row["limit"]);
    let remaining = number(&row["remaining"]);
    let used = number(&row["used"]).or_else(|| {
        let remaining = remaining?;
        let limit = limit?;
        // 零剩余无法区分刚好耗尽与超额，仅保留比例，不猜实际用量。
        (remaining > 0.0 && remaining <= limit).then_some(limit - remaining)
    });
    let mut reading = window(label, used, limit, reset(row, fetched))?;
    if remaining == Some(0.0) && limit.is_some_and(|limit| limit > 0.0) {
        reading.used_percent = Some(100.0);
    }
    Some(reading)
}

/// 解析官方返回的三种计费范围。费用统计始终按当前 Key，余额依照接口标明的范围。
fn parse(value: &Value, fetched: i64) -> Result<AccountUsage, String> {
    let today_cost = number(&value["usage"]["today"]["actual_cost"]);
    let total_cost = number(&value["usage"]["total"]["actual_cost"]);
    let key_usage = (today_cost.is_some() || total_cost.is_some()).then_some(KeyUsage {
        today_cost,
        total_cost,
        unit: "USD",
    });
    let mut result = AccountUsage {
        fetched_at: fetched,
        key_usage,
        ..AccountUsage::default()
    };
    match value["mode"].as_str() {
        Some("quota_limited") => {
            result.scope = Some(UsageScope::Key);
            result.expires_at = timestamp(&value["expires_at"]);
            result
                .windows
                .extend(quota_window("Key quota", &value["quota"], fetched));
            if let Some(limits) = value["rate_limits"].as_array() {
                result.windows.extend(limits.iter().filter_map(|row| {
                    let span = match row["window"].as_str()? {
                        "5h" => "5h",
                        "1d" => "Daily",
                        "7d" => "Weekly",
                        _ => return None,
                    };
                    quota_window(span, row, fetched)
                }));
            }
            if let Some(remaining) = balance(
                "Remaining",
                number(&value["quota"]["remaining"]).or_else(|| number(&value["remaining"])),
                "USD",
            ) {
                result.balances.push(remaining);
            }
        }
        Some("unrestricted")
            if value.get("balance").is_some() || value["planName"] == "钱包余额" =>
        {
            result.scope = Some(UsageScope::Wallet);
            result
                .balances
                .extend(balance("Shared wallet", amount(&value["balance"]), "USD"));
        }
        Some("unrestricted") => {
            result.plan = value["planName"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            let subscription = &value["subscription"];
            if result.plan.is_some() || subscription.is_object() || value.get("remaining").is_some()
            {
                result.scope = Some(UsageScope::Subscription);
            }
            result.expires_at = timestamp(&subscription["expires_at"]);
            for (label, used_field, limit_field) in [
                ("Daily", "daily_usage_usd", "daily_limit_usd"),
                ("Weekly", "weekly_usage_usd", "weekly_limit_usd"),
                ("Monthly", "monthly_usage_usd", "monthly_limit_usd"),
            ] {
                let limit = number(&subscription[limit_field]).filter(|limit| *limit > 0.0);
                // 接口只返回周窗口起点，旧账期还可能对齐实际订阅时刻，不能据此猜重置时间。
                if limit.is_some() {
                    result.windows.extend(window(
                        label,
                        number(&subscription[used_field]),
                        limit,
                        None,
                    ));
                }
            }
            // -1 表示没有可用上限，缺少订阅时也可能完全没有 remaining。
            result
                .balances
                .extend(balance("Remaining", number(&value["remaining"]), "USD"));
        }
        _ => return Err("Invalid Sub2API usage response".into()),
    }
    result.account_status =
        if value["status"] == "expired" || result.expires_at.is_some_and(|at| at <= fetched) {
            Some(AccountStatus::Expired)
        } else if value["status"] == "quota_exhausted" {
            Some(AccountStatus::Exhausted)
        } else if value["status"] == "disabled" || value["isValid"].as_bool() == Some(false) {
            Some(AccountStatus::Disabled)
        } else {
            None
        };
    if result.scope.is_none() {
        return Err("Invalid Sub2API usage response".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
