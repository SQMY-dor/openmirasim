//! Per-model reservation and usage metering for an opt-in set of providers.

use super::plan_pool::UpstreamReply;
use crate::db::Db;
use crate::db::credits::{CreditReservation, CreditSettlement};
use axum::http::{Method, StatusCode, header};
use bytes::Bytes;
use futures::{Stream, StreamExt};
use om_core::credits::{MAX_CREDIT_UNITS, ModelTokenUsage};
use om_core::ids::{MemberId, SessionId, TurnId};
use om_core::{CoreError, CoreResult};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CreditPayer {
    member: MemberId,
    turn: TurnId,
}

/// Owned by one live session grant. Only the server's session actor can name a payer.
#[derive(Clone, Default)]
pub(crate) struct CreditTurn(Arc<Mutex<Option<CreditPayer>>>);

impl CreditTurn {
    pub(crate) fn begin(&self, member: Option<&MemberId>, turn: &TurnId) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            member.map(|member| CreditPayer {
                member: member.clone(),
                turn: turn.clone(),
            });
    }

    pub(crate) fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    pub(super) fn payer(&self) -> Option<CreditPayer> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn allows_steer(&self, member: Option<&MemberId>) -> bool {
        self.payer()
            .is_none_or(|payer| Some(&payer.member) == member)
    }
}

/// Host-supplied rates keyed first by proxy provider id and then by request model id.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct CreditRates(HashMap<String, HashMap<String, Rate>>);

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    input_per_token: i64,
    output_per_token: i64,
    cache_read_per_token: Option<i64>,
    cache_write_per_token: Option<i64>,
    reserve: i64,
}

impl Rate {
    fn weights(self) -> [i64; 4] {
        [
            self.input_per_token,
            self.output_per_token,
            self.cache_read_per_token.unwrap_or(self.input_per_token),
            self.cache_write_per_token.unwrap_or(self.input_per_token),
        ]
    }

    fn cost(self, usage: ModelTokenUsage) -> Option<i64> {
        let counts = [
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write,
        ];
        let cost: i128 = self
            .weights()
            .into_iter()
            .zip(counts)
            .map(|(weight, tokens)| i128::from(weight) * i128::from(tokens))
            .sum();
        (cost <= i128::from(MAX_CREDIT_UNITS)).then_some(cost as i64)
    }
}

impl CreditRates {
    pub(super) fn validate(&self, known: impl Fn(&str) -> bool) -> CoreResult<()> {
        if self.0.is_empty() {
            return Err(CoreError::InvalidInput(
                "model credit rates cannot be empty".into(),
            ));
        }
        for (provider, models) in &self.0 {
            if !known(provider) || models.is_empty() {
                return Err(CoreError::InvalidInput(format!(
                    "model credit rates need a configured provider and at least one model for {provider}"
                )));
            }
            for (model, rate) in models {
                let weights = rate.weights();
                if model.trim().is_empty()
                    || model.len() > 256
                    || !(1..=MAX_CREDIT_UNITS).contains(&rate.reserve)
                    || !weights.iter().all(|w| (0..=MAX_CREDIT_UNITS).contains(w))
                    || weights == [0; 4]
                {
                    return Err(CoreError::InvalidInput(format!(
                        "invalid model credit rate for {provider}/{model}"
                    )));
                }
            }
        }
        Ok(())
    }
}

pub(super) struct CreditMeter {
    pub(super) rates: CreditRates,
    pub(super) db: Db,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WireApi {
    Chat,
    Responses,
    Anthropic,
}

impl CreditMeter {
    pub(super) fn includes(&self, provider: &str) -> bool {
        self.rates.0.contains_key(provider)
    }

