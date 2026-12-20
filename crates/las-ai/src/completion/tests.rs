use super::*;
use crate::Profile;
use axum::{body::Body, extract::Request, http::Response, routing::post, Json, Router};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{net::TcpListener, task::JoinHandle};

fn config(base_url: String) -> Configuration {
    Configuration {
        profile: Profile {
            provider: Provider::Compatible,
            base_url,
            model: "fixture-model".into(),
        },
        api_key: Some("key-for-test-only".into()),
        budget: None,
        id: None,
    }
}

async fn server(router: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    (
        base,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    )
}

#[test]
fn validates_profile_and_uses_provider_specific_limit_field() {
    for base in [
        "http://example.com/v1",
        "http://localhost/v1",
        "https://user:pass@example.com/v1",
        "https://example.com/v1?api_key=x",
        "https://example.com/v1#fragment",
        "file:///etc/data",
    ] {
        assert_eq!(config(base.into()).validate(), Err(Error::InvalidEndpoint));
    }
    let mut setting = config("http://[::1]:8080/api/v1///".into());
    setting.api_key = None;
    assert_eq!(
        setting.validate().unwrap().as_str(),
        "http://[::1]:8080/api/v1/chat/completions"
    );
    assert_eq!(
        serde_json::to_value(ChatRequest::new(&setting, "text", 80)).unwrap()["max_tokens"],
        80
    );
    setting.profile.provider = Provider::OpenAi;
    setting.profile.base_url = "https://not-the-provider.example/v1".into();
    assert_eq!(setting.validate(), Err(Error::InvalidKey));
    setting.api_key = Some("key-for-test-only".into());
    assert_eq!(
        setting.validate().unwrap().as_str(),
        "https://api.openai.com/v1/chat/completions"
    );
    let request = serde_json::to_value(ChatRequest::new(&setting, "text", 80)).unwrap();
    assert_eq!(request["max_completion_tokens"], 80);
    assert!(request.get("max_tokens").is_none());
}

#[test]
fn normalizes_native_provider_responses_and_preserves_reported_usage() {
    let anthropic = adapters::anthropic(br#"{"model":"claude-test","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"Visible"}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"cache_read_input_tokens":20,"output_tokens":8}}"#).unwrap();
    assert_eq!(anthropic.text, "Visible");
    assert_eq!(anthropic.usage.unwrap().prompt_tokens, Some(25));
    assert!(anthropic.truncated);
    let gemini = adapters::gemini(br#"{"modelVersion":"gemini-test","candidates":[{"content":{"parts":[{"thought":true,"text":"hidden"},{"text":"Visible"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":7,"thoughtsTokenCount":3,"totalTokenCount":15}}"#).unwrap();
    assert_eq!(gemini.text, "Visible");
    assert_eq!(gemini.usage.unwrap().completion_tokens, Some(10));
    assert_eq!(
        adapters::gemini(br#"{"promptFeedback":{"blockReason":"SAFETY"}}"#).unwrap_err(),
        Error::NoText
    );
    let openai = chat_response(br#"{"model":"test","choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":9,"completion_tokens":6,"total_tokens":15,"completion_tokens_details":{"reasoning_tokens":3}}}"#).unwrap();
    assert_eq!(openai.usage.unwrap().total_tokens, Some(15));
}

#[test]
fn fixed_provider_endpoints_do_not_accept_user_overrides() {
    let mut setting = config("http://127.0.0.1/v1".into());
    for (provider, endpoint) in [
        (Provider::Anthropic, "https://api.anthropic.com/v1/messages"),
        (
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta/models/fixture-model:generateContent",
        ),
        (
            Provider::DeepSeek,
            "https://api.deepseek.com/v1/chat/completions",
        ),
    ] {
        setting.profile.provider = provider;
        assert_eq!(setting.validate().unwrap().as_str(), endpoint);
    }
}

#[tokio::test]
async fn sends_only_user_text_and_returns_provider_usage() {
    let (base, task) = server(Router::new().route("/v1/chat/completions", post(|headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer key-for-test-only");
        assert_eq!(body, json!({"model":"fixture-model","messages":[{"role":"user","content":"тест"}],"stream":false,"max_tokens":32}));
        Json(json!({"model":"actual-model","choices":[{"message":{"content":"Short response"},"finish_reason":"length"}],"usage":{"prompt_tokens":4,"completion_tokens":32,"total_tokens":36}}))
    }))).await;
    let answer = complete(config(base), "тест", 32).await.unwrap();
    assert_eq!(answer.text, "Short response");
    assert_eq!(answer.model.as_deref(), Some("actual-model"));
    assert_eq!(answer.usage.unwrap().total_tokens, Some(36));
    assert!(answer.truncated);
    task.abort();
}

#[tokio::test]
async fn does_not_follow_redirect_or_retry_rate_limit() {
    let rate_requests = Arc::new(AtomicUsize::new(0));
    let count = rate_requests.clone();
    let (base, task) = server(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/redirect-target")],
                    )
                }),
            )
            .route(
                "/redirect-target",
                post(|| async {
                    panic!("must not follow a redirect");
                    #[allow(unreachable_code)]
                    StatusCode::OK
                }),
            )
            .route(
                "/rate/chat/completions",
                post(move || async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        "provider detail must not be forwarded",
                    )
                }),
            ),
    )
    .await;
    assert_eq!(
        complete(config(base.clone()), "hello", 8)
            .await
            .unwrap_err(),
        Error::RequestRejected
    );
    assert_eq!(
        complete(config(base.replace("/v1", "/rate")), "hello", 8)
            .await
            .unwrap_err(),
        Error::RateLimit
    );
    assert_eq!(rate_requests.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn handles_keyless_loopback_and_bounds_payloads() {
    let (base, task) = server(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|request: Request| async move {
                    assert!(!request.headers().contains_key(header::AUTHORIZATION));
                    Json(json!({"choices":[{"message":{"content":"No reported usage"}}]}))
                }),
            )
            .route(
                "/large/chat/completions",
                post(|| async { Response::new(Body::from(vec![b'0'; MAX_BODY + 1])) }),
            )
            .route(
                "/unauthorized/chat/completions",
                post(|| async { (StatusCode::UNAUTHORIZED, "untrusted body") }),
            ),
    )
    .await;
    assert_eq!(
        complete(config(base.clone()), &"é".repeat(9000), 8)
            .await
            .unwrap_err(),
        Error::InvalidPrompt
    );
    assert_eq!(
        complete(config(base.clone()), "hello", 4097)
            .await
            .unwrap_err(),
        Error::InvalidOutputLimit
    );
    assert_eq!(
        complete(config(base.replace("/v1", "/large")), "hello", 8)
            .await
            .unwrap_err(),
        Error::ResponseTooLarge
    );
    assert_eq!(
        complete(config(base.replace("/v1", "/unauthorized")), "hello", 8)
            .await
            .unwrap_err(),
        Error::Authentication
    );
    let mut setting = config(base);
    setting.api_key = None;
    assert!(complete(setting, "hello", 8).await.unwrap().usage.is_none());
    task.abort();
}
