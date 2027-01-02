//! Asynchronous video generation adapters. Every supported vendor follows the same shape —
//! create a paid task once, poll it until it ends, then download the file — but each spells the
//! request, task ID, status and result differently. This module owns those differences; the
//! media station owns the job lifecycle and only calls `create_body` / `poll_url` / `parse_poll`.
use crate::settings::ModelProvider;
use serde_json::{json, Value};

/// Wire protocol of a video endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoApi {
    /// xAI `POST /videos/generations` → `request_id`; `GET /videos/{id}` → `video.url`.
    Xai,
    /// MiniMax v2 `POST /v2/video_generation` → `task_id`; `GET /v2/query/video_generation/{id}` → `task.content.url`.
    Minimax,
    /// Volcengine Ark (Seedance) `POST /contents/generations/tasks` → `id`; same path + `/{id}` → `content.video_url`.
    Ark,
    /// Alibaba DashScope (Wan) `POST /services/aigc/video-generation/video-synthesis` (async header) → `output.task_id`;
    /// `GET /tasks/{id}` → `output.video_url`.
    DashScope,
    /// loopling `POST /video/generations` → `id`; same path + `/{id}` → `video.url`.
    Loopling,
}

/// Options of one generation, already validated by the caller.
pub struct VideoRequest<'a> {
    pub model: &'a str,
    pub prompt: &'a str,
    pub aspect_ratio: &'a str,
    pub duration: u32,
    /// First frame as a `data:` URL, or for loopling the ID of the uploaded file.
    pub first_frame: Option<String>,
}

/// One poll result.
#[derive(Debug, PartialEq)]
pub enum VideoPoll {
    Pending,
    Ready(String),
}

/// Picks the protocol from the provider endpoint first (an aggregator may resell any model under
/// the xAI shape), then from the model family.
pub fn resolve_video_api(provider: &ModelProvider, model: &str) -> Option<VideoApi> {
    let base = provider.base_url.to_ascii_lowercase();
    if base.contains("minimax") {
        return Some(VideoApi::Minimax);
    }
    if base.contains("volces.com") || base.contains("byteplus") {
        return Some(VideoApi::Ark);
    }
    if base.contains("dashscope") || base.contains("maas.aliyuncs.com") {
        return Some(VideoApi::DashScope);
    }
    if base.contains("api.x.ai") {
        return Some(VideoApi::Xai);
    }
    if is_loopling_endpoint(&provider.base_url) {
        return Some(VideoApi::Loopling);
    }
    video_api_for_model(model)
}

/// loopling's protocol belongs to this one address, so no other host is ever sent its requests.
pub fn is_loopling_endpoint(base_url: &str) -> bool {
    base_url.trim().trim_end_matches('/') == "https://loopling.ai/v1"
}

/// Video models on sale in loopling's `/models`. Its other models use endpoints Kivio does not call.
pub fn loopling_video_models(list: &Value) -> Vec<String> {
    list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| model["type"] == "video" && model["available"] != false)
        .filter_map(|model| model["id"].as_str().map(str::to_string))
        .collect()
}

/// Model families with a known video protocol, for endpoints that do not identify the vendor.
/// MiniMax v2 only accepts the H3 family; older Hailuo models use a different API.
pub fn video_api_for_model(model: &str) -> Option<VideoApi> {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    if name.starts_with("grok") && name.contains("video") {
        Some(VideoApi::Xai)
    } else if name.starts_with("minimax-h3") {
        Some(VideoApi::Minimax)
    } else if name.contains("seedance") {
        Some(VideoApi::Ark)
    } else if name.starts_with("wan") && (name.contains("-t2v") || name.contains("-i2v")) {
        Some(VideoApi::DashScope)
    } else {
        None
    }
}