    pub(super) async fn admit(
        &self,
        session: &SessionId,
        payer: CreditPayer,
        provider: &str,
        api: WireApi,
        body: Bytes,
    ) -> CoreResult<(Bytes, PendingCharge)> {
        let mut value: Value = serde_json::from_slice(&body)
            .map_err(|_| CoreError::InvalidInput("model request must be a JSON object".into()))?;
        let request = value
            .as_object_mut()
            .ok_or_else(|| CoreError::InvalidInput("model request must be a JSON object".into()))?;
        if ["models", "route", "fallbacks"]
            .iter()
            .any(|key| request.contains_key(*key))
        {
            return Err(CoreError::InvalidInput(
                "choose one model for shared model credit".into(),
            ));
        }
        if api == WireApi::Responses
            && request.get("background").and_then(Value::as_bool) == Some(true)
        {
            return Err(CoreError::InvalidInput(
                "shared model credit requires a foreground response".into(),
            ));
        }
        let model = request
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::InvalidInput("model request requires a model id".into()))?;
        let rate = self
            .rates
            .0
            .get(provider)
            .and_then(|models| models.get(model))
            .copied()
            .ok_or_else(|| {
                CoreError::Forbidden("this model is not enabled for shared credit".into())
            })?;
        let model = model.to_owned();
        if api == WireApi::Chat && request.get("stream").and_then(Value::as_bool) == Some(true) {
            let options = request.entry("stream_options").or_insert(Value::Null);
            if options.is_null() {
                *options = Value::Object(Default::default());
            }
            options
                .as_object_mut()
                .ok_or_else(|| CoreError::InvalidInput("stream_options must be an object".into()))?
                .insert("include_usage".into(), Value::Bool(true));
        }
        // Serialize a single model field, even when the original JSON used duplicate keys.
        let body = serde_json::to_vec(&value)
            .map_err(|_| CoreError::InvalidInput("cannot encode model request".into()))?;
        drop(value);
        let id = uuid::Uuid::now_v7().to_string();
        let mut charge = PendingCharge {
            id: Some(id.clone()),
            db: self.db.clone(),
            rate,
        };
        let reservation = self
            .db
            .reserve_model_credit(CreditReservation {
                id,
                session_id: session.clone(),
                turn_id: payer.turn,
                member_id: payer.member,
                provider: provider.into(),
                model,
                units: rate.reserve,
            })
            .await;
        if let Err(err) = reservation {
            charge.id = None;
            return Err(err);
        }
        Ok((Bytes::from(body), charge))
    }
}

pub(super) fn route(
    kind: om_core::proxy::ProviderKind,
    method: &Method,
    path: &str,
) -> Result<Option<WireApi>, StatusCode> {
    use om_core::proxy::ProviderKind::{Anthropic, OpenAi};
    let path = path.strip_prefix("v1/").unwrap_or(path);
    match (kind, method, path) {
        (_, &Method::GET, "models") | (Anthropic, &Method::POST, "messages/count_tokens") => {
            Ok(None)
        }
        (OpenAi, &Method::POST, "chat/completions") => Ok(Some(WireApi::Chat)),
        (OpenAi, &Method::POST, "responses") => Ok(Some(WireApi::Responses)),
        (Anthropic, &Method::POST, "messages") => Ok(Some(WireApi::Anthropic)),
        _ => Err(StatusCode::FORBIDDEN),
    }
}

pub(super) struct PendingCharge {
    id: Option<String>,
    db: Db,
    rate: Rate,
}

impl PendingCharge {
    pub(super) async fn finish(&mut self, settlement: CreditSettlement) {
        if let Some(id) = self.id.clone() {
            match self.db.settle_model_credit(id.clone(), settlement).await {
                Ok(()) => self.id = None,
                Err(e) => {
                    tracing::error!(call = %id, error = %e, "cannot settle model credit call")
                }
            }
        }
    }

    async fn finish_usage(&mut self, usage: Option<ModelTokenUsage>) {
        let measured = usage.and_then(|usage| {
            self.rate
                .cost(usage)
                .map(|units| CreditSettlement::Measured { units, usage })
        });
        self.finish(measured.unwrap_or(CreditSettlement::Unverified))
            .await;
    }

    pub(super) fn stream(
        self,
        response: UpstreamReply,
        api: WireApi,
    ) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
        let is_sse = response
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|ty| ty.trim().eq_ignore_ascii_case("text/event-stream"))
            });
        let collector = if is_sse {
            UsageCollector::Sse(SseUsage::default())
        } else {
            UsageCollector::Json {
                rest: response.content_length,
                buffer: Some(Vec::new()),
            }
        };
        futures::stream::unfold(
            (response.body, self, collector),
            move |(mut stream, mut charge, mut collector)| async move {
                match stream.next().await {
                    Some(Ok(chunk)) => {
                        if charge.id.is_some() && collector.push(api, &chunk) {
                            charge.finish_usage(collector.usage(api)).await;
                        }
                        Some((Ok(chunk), (stream, charge, collector)))
                    }
                    Some(Err(err)) => {
                        charge.finish(CreditSettlement::Unverified).await;
                        Some((Err(err), (stream, charge, collector)))
                    }
                    None => {
                        if charge.id.is_some() {
                            charge.finish_usage(collector.usage(api)).await;
                        }
                        None
                    }
                }
            },
        )
    }
}

