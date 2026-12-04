use std::ops::Add;

use serde::Serialize;
use serde_json::Value;

use crate::{
    ContextError,
    json::{compact_bytes, spaced_chars},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ContextBudget {
    pub context_window_tokens: u32,
    pub output_reserve_tokens: u32,
    pub transport_margin_tokens: u32,
    pub available_input_tokens: u32,
    pub pressure_threshold_tokens: u32,
}

pub fn resolve_context_budget(
    window: u32,
    reserve: Option<i64>,
    margin: Option<i64>,
) -> Result<ContextBudget, ContextError> {
    if window == 0 {
        return Err(ContextError::BudgetExceeded);
    }
    let margin = margin
        .map(|value| value.clamp(0, i64::from(window - 1)) as u32)
        .unwrap_or_else(|| (window / 50).clamp(512, 4096));
    let reserve = reserve
        .map(|value| value.clamp(1, i64::from(window.saturating_sub(margin).max(1))) as u32)
        .unwrap_or_else(|| (window / 10).clamp(2048, 8192));
    let available = window.saturating_sub(margin).saturating_sub(reserve);
    let threshold = (u64::from(available) * 9 / 10) as u32;
    if threshold == 0 {
        return Err(ContextError::BudgetExceeded);
    }
    Ok(ContextBudget {
        context_window_tokens: window,
        output_reserve_tokens: reserve,
        transport_margin_tokens: margin,
        available_input_tokens: available,
        pressure_threshold_tokens: threshold,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ContextTokenEstimate {
    pub text_tokens: u64,
    pub multimodal_tokens: u64,
    pub image_count: u64,
    pub pdf_page_count: u64,
    pub total_tokens: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cost {
    count: u64,
    legacy_chars: u64,
    bytes: u64,
    images: u64,
    pages: u64,
}

impl Add for Cost {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            count: self.count + other.count,
            legacy_chars: self.legacy_chars + other.legacy_chars,
            bytes: self.bytes + other.bytes,
            images: self.images.saturating_add(other.images),
            pages: self.pages.saturating_add(other.pages),
        }
    }
}

impl Cost {
    pub(crate) fn message(message: &Value) -> Result<Self, ContextError> {
        let fields = message.as_object().ok_or(ContextError::InvalidHistory)?;
        let (images, pages) = media(message);
        let role = fields
            .get("role")
            .and_then(Value::as_str)
            .map_or(0, |s| chars(s) + 1);
        let legacy = if let Some(content) = fields.get("content") {
            content_chars(content)?
        } else {
            let parts = ["arguments", "output", "result", "text"]
                .iter()
                .filter_map(|key| fields.get(*key));
            let (count, length) = parts.fold((0u64, 0), |(count, length), value| {
                (
                    count + 1,
                    length + value.as_str().map_or_else(|| spaced_chars(value), chars),
                )
            });
            if count == 0 {
                spaced_chars(message)
            } else {
                length + count - 1
            }
        };
        Ok(Self {
            count: 1,
            legacy_chars: role + legacy,
            bytes: compact_bytes(message),
            images,
            pages,
        })
    }

    pub(crate) fn framed_bytes(self) -> u64 {
        2 + self.bytes + self.count.saturating_sub(1)
    }

    pub(crate) fn estimate(self) -> ContextTokenEstimate {
        let text_tokens = self
            .legacy_chars
            .div_ceil(4)
            .max(self.framed_bytes().div_ceil(4));
        let multimodal_tokens = self
            .images
            .saturating_mul(2048)
            .saturating_add(self.pages.saturating_mul(4096));
        ContextTokenEstimate {
            text_tokens,
            multimodal_tokens,
            image_count: self.images,
            pdf_page_count: self.pages,
            total_tokens: text_tokens.saturating_add(multimodal_tokens),
        }
    }
}

fn chars(text: &str) -> u64 {
    text.chars().count() as u64
}

fn content_chars(content: &Value) -> Result<u64, ContextError> {
    match content {
        Value::String(text) => Ok(chars(text)),
        Value::Null => Ok(0),
        Value::Bool(value) => Ok(if *value { 4 } else { 5 }),
        Value::Array(blocks) => {
            blocks
                .iter()
                .filter(|block| block.is_object())
                .try_fold(0, |sum, block| {
                    let length = match block["type"].as_str().unwrap_or_default() {
                        "text" | "input_text" | "output_text" => match &block["text"] {
                            Value::String(text) => chars(text),
                            Value::Null => 0,
                            _ => return Err(ContextError::InvalidHistory),
                        },
                        "image" | "input_image" => 7,
                        "pdf" | "document" | "input_file" => 5,
                        _ => spaced_chars(block),
                    };
                    Ok(sum + length)
                })
        }
        other => Ok(spaced_chars(other)),
    }
}

fn media(value: &Value) -> (u64, u64) {
    fn sum<'a>(items: impl Iterator<Item = &'a Value>) -> (u64, u64) {
        items.fold((0u64, 0u64), |(images, pages), item| {
            let (i, p) = media(item);
            (images.saturating_add(i), pages.saturating_add(p))
        })
    }
    let fields = match value {
        Value::Array(items) => return sum(items.iter()),
        Value::Object(fields) => fields,
        _ => return (0, 0),
    };
    let field = |name| {
        fields
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let block = field("type");
    let attachment = field("schema") == "unchain.host_resolved_attachment.v1";
    let mime = if field("media_type").is_empty() {
        field("mime_type")
    } else {
        field("media_type")
    };
    let matches = |name: &str| block.eq_ignore_ascii_case(name);
    let attached = |name: &str| attachment && field("kind").eq_ignore_ascii_case(name);
    if matches("image")
        || matches("input_image")
        || matches("image_url")
        || mime
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("image/"))
        || attached("image")
    {
        return (1, 0);
    }
    if matches("pdf")
        || matches("input_pdf")
        || mime.eq_ignore_ascii_case("application/pdf")
        || attached("pdf")
    {
        let number = |key: &str| {
            fields.get(key).and_then(|v| {
                v.as_i64()
                    .map(i128::from)
                    .or_else(|| v.as_u64().map(i128::from))
            })
        };
        let pages = number("page_count")
            .or_else(|| fields.get("pages")?.as_array().map(|a| a.len() as i128))
            .or_else(|| Some(number("page_end")? - number("page_start")? + 1))
            .unwrap_or(1)
            .clamp(1, i128::from(u64::MAX)) as u64;
        return (0, pages);
    }
    sum(fields.values())
}

/// True when `candidate` costs no more than `reserve` in every component the
/// estimator uses (message count, legacy characters, framed bytes, media).
/// Because the estimate is monotone in each component, any history that fits
/// with `reserve` in it also fits with `candidate` in its place.
pub fn cost_within(candidate: &[Value], reserve: &[Value]) -> Result<bool, ContextError> {
    let sum = |messages: &[Value]| {
        messages.iter().try_fold(Cost::default(), |sum, message| {
            Ok::<_, ContextError>(sum + Cost::message(message)?)
        })
    };
    let (a, b) = (sum(candidate)?, sum(reserve)?);
    Ok(a.count <= b.count
        && a.legacy_chars <= b.legacy_chars
        && a.bytes <= b.bytes
        && a.images <= b.images
        && a.pages <= b.pages)
}

pub fn estimate_context_tokens(messages: &[Value]) -> Result<ContextTokenEstimate, ContextError> {
    let cost = messages.iter().try_fold(Cost::default(), |sum, message| {
        Ok(sum + Cost::message(message)?)
    })?;
    Ok(cost.estimate())
}