/// API root for the protocol. Presets store the root each vendor documents; strip the
/// OpenAI-compatible suffixes users commonly paste so the native paths line up.
fn api_root(api: VideoApi, base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let base = match api {
        // MiniMax native paths carry their own version (`/v2/...`).
        VideoApi::Minimax => base.strip_suffix("/v1").unwrap_or(base),
        // DashScope chat lives under `/compatible-mode/v1`; video lives under `/api/v1`.
        VideoApi::DashScope => {
            let root = base
                .strip_suffix("/compatible-mode/v1")
                .or_else(|| base.strip_suffix("/api/v1"))
                .unwrap_or(base);
            return format!("{root}/api/v1");
        }
        VideoApi::Ark | VideoApi::Xai | VideoApi::Loopling => base,
    };
    base.to_string()
}

/// Endpoint, extra headers and JSON body that create the task.
pub fn create_request(
    api: VideoApi,
    base_url: &str,
    request: &VideoRequest<'_>,
) -> (String, Vec<(&'static str, &'static str)>, Value) {
    let root = api_root(api, base_url);
    match api {
        VideoApi::Xai => {
            let mut body = json!({"model": request.model, "prompt": request.prompt,
                "aspect_ratio": request.aspect_ratio, "duration": request.duration, "resolution": "720p"});
            if let Some(image) = &request.first_frame {
                body["image"] = json!({"url": image});
            }
            (format!("{root}/videos/generations"), vec![], body)
        }
        VideoApi::Minimax => {
            let mut content = vec![json!({"type": "text", "text": request.prompt})];
            if let Some(image) = &request.first_frame {
                content.push(json!({"type": "image_url", "image_url": {"url": image}, "role": "first_frame"}));
            }
            // Text-to-video requires a concrete ratio; with a first frame the image decides.
            let ratio = if request.first_frame.is_some() {
                "adaptive"
            } else {
                request.aspect_ratio
            };
            let body = json!({"model": request.model, "content": content, "ratio": ratio,
                "resolution": "768P", "duration": request.duration});
            (format!("{root}/v2/video_generation"), vec![], body)
        }
        VideoApi::Ark => {
            let mut content = vec![json!({"type": "text", "text": request.prompt})];
            if let Some(image) = &request.first_frame {
                content.push(json!({"type": "image_url", "image_url": {"url": image}, "role": "first_frame"}));
            }
            let ratio = if request.first_frame.is_some() {
                "adaptive"
            } else {
                request.aspect_ratio
            };
            let body = json!({"model": request.model, "content": content, "ratio": ratio,
                "resolution": "720p", "duration": request.duration, "watermark": false});
            (format!("{root}/contents/generations/tasks"), vec![], body)
        }
        VideoApi::DashScope => {
            let mut input = json!({"prompt": request.prompt});
            let mut parameters = json!({"resolution": "720P", "duration": request.duration,
                "prompt_extend": true, "watermark": false});
            match &request.first_frame {
                // Wan 2.6 and earlier take the first frame as a flat `img_url`.
                Some(image) if is_wan26_or_earlier(request.model) => {
                    input["img_url"] = json!(image);
                }
                // Wan 2.7, Wan 3.0 and HappyHorse take it as a `media` entry.
                Some(image) => {
                    input["media"] = json!([{"type": "first_frame", "url": image}]);
                }
                // The aspect ratio follows the first frame, so `ratio` is text-to-video only.
                None => parameters["ratio"] = json!(request.aspect_ratio),
            }
            let body = json!({"model": request.model, "input": input, "parameters": parameters});
            (
                format!("{root}/services/aigc/video-generation/video-synthesis"),
                vec![("X-DashScope-Async", "enable")],
                body,
            )
        }
        VideoApi::Loopling => {
            // Without `resolution` each model renders at its own default. `metadata` names the app,
            // nothing about the user.
            let mut body = json!({"model": request.model, "prompt": request.prompt,
                "duration": request.duration, "metadata": {"client": "kivio"}});
            match &request.first_frame {
                // The first frame sets the shape when no ratio is sent.
                Some(file_id) => body["first_frame_url"] = json!(file_id),
                None => body["aspect_ratio"] = json!(request.aspect_ratio),
            }
            (format!("{root}/video/generations"), vec![], body)
        }
    }
}