impl Drop for PendingCharge {
    fn drop(&mut self) {
        if let (Some(id), Ok(runtime)) = (self.id.take(), tokio::runtime::Handle::try_current()) {
            let db = self.db.clone();
            runtime.spawn(async move {
                if let Err(e) = db.settle_model_credit(id.clone(), CreditSettlement::Unverified).await {
                    tracing::error!(call = %id, error = %e, "cannot mark model credit call unverified");
                }
            });
        }
    }
}

pub(super) fn rejected(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::PAYMENT_REQUIRED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::TOO_MANY_REQUESTS
    )
}

fn openai_usage(api: WireApi, value: &Value) -> Option<ModelTokenUsage> {
    let usage = value.get("usage")?;
    let (input, output, details) = if api == WireApi::Chat {
        (
            "prompt_tokens",
            "completion_tokens",
            "prompt_tokens_details",
        )
    } else {
        ("input_tokens", "output_tokens", "input_tokens_details")
    };
    let cache_read = usage[details]["cached_tokens"]
        .as_u64()
        .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
        .unwrap_or_default();
    Some(ModelTokenUsage {
        input: usage[input].as_u64()?.checked_sub(cache_read)?,
        output: usage[output].as_u64()?,
        cache_read,
        cache_write: 0,
    })
}

#[derive(Default)]
struct AnthropicUsage {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

impl AnthropicUsage {
    fn update(&mut self, value: &Value) {
        self.input = value["input_tokens"].as_u64().or(self.input);
        self.output = value["output_tokens"].as_u64().or(self.output);
        self.cache_read = value["cache_read_input_tokens"]
            .as_u64()
            .or(self.cache_read);
        self.cache_write = value["cache_creation_input_tokens"]
            .as_u64()
            .or(self.cache_write);
    }

    fn usage(&self) -> Option<ModelTokenUsage> {
        Some(ModelTokenUsage {
            input: self.input?,
            output: self.output?,
            cache_read: self.cache_read.unwrap_or_default(),
            cache_write: self.cache_write.unwrap_or_default(),
        })
    }
}

const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 1024 * 1024;

enum UsageCollector {
    Json {
        rest: Option<u64>,
        buffer: Option<Vec<u8>>,
    },
    Sse(SseUsage),
}

impl UsageCollector {
    fn push(&mut self, api: WireApi, chunk: &[u8]) -> bool {
        match self {
            Self::Json { rest, buffer } => {
                if let Some(buf) = buffer {
                    if buf.len() + chunk.len() <= MAX_JSON_BYTES {
                        buf.extend_from_slice(chunk);
                    } else {
                        *buffer = None;
                    }
                }
                if let Some(bytes_left) = rest {
                    *bytes_left = bytes_left.saturating_sub(chunk.len() as u64);
                    *bytes_left == 0
                } else {
                    false
                }
            }
            Self::Sse(sse) => sse.push(api, chunk),
        }
    }

