use super::{Answer, Error, Result, Usage};
use serde::Deserialize;

#[derive(Deserialize)]
struct TextPart {
    text: Option<String>,
    #[serde(default)]
    thought: bool,
}

fn visible_text(parts: Vec<TextPart>) -> Result<String> {
    let text = parts
        .into_iter()
        .filter(|part| !part.thought)
        .filter_map(|part| part.text)
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        Err(Error::NoText)
    } else {
        Ok(text)
    }
}

#[derive(Deserialize)]
struct AnthropicReply {
    model: Option<String>,
    content: Vec<TextPart>,
    stop_reason: Option<String>,
    usage: Option<AnthropicUsage>,
}
#[derive(Deserialize)]
struct AnthropicUsage {
    input_tokens: u32,
    output_tokens: u32,
    cache_creation_input_tokens: Option<u32>,
    cache_read_input_tokens: Option<u32>,
}

pub(super) fn anthropic(bytes: &[u8]) -> Result<Answer> {
    let reply: AnthropicReply =
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let usage = reply.usage.map(|usage| {
        let prompt = usage
            .input_tokens
            .checked_add(usage.cache_creation_input_tokens.unwrap_or_default())
            .and_then(|sum| sum.checked_add(usage.cache_read_input_tokens.unwrap_or_default()));
        Usage {
            prompt_tokens: prompt,
            completion_tokens: Some(usage.output_tokens),
            total_tokens: prompt.and_then(|sum| sum.checked_add(usage.output_tokens)),
        }
    });
    Ok(Answer {
        text: visible_text(reply.content)?,
        model: reply.model,
        usage,
        truncated: reply.stop_reason.as_deref() == Some("max_tokens"),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiReply {
    model_version: Option<String>,
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    usage_metadata: Option<GeminiUsage>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiCandidate {
    content: Option<GeminiContent>,
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct GeminiContent {
    parts: Vec<TextPart>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsage {
    prompt_token_count: Option<u32>,
    candidates_token_count: Option<u32>,
    thoughts_token_count: Option<u32>,
    total_token_count: Option<u32>,
}

pub(super) fn gemini(bytes: &[u8]) -> Result<Answer> {
    let reply: GeminiReply = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let candidate = reply.candidates.into_iter().next().ok_or(Error::NoText)?;
    let usage = reply.usage_metadata.map(|usage| Usage {
        prompt_tokens: usage.prompt_token_count,
        completion_tokens: usage
            .candidates_token_count
            .and_then(|tokens| tokens.checked_add(usage.thoughts_token_count.unwrap_or_default())),
        total_tokens: usage.total_token_count,
    });
    Ok(Answer {
        text: visible_text(candidate.content.ok_or(Error::NoText)?.parts)?,
        model: reply.model_version,
        usage,
        truncated: candidate.finish_reason.as_deref() == Some("MAX_TOKENS"),
    })
}
