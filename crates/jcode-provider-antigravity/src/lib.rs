#![deny(unsafe_code)]
use chrono::{DateTime, Utc};
use jcode_provider_gemini::CodeAssistGenerateResponse;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

/// Default Antigravity model id (`gemini-4-neon-low`) used when resolving the
/// literal `"default"` alias or when no live catalog has been fetched yet. The
/// literal alias `"default"` is rejected by `generateContent` with HTTP 404, so
/// we must always resolve it to a real model id before issuing a request.
pub const DEFAULT_FALLBACK_MODEL: &str = "gemini-4-neon-low";
pub const AVAILABLE_MODELS: &[&str] = &[
    "gemini-4-neon-low",
    "gemini-4-neon-medium",
    "gemini-4-neon-high",
    "gemini-4-neon-xhigh",
    "gemini-4-hydrogen-low",
    "gemini-4-hydrogen-medium",
    "gemini-4-hydrogen-high",
    "gemini-4-argon-low",
    "gemini-4-argon-medium",
    "gemini-4-argon-high",
    "claude-opus-4-6-thinking",
    "claude-sonnet-4-6",
    "gemini-3.1-pro-high",
    "gemini-3.1-pro-low",
    "gemini-3-flash",
    "gemini-3-flash-agent",
    "gemini-3.5-flash-low",
    "gpt-oss-120b-medium",
];

const CATALOG_REFRESH_TTL_HOURS: i64 = 6;

/// Persisted warm catalog. Populated only from the official `agy acp` session.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct PersistedCatalog {
    pub models: Vec<CatalogModel>,
    pub fetched_at_rfc3339: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
}

/// Model catalog advertised by the official `agy acp` session, plus its
/// default model id. The alias `"default"` is not a real model id, so the
/// resolved default is what inference must actually send.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogSnapshot {
    pub models: Vec<CatalogModel>,
    pub default_model_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CatalogModel {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_fraction_milli: Option<u16>,
}

pub fn merge_antigravity_model_ids(models: impl IntoIterator<Item = String>) -> Vec<String> {
    let models: Vec<String> = models
        .into_iter()
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty())
        .collect();

    let mut seen = HashSet::new();
    let mut preferred = Vec::new();

    for known in AVAILABLE_MODELS {
        if models.iter().any(|model| model == known) && seen.insert((*known).to_string()) {
            preferred.push((*known).to_string());
        }
    }

    let mut extras: Vec<String> = models
        .into_iter()
        .filter(|model| seen.insert(model.clone()))
        .collect();
    extras.sort();
    preferred.extend(extras);
    preferred
}

pub fn is_known_model(model: &str) -> bool {
    let normalized = model.trim();
    !normalized.is_empty() && AVAILABLE_MODELS.contains(&normalized)
}


pub fn catalog_model_detail(model: &CatalogModel) -> String {
    let mut parts = Vec::new();
    if let Some(display_name) = model.display_name.as_deref()
        && display_name != model.id
    {
        parts.push(display_name.to_string());
    }
    if model.recommended {
        parts.push("recommended".to_string());
    }
    if let Some(tag_title) = model.tag_title.as_deref() {
        parts.push(tag_title.to_string());
    }
    if let Some(model_provider) = model.model_provider.as_deref() {
        parts.push(model_provider.to_ascii_lowercase());
    }
    if let Some(remaining) = model.remaining_fraction_milli {
        let percent = remaining as f64 / 10.0;
        parts.push(format!("quota {:.1}%", percent));
    }
    if let Some(reset_time) = model.reset_time.as_deref() {
        parts.push(format!("resets {}", reset_time));
    }
    parts.join(" · ")
}

pub fn catalog_is_stale(fetched_at_rfc3339: &str) -> bool {
    let Ok(fetched_at) = DateTime::parse_from_rfc3339(fetched_at_rfc3339) else {
        return true;
    };
    Utc::now()
        .signed_duration_since(fetched_at.with_timezone(&Utc))
        .num_hours()
        >= CATALOG_REFRESH_TTL_HOURS
}