    fn usage(&self, api: WireApi) -> Option<ModelTokenUsage> {
        match self {
            Self::Json { buffer, .. } => {
                let value: Value = serde_json::from_slice(buffer.as_deref()?).ok()?;
                if api == WireApi::Anthropic {
                    let mut usage = AnthropicUsage::default();
                    usage.update(&value["usage"]);
                    usage.usage()
                } else {
                    openai_usage(api, &value)
                }
            }
            Self::Sse(sse) => sse.usage,
        }
    }
}

#[derive(Default)]
struct SseUsage {
    line: Vec<u8>,
    data: Vec<u8>,
    skip_line: bool,
    skip_event: bool,
    usage: Option<ModelTokenUsage>,
    anthropic: AnthropicUsage,
}

impl SseUsage {
    fn push(&mut self, api: WireApi, chunk: &[u8]) -> bool {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if !self.skip_line && self.line.len() + part.len() <= MAX_EVENT_BYTES {
                self.line.extend_from_slice(part);
            } else {
                self.skip_line = true;
                self.skip_event = true;
            }
            if !part.ends_with(b"\n") {
                continue;
            }
            if !self.skip_line {
                let line = &self.line[..self.line.len() - 1];
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if line.is_empty() {
                    let data = std::mem::take(&mut self.data);
                    let terminal = !self.skip_event && self.event(api, &data);
                    self.skip_event = false;
                    if terminal {
                        return true;
                    }
                } else if !self.skip_event
                    && let Some(value) = line.strip_prefix(b"data:")
                {
                    let value = value.strip_prefix(b" ").unwrap_or(value);
                    if self.data.len() + value.len() < MAX_EVENT_BYTES {
                        self.data.extend_from_slice(value);
                        self.data.push(b'\n');
                    } else {
                        self.skip_event = true;
                    }
                }
            }
            self.line.clear();
            self.skip_line = false;
        }
        false
    }

    fn event(&mut self, api: WireApi, data: &[u8]) -> bool {
        if api == WireApi::Chat && data == b"[DONE]\n" {
            return true;
        }
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return false;
        };
        match (api, value["type"].as_str().unwrap_or_default()) {
            (WireApi::Chat, _) => {
                let Some(usage) = openai_usage(api, &value) else {
                    return false;
                };
                self.usage = Some(usage);
                value["choices"].as_array().is_some_and(Vec::is_empty)
            }
            (
                WireApi::Responses,
                "response.completed" | "response.incomplete" | "response.failed",
            ) => {
                self.usage = openai_usage(api, &value["response"]);
                true
            }
            (WireApi::Anthropic, "message_start") => {
                self.anthropic.update(&value["message"]["usage"]);
                false
            }
            (WireApi::Anthropic, "message_delta") => {
                self.anthropic.update(&value["usage"]);
                false
            }
            (WireApi::Anthropic, "message_stop") => {
                self.usage = self.anthropic.usage();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_usage_only_frame_settles_before_done_marker() {
        let mut collector = UsageCollector::Sse(SseUsage::default());
        let frame =
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":4}}\n\n";
        assert!(collector.push(WireApi::Chat, frame));
        assert_eq!(
            collector.usage(WireApi::Chat),
            Some(ModelTokenUsage {
                input: 12,
                output: 4,
                cache_read: 0,
                cache_write: 0,
            })
        );
    }

    #[test]
    fn anthropic_stream_combines_separated_cumulative_usage() {
        let upstream = concat!(
            "event: message_start\r\n",
            "data: {\"type\":\"message_start\",",
            "\"message\":{\"usage\":{\"input_tokens\":3,\"cache_creation_input_tokens\":5,",
            "\"cache_read_input_tokens\":7,\"output_tokens\":1}}}\r\n\r\n",
            "data: {\"type\":\"message_delta\",\r\n",
            "data: \"usage\":{\"output_tokens\":12}}\r\n\r\n",
            "data: {\"type\":\"message_stop\"}\r\n\r\n",
        );
        let mut collector = UsageCollector::Sse(SseUsage::default());
        for chunk in upstream.as_bytes().chunks(3) {
            collector.push(WireApi::Anthropic, chunk);
        }
        assert_eq!(
            collector.usage(WireApi::Anthropic),
            Some(ModelTokenUsage {
                input: 3,
                output: 12,
                cache_read: 7,
                cache_write: 5
            })
        );
    }

    #[test]
    fn responses_stream_uses_nested_final_usage() {
        let mut collector = UsageCollector::Sse(SseUsage::default());
        let data = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":",
            "{\"input_tokens\":20,\"input_tokens_details\":{\"cached_tokens\":9},\"output_tokens\":12}}}\n\n",
        );
        assert!(collector.push(WireApi::Responses, data.as_bytes()));
        assert_eq!(
            collector.usage(WireApi::Responses),
            Some(ModelTokenUsage {
                input: 11,
                output: 12,
                cache_read: 9,
                cache_write: 0
            })
        );
    }
}