fn is_wan26_or_earlier(model: &str) -> bool {
    // Some providers spell the version with a dash: `wan-2.6`.
    let name = model.to_ascii_lowercase().replace("wan-", "wan");
    ["wanx", "wan2.1", "wan2.2", "wan2.5", "wan2.6"]
        .iter()
        .any(|family| name.contains(family))
}

/// Task ID in the create response.
pub fn task_id(api: VideoApi, value: &Value) -> Option<String> {
    let pointer = match api {
        VideoApi::Xai => "/request_id",
        VideoApi::Minimax => "/task_id",
        VideoApi::Ark | VideoApi::Loopling => "/id",
        VideoApi::DashScope => "/output/task_id",
    };
    value
        .pointer(pointer)
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|id| !id.is_empty())
}

pub fn poll_url(api: VideoApi, base_url: &str, task_id: &str) -> Result<reqwest::Url, String> {
    let root = api_root(api, base_url);
    let collection = match api {
        VideoApi::Xai => format!("{root}/videos/"),
        VideoApi::Minimax => format!("{root}/v2/query/video_generation/"),
        VideoApi::Ark => format!("{root}/contents/generations/tasks/"),
        VideoApi::DashScope => format!("{root}/tasks/"),
        VideoApi::Loopling => format!("{root}/video/generations/"),
    };
    let mut url = reqwest::Url::parse(&collection).map_err(|e| e.to_string())?;
    url.path_segments_mut()
        .map_err(|_| "Invalid video URL")?
        .pop_if_empty()
        .push(task_id);
    Ok(url)
}

/// Interprets a poll response. Failures that arrive with HTTP 200 become errors here, so a
/// rejected task never looks like it is still running.
pub fn parse_poll(api: VideoApi, value: &Value) -> Result<VideoPoll, String> {
    let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
    let ready = |pointer: &str| {
        text(pointer)
            .filter(|url| !url.is_empty())
            .map(|url| VideoPoll::Ready(url.to_string()))
            .ok_or_else(|| "视频任务已完成但没有返回文件。".to_string())
    };
    let failed = |message: Option<&str>| {
        Err(message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("视频生成失败或已过期。请调整描述后重试。")
            .to_string())
    };
    match api {
        VideoApi::Xai => match text("/status") {
            Some("pending") => Ok(VideoPoll::Pending),
            Some("done") => {
                if value
                    .pointer("/video/respect_moderation")
                    .and_then(Value::as_bool)
                    == Some(false)
                {
                    return Err("视频未通过供应商内容审核。".into());
                }
                ready("/video/url")
            }
            Some("failed" | "expired") => failed(text("/error/message")),
            _ => Err("视频服务返回未知任务状态。".into()),
        },
        VideoApi::Minimax => match text("/task/status") {
            Some("queued" | "running") => Ok(VideoPoll::Pending),
            Some("succeeded") => ready("/task/content/url"),
            Some("failed" | "cancelled") => failed(text("/task/error/message")),
            _ => Err("视频服务返回未知任务状态。".into()),
        },
        VideoApi::Ark => match text("/status") {
            Some("queued" | "running") => Ok(VideoPoll::Pending),
            Some("succeeded") => ready("/content/video_url"),
            Some("failed" | "cancelled" | "expired") => failed(text("/error/message")),
            _ => Err("视频服务返回未知任务状态。".into()),
        },
        VideoApi::DashScope => match text("/output/task_status") {
            Some("PENDING" | "RUNNING") => Ok(VideoPoll::Pending),
            Some("SUCCEEDED") => ready("/output/video_url"),
            Some("FAILED" | "CANCELED") => failed(text("/output/message")),
            Some("UNKNOWN") => Err("任务不存在或已超过 24 小时查询期限。".into()),
            _ => Err("视频服务返回未知任务状态。".into()),
        },
        VideoApi::Loopling => match text("/status") {
            Some("queued" | "running") => Ok(VideoPoll::Pending),
            Some("succeeded") => ready("/video/url"),
            Some("failed" | "cancelled") => failed(text("/error/message")),
            _ => Err("视频服务返回未知任务状态。".into()),
        },
    }
}