/// Whether a resolved Antigravity model id targets an Anthropic Claude model.
pub fn model_is_claude(model: &str) -> bool {
    model.trim().to_ascii_lowercase().contains("claude")
}

/// Whether a `generateContent` response is an abnormal turn that produced no
/// usable output (no text, no function call). This is the shape Gemini-3
/// "thinking" models intermittently return when they emit Python-style
/// pseudo-code instead of a clean functionCall: `finish_reason ==
/// MALFORMED_FUNCTION_CALL` (or another non-terminal reason) with empty content.
/// Such a turn is worth one transparent retry before surfacing an error.
///
/// Normal terminal reasons (`STOP`, `MAX_TOKENS`, unspecified) are never treated
/// as retryable here, even with empty content, so a legitimately empty answer is
/// not retried in a loop.
pub fn is_retryable_empty_turn(response: &CodeAssistGenerateResponse) -> bool {
    let Some(candidate) = response
        .response
        .as_ref()
        .and_then(|r| r.candidates.as_ref())
        .and_then(|c| c.first())
    else {
        // No candidate at all is handled separately (hard error), not retried here.
        return false;
    };
    let produced_output = candidate
        .content
        .as_ref()
        .map(|content| {
            content.parts.iter().any(|part| {
                part.function_call.is_some()
                    || (!part.is_thought()
                        && part.text.as_deref().is_some_and(|text| !text.is_empty()))
            })
        })
        .unwrap_or(false);
    if produced_output {
        return false;
    }
    candidate
        .finish_reason
        .as_deref()
        .map(|reason| {
            !matches!(
                reason.to_ascii_uppercase().as_str(),
                "STOP" | "MAX_TOKENS" | "FINISH_REASON_UNSPECIFIED" | ""
            )
        })
        .unwrap_or(false)
}

/// Detect the recovery marker used when unsigned historical tool calls have to
/// be downgraded to text. Gemini can imitate that marker as a new assistant
/// response, which looks like a tool call but is not safe to execute.
pub fn is_pseudo_tool_call_turn(response: &CodeAssistGenerateResponse) -> bool {
    response
        .response
        .as_ref()
        .and_then(|response| response.candidates.as_ref())
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.content.as_ref())
        .is_some_and(|content| {
            content.parts.iter().any(|part| {
                !part.is_thought()
                    && part
                        .text
                        .as_deref()
                        .is_some_and(jcode_provider_gemini::stream::is_pseudo_tool_call_text)
            })
        })
}

/// Remap model ids that the Antigravity catalog advertises but the
/// `generateContent`/`streamGenerateContent` backend cannot actually service,
/// onto an equivalent id that works.
///
/// `gemini-3.1-pro-high` is advertised as `available` and is a *recognized* id
/// (a typo'd id returns HTTP 404, but this one returns HTTP 400), yet every
/// request for it is rejected with a detail-less HTTP 400 "Request contains an
/// invalid argument" on both the unary and streaming endpoints, across all
/// client versions, with or without tools, and regardless of `generationConfig`
/// / `thinkingConfig`. The sibling `gemini-3.1-pro-low` accepts byte-identical
/// requests and succeeds, and `gemini-pro-agent` advertises the *same* display
/// name ("Gemini 3.1 Pro (High)"), provider, and token limits while accepting
/// the same requests, so it is the working route to the High Pro model. Map the
/// broken id onto it so users who pick "Gemini 3.1 Pro (High)" get a working
/// model instead of a hard 400.
pub fn remap_unsupported_model(model: &str) -> &str {
    match model {
        "gemini-3.1-pro-high" => "gemini-pro-agent",
        other => other,
    }
}

/// Whether a resolved Antigravity model id targets a Gemini model.
pub fn model_is_gemini(model: &str) -> bool {
    model.trim().to_ascii_lowercase().starts_with("gemini")
}

