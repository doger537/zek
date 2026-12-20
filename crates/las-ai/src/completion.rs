use super::{Answer, Configuration, Error, Provider, Result, Usage};
use reqwest::{header, StatusCode};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use zeroize::Zeroizing;

const MAX_BODY: usize = 512 * 1024;

mod adapters;

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 1],
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
}

impl<'a> ChatRequest<'a> {
    fn new(configuration: &'a Configuration, prompt: &'a str, limit: u32) -> Self {
        Self {
            model: &configuration.profile.model,
            messages: [ChatMessage {
                role: "user",
                content: prompt,
            }],
            stream: false,
            max_completion_tokens: (configuration.profile.provider == Provider::OpenAi)
                .then_some(limit),
            max_tokens: matches!(
                configuration.profile.provider,
                Provider::Compatible | Provider::DeepSeek
            )
            .then_some(limit),
        }
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    model: Option<String>,
    choices: Vec<Choice>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
    refusal: Option<String>,
}

fn network(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Network
    }
}

fn status_error(status: StatusCode) -> Error {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Error::Authentication,
        StatusCode::TOO_MANY_REQUESTS => Error::RateLimit,
        _ if status.is_server_error() => Error::ProviderUnavailable,
        _ => Error::RequestRejected,
    }
}

pub(crate) fn validate_input(prompt: &str, limit: u32) -> Result<()> {
    if prompt.trim().is_empty() || prompt.len() > 16 * 1024 {
        return Err(Error::InvalidPrompt);
    }
    if !(1..=4096).contains(&limit) {
        return Err(Error::InvalidOutputLimit);
    }
    Ok(())
}

pub(crate) async fn complete(
    mut configuration: Configuration,
    prompt: &str,
    limit: u32,
) -> Result<Answer> {
    validate_input(prompt, limit)?;
    let endpoint = configuration.validate()?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(network)?;
    let provider = configuration.profile.provider;
    let builder = client.post(endpoint);
    let mut request = match provider {
        Provider::Anthropic => builder.header("anthropic-version", "2023-06-01").json(&serde_json::json!({"model":configuration.profile.model,"max_tokens":limit,"messages":[{"role":"user","content":prompt}]})),
        Provider::Gemini => builder.json(&serde_json::json!({"contents":[{"role":"user","parts":[{"text":prompt}]}],"generationConfig":{"maxOutputTokens":limit,"candidateCount":1}})),
        _ => builder.json(&ChatRequest::new(&configuration, prompt, limit)),
    };
    if let Some(key) = &configuration.api_key {
        let (name, value) = match provider {
            Provider::Anthropic => (
                header::HeaderName::from_static("x-api-key"),
                Zeroizing::new(key.clone()),
            ),
            Provider::Gemini => (
                header::HeaderName::from_static("x-goog-api-key"),
                Zeroizing::new(key.clone()),
            ),
            _ => (
                header::AUTHORIZATION,
                Zeroizing::new(format!("Bearer {key}")),
            ),
        };
        let mut authorization =
            header::HeaderValue::from_str(&value).map_err(|_| Error::InvalidKey)?;
        authorization.set_sensitive(true);
        request = request.header(name, authorization);
    }
    drop(configuration);
    let mut response = request.send().await.map_err(network)?;
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_BODY as u64)
    {
        return Err(Error::ResponseTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > MAX_BODY - bytes.len() {
            return Err(Error::ResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    match provider {
        Provider::Anthropic => adapters::anthropic(&bytes),
        Provider::Gemini => adapters::gemini(&bytes),
        _ => chat_response(&bytes),
    }
}

fn chat_response(bytes: &[u8]) -> Result<Answer> {
    let response: ChatResponse =
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let choice = response.choices.into_iter().next().ok_or(Error::NoText)?;
    let text = choice
        .message
        .content
        .filter(|text| !text.trim().is_empty())
        .or(choice
            .message
            .refusal
            .filter(|text| !text.trim().is_empty()))
        .ok_or(Error::NoText)?;
    Ok(Answer {
        text,
        model: response.model,
        usage: response.usage,
        truncated: choice.finish_reason.as_deref() == Some("length"),
    })
}

#[cfg(test)]
mod tests;