/// loopling names the latest moment a running task ends (`deadline_at`, which may still move
/// later). One minute past it the task is over, whatever the last status said.
pub fn past_deadline(value: &Value, now: chrono::DateTime<chrono::Utc>) -> bool {
    value["deadline_at"]
        .as_str()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| now > at + chrono::Duration::minutes(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(base_url: &str) -> ModelProvider {
        serde_json::from_value(json!({"id": "p", "name": "P", "baseUrl": base_url})).unwrap()
    }

    fn request(first_frame: Option<&str>) -> VideoRequest<'static> {
        VideoRequest {
            model: "m",
            prompt: "Ocean",
            aspect_ratio: "16:9",
            duration: 5,
            first_frame: first_frame.map(str::to_string),
        }
    }

    #[test]
    fn endpoint_decides_protocol_before_model_name() {
        let cases = [
            (
                "https://api.minimaxi.com/v1",
                "MiniMax-H3",
                VideoApi::Minimax,
            ),
            (
                "https://ark.cn-beijing.volces.com/api/v3",
                "doubao-seedance-2-5-260628",
                VideoApi::Ark,
            ),
            (
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "wan2.7-t2v",
                VideoApi::DashScope,
            ),
            ("https://api.x.ai/v1", "grok-imagine-video", VideoApi::Xai),
            // An aggregator falls back to the model family.
            (
                "https://relay.example/v1",
                "wan2.6-i2v",
                VideoApi::DashScope,
            ),
            (
                "https://relay.example/v1",
                "grok-imagine-video",
                VideoApi::Xai,
            ),
        ];
        for (base, model, api) in cases {
            assert_eq!(
                resolve_video_api(&provider(base), model),
                Some(api),
                "{base} {model}"
            );
        }
        assert_eq!(
            resolve_video_api(&provider("https://relay.example/v1"), "gpt-4o"),
            None
        );
    }

    #[test]
    fn create_requests_match_each_vendor_shape() {
        let (url, headers, body) = create_request(
            VideoApi::Minimax,
            "https://api.minimaxi.com/v1",
            &request(None),
        );
        assert_eq!(url, "https://api.minimaxi.com/v2/video_generation");
        assert!(headers.is_empty());
        assert_eq!(body["content"][0], json!({"type": "text", "text": "Ocean"}));
        assert_eq!(body["ratio"], "16:9");

        let (url, _, body) = create_request(
            VideoApi::Ark,
            "https://ark.cn-beijing.volces.com/api/v3",
            &request(Some("data:image/png;base64,AA")),
        );
        assert_eq!(
            url,
            "https://ark.cn-beijing.volces.com/api/v3/contents/generations/tasks"
        );
        assert_eq!(body["content"][1]["role"], "first_frame");
        assert_eq!(
            body["content"][1]["image_url"]["url"],
            "data:image/png;base64,AA"
        );
        assert_eq!(body["ratio"], "adaptive");

        let (url, headers, body) = create_request(
            VideoApi::DashScope,
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            &request(None),
        );
        assert_eq!(
            url,
            "https://dashscope.aliyuncs.com/api/v1/services/aigc/video-generation/video-synthesis"
        );
        assert_eq!(headers, vec![("X-DashScope-Async", "enable")]);
        assert_eq!(body["input"]["prompt"], "Ocean");
        assert_eq!(body["parameters"]["ratio"], "16:9");

        for model in ["wan2.7-i2v", "wan3.0-video", "happyhorse-1.1-i2v"] {
            let mut request = request(Some("data:image/png;base64,AA"));
            request.model = model;
            let (_, _, body) = create_request(
                VideoApi::DashScope,
                "https://dashscope.aliyuncs.com/api/v1",
                &request,
            );
            assert_eq!(
                body["input"]["media"],
                json!([{"type": "first_frame", "url": "data:image/png;base64,AA"}]),
                "{model}"
            );
            assert!(body["input"].get("img_url").is_none(), "{model}");
            assert!(body["parameters"].get("ratio").is_none(), "{model}");
        }
        for model in [
            "wan2.6-i2v-flash",
            "wan-2.6-i2v",
            "wan2.5-i2v-preview",
            "wanx2.1-i2v-plus",
        ] {
            let mut request = request(Some("data:image/png;base64,AA"));
            request.model = model;
            let (_, _, body) = create_request(
                VideoApi::DashScope,
                "https://dashscope.aliyuncs.com",
                &request,
            );
            assert_eq!(
                body["input"]["img_url"], "data:image/png;base64,AA",
                "{model}"
            );
            assert!(body["input"].get("media").is_none(), "{model}");
        }
    }

    #[test]
    fn task_ids_and_poll_urls_follow_each_vendor() {
        assert_eq!(
            task_id(VideoApi::Minimax, &json!({"task_id": "42"})).as_deref(),
            Some("42")
        );
        assert_eq!(
            task_id(VideoApi::Ark, &json!({"id": "cgt-1"})).as_deref(),
            Some("cgt-1")
        );
        assert_eq!(
            task_id(VideoApi::DashScope, &json!({"output": {"task_id": "t1"}})).as_deref(),
            Some("t1")
        );
        assert_eq!(task_id(VideoApi::Xai, &json!({})), None);
        assert_eq!(
            poll_url(VideoApi::Minimax, "https://api.minimaxi.com/v1", "42")
                .unwrap()
                .as_str(),
            "https://api.minimaxi.com/v2/query/video_generation/42"
        );
        assert_eq!(
            poll_url(
                VideoApi::DashScope,
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "t1"
            )
            .unwrap()
            .as_str(),
            "https://dashscope.aliyuncs.com/api/v1/tasks/t1"
        );
    }

    #[test]
    fn poll_results_never_hide_failures() {
        let ready = |url: &str| Ok(VideoPoll::Ready(url.into()));
        assert_eq!(
            parse_poll(VideoApi::Minimax, &json!({"task": {"status": "running"}})),
            Ok(VideoPoll::Pending)
        );
        assert_eq!(
            parse_poll(
                VideoApi::Minimax,
                &json!({"task": {"status": "succeeded", "content": {"url": "https://v/1.mp4"}}})
            ),
            ready("https://v/1.mp4")
        );
        assert_eq!(
            parse_poll(
                VideoApi::Minimax,
                &json!({"task": {"status": "failed", "error": {"message": "sensitive"}}})
            ),
            Err("sensitive".into())
        );
        assert_eq!(
            parse_poll(
                VideoApi::Ark,
                &json!({"status": "succeeded", "content": {"video_url": "https://v/2.mp4"}})
            ),
            ready("https://v/2.mp4")
        );
        assert!(parse_poll(VideoApi::Ark, &json!({"status": "expired"})).is_err());
        assert_eq!(
            parse_poll(
                VideoApi::DashScope,
                &json!({"output": {"task_status": "SUCCEEDED", "video_url": "https://v/3.mp4"}})
            ),
            ready("https://v/3.mp4")
        );
        assert_eq!(
            parse_poll(
                VideoApi::DashScope,
                &json!({"output": {"task_status": "FAILED", "message": "bad"}})
            ),
            Err("bad".into())
        );
        assert!(parse_poll(
            VideoApi::DashScope,
            &json!({"output": {"task_status": "UNKNOWN"}})
        )
        .is_err());
        assert_eq!(
            parse_poll(
                VideoApi::Xai,
                &json!({"status": "done", "video": {"url": "https://v/4.mp4"}})
            ),
            ready("https://v/4.mp4")
        );
        for api in [
            VideoApi::Xai,
            VideoApi::Minimax,
            VideoApi::Ark,
            VideoApi::DashScope,
            VideoApi::Loopling,
        ] {
            assert!(parse_poll(api, &json!({"status": "weird"})).is_err());
        }
    }

    const LOOPLING: &str = "https://loopling.ai/v1";
    const CLIP: &str = "vgen_7c9e6679-7425-40de-944b-e07fc1f90ae7";

    #[test]
    fn loopling_is_only_its_own_address() {
        for base in [LOOPLING, " https://loopling.ai/v1/ "] {
            assert_eq!(
                resolve_video_api(&provider(base), "seedance-2.6"),
                Some(VideoApi::Loopling)
            );
        }
        for base in [
            "http://loopling.ai/v1",
            "https://loopling.ai.example/v1",
            "https://relay.example/loopling.ai/v1",
        ] {
            assert_eq!(
                resolve_video_api(&provider(base), "happywan"),
                None,
                "{base}"
            );
        }
    }

    #[test]
    fn loopling_lists_the_video_models_on_sale() {
        let list = json!({"object": "list", "data": [
            {"id": "happywan", "object": "model", "type": "video", "available": true},
            {"id": "seedance-2.6", "object": "model", "type": "video", "available": false},
            {"id": "nano-banana-3", "object": "model", "type": "image", "available": true},
        ]});
        assert_eq!(loopling_video_models(&list), ["happywan"]);
        assert!(loopling_video_models(&json!({"data": null})).is_empty());
    }

    #[test]
    fn loopling_requests_let_the_first_frame_set_the_shape() {
        let body = |model: &'static str, frame: Option<&str>| {
            let mut request = request(frame);
            request.model = model;
            let (url, headers, body) = create_request(VideoApi::Loopling, LOOPLING, &request);
            assert_eq!(url, "https://loopling.ai/v1/video/generations");
            assert!(headers.is_empty());
            body
        };
        assert_eq!(
            body("happywan", None),
            json!({"model": "happywan", "prompt": "Ocean", "duration": 5, "aspect_ratio": "16:9",
                "metadata": {"client": "kivio"}})
        );
        let file = "file_0123456789abcdef0123456789abcdef";
        let framed = body("happywan", Some(file));
        assert_eq!(framed["first_frame_url"], file);
        assert!(framed.get("aspect_ratio").is_none());
    }

    #[test]
    fn loopling_tasks_end_with_a_file_or_a_reason() {
        assert_eq!(
            task_id(
                VideoApi::Loopling,
                &json!({"id": CLIP, "object": "video.generation", "status": "queued"})
            )
            .as_deref(),
            Some(CLIP)
        );
        assert_eq!(
            poll_url(VideoApi::Loopling, "https://loopling.ai/v1/", CLIP)
                .unwrap()
                .as_str(),
            format!("https://loopling.ai/v1/video/generations/{CLIP}")
        );
        let poll = |value: Value| parse_poll(VideoApi::Loopling, &value);
        for status in ["queued", "running"] {
            assert_eq!(
                poll(json!({"id": CLIP, "status": status})),
                Ok(VideoPoll::Pending)
            );
        }
        assert_eq!(
            poll(json!({"id": CLIP, "status": "succeeded", "video": {"url": "https://v/5.mp4"}})),
            Ok(VideoPoll::Ready("https://v/5.mp4".into()))
        );
        assert!(poll(json!({"id": CLIP, "status": "succeeded", "result_expired": true})).is_err());
        assert_eq!(
            poll(json!({"id": CLIP, "status": "failed",
                "error": {"code": "content_rejected", "message": "Change the prompt."}})),
            Err("Change the prompt.".into())
        );
        assert!(poll(json!({"id": CLIP, "status": "cancelled"})).is_err());
    }

    #[test]
    fn a_wait_ends_one_minute_after_the_deadline_the_provider_names() {
        let now = "2026-12-23T12:00:00Z".parse().unwrap();
        let past = |deadline: &str| past_deadline(&json!({"deadline_at": deadline}), now);
        assert!(!past("2026-12-23T12:30:00.000Z"));
        assert!(!past("2026-12-23T11:59:30.000Z"));
        assert!(past("2026-12-23T11:58:59.000Z"));
        assert!(!past_deadline(&json!({"status": "running"}), now));
    }
}