/// The schema dialect the Antigravity backend will validate a request against,
/// which depends on which upstream the resolved model is routed to.
///
/// The Cloud Code backend multiplexes several upstreams behind one
/// `generateContent` endpoint, and each validates tool schemas differently:
///
/// - **Gemini** (native): an OpenAPI 3.0 subset. Rejects draft keywords such as
///   `propertyNames` (#754) and `required` naming an undeclared property (#655).
/// - **Claude** (Gemini->Anthropic translation): rejects combiners
///   (`anyOf`/`oneOf`/`allOf`) at any depth with HTTP 400 "must match JSON
///   Schema draft 2020-12".
/// - **gpt-oss / other OpenAI-compatible bridges**: round-trip numeric bounds
///   through a protobuf `int64`, which proto3 JSON re-encodes as a string, then
///   reject the string ("'10' is not of type 'integer'").
pub fn antigravity_dialect(model: &str) -> &'static jcode_schema_dialect::DialectSpec {
    if model_is_gemini(model) {
        &jcode_schema_dialect::registry::GEMINI
    } else if model_is_claude(model) {
        &jcode_schema_dialect::registry::ANTIGRAVITY_CLAUDE
    } else {
        &jcode_schema_dialect::registry::ANTIGRAVITY_BRIDGE
    }
}

/// Normalize a tool-parameter JSON schema for the Antigravity backend path the
/// resolved model uses. See [`antigravity_dialect`] for the per-upstream rules
/// and `jcode-schema-dialect` for why the subsets are allow-lists.
pub fn antigravity_compatible_schema(schema: &Value, model: &str) -> Value {
    jcode_schema_dialect::normalize(schema, antigravity_dialect(model))
}

/// Numeric JSON Schema bounds an OpenAI-compatible Antigravity bridge corrupts
/// when round-tripping through a protobuf `int64` field.
const NUMERIC_SCHEMA_BOUND_KEYS: &[&str] = &[
    "minItems",
    "maxItems",
    "minLength",
    "maxLength",
    "minProperties",
    "maxProperties",
];

/// Recursively drop [`NUMERIC_SCHEMA_BOUND_KEYS`] from a schema. See
/// `antigravity_compatible_schema` for why this is needed.
pub fn strip_numeric_schema_bounds(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                if NUMERIC_SCHEMA_BOUND_KEYS.contains(&key.as_str()) {
                    continue;
                }
                out.insert(key.clone(), strip_numeric_schema_bounds(value));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(strip_numeric_schema_bounds).collect())
        }
        _ => schema.clone(),
    }
}

/// Collapse JSON Schema combiners (`anyOf`/`oneOf`/`allOf`) to their first
/// branch throughout a tool-parameter schema.
///
/// The Antigravity Cloud Code backend forwards Claude tool calls through a
/// Gemini->Anthropic schema translation that rejects these combiners with
/// HTTP 400 ("input_schema: JSON schema is invalid. It must match JSON Schema
/// draft 2020-12"). Collapsing to the first branch preserves a usable, valid
/// schema (e.g. `anyOf: [string, array<string>]` becomes `string`) so the tool
/// call is accepted; the agent simply uses the primary branch's shape.
pub fn flatten_schema_combiners(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            for combiner in ["anyOf", "oneOf", "allOf"] {
                if let Some(Value::Array(branches)) = map.get(combiner)
                    && let Some(first) = branches.first()
                {
                    // Merge sibling keys (e.g. `description`) onto the chosen
                    // branch so we don't lose prompt-visible metadata.
                    let mut flattened = match flatten_schema_combiners(first) {
                        Value::Object(branch_map) => branch_map,
                        other => return other,
                    };
                    for (key, value) in map {
                        if key == combiner {
                            continue;
                        }
                        flattened
                            .entry(key.clone())
                            .or_insert_with(|| flatten_schema_combiners(value));
                    }
                    return Value::Object(flattened);
                }
            }
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                out.insert(key.clone(), flatten_schema_combiners(value));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(flatten_schema_combiners).collect()),
        _ => schema.clone(),
    }
}
