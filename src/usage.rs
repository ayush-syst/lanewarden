//! Counts tokens from the transcript the coding tool writes, and estimates the cost at list prices.
use crate::api::{Usage, text};
use crate::policy;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static PRICES: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("prices.json")).expect("prices.json is valid"));

/// `us.anthropic.claude-opus-4-6-20260101-v1:0[1m]` becomes `claude-opus-4-6`.
fn plain(model: &str) -> &str {
    static ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"((?:claude|gpt)-[a-z0-9.\-]+?)(?:-20\d{6}|-20\d\d-\d\d-\d\d)?(?:-v\d+(?::\d+)?)?(?:\[.*)?$").expect("valid pattern"));
    ID.captures(model).and_then(|c| c.get(1)).map_or(model, |m| m.as_str())
}

/// Cost in dollars, or `None` when we do not know this model's price.
fn cost(model: &str, input: f64, cached: f64, output: f64, prompt: f64) -> Option<f64> {
    let model = plain(model);
    let long = &PRICES["longPrompt"][model];
    let p = if long["over"].as_f64().is_some_and(|limit| prompt > limit) { &long["price"] } else { &PRICES["models"][model] };
    Some((input * p[0].as_f64()? + cached * p[1].as_f64()? + output * p[2].as_f64()?) / 1e6)
}

fn lines(path: &Path, needle: &'static str) -> impl Iterator<Item = Value> {
    let file = std::fs::File::open(path).ok().map(BufReader::new);
    // Transcripts can be large, so skip lines without the word we need before parsing them.
    file.into_iter().flat_map(|f| f.split(b'\n')).map_while(Result::ok).map(|l| String::from_utf8_lossy(&l).into_owned()).filter(move |l| l.contains(needle)).filter_map(|l| serde_json::from_str(&l).ok())
}

pub fn read(vendor: &str, transcript: &Path) -> Option<Usage> {
    let u = if vendor == "codex" { codex(transcript) } else { claude(transcript) };
    (u.tokens_in + u.tokens_out > 0).then_some(u)
}

fn claude(transcript: &Path) -> Usage {
    // Helpers started by the main agent write their own files next to it.
    let mut files = vec![PathBuf::from(transcript)];
    files.extend(std::fs::read_dir(transcript.with_extension("").join("subagents")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")));
    // One message is written once per block with the same id, so keep only the last copy.
    let mut messages: HashMap<String, Value> = HashMap::new();
    for v in files.iter().flat_map(|f| lines(f, "\"usage\"")) {
        let m = &v["message"];
        if m["usage"].is_object() && !text(m, "model").starts_with('<') {
            messages.insert(text(m, "id").to_string(), m.clone());
        }
    }
    let mut total = Usage { cost_usd: Some(0.0), ..Default::default() };
    for m in messages.values() {
        let u = &m["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let (fresh, read, written, out) = (n("input_tokens"), n("cache_read_input_tokens"), n("cache_creation_input_tokens"), n("output_tokens"));
        let hour = u["cache_creation"]["ephemeral_1h_input_tokens"].as_u64().unwrap_or(0).min(written);
        // Saving text for later costs 1.25 times the input price, or 2 times when it is kept for an hour.
        let billed = fresh as f64 + (written - hour) as f64 * 1.25 + hour as f64 * 2.0;
        total.tokens_in += fresh + read + written;
        total.tokens_cached += read;
        total.tokens_out += out;
        total.cost_usd = total.cost_usd.zip(cost(text(m, "model"), billed, read as f64, out as f64, (fresh + read + written) as f64)).map(|(a, b)| a + b);
    }
    total
}

fn codex(transcript: &Path) -> Usage {
    let model = lines(transcript, "\"model\"").filter_map(|v| v["payload"]["model"].as_str().map(String::from)).last().unwrap_or_default();
    let Some(last) = lines(transcript, "\"total_token_usage\"").filter(|v| v["payload"]["info"]["total_token_usage"].is_object()).last() else { return Usage::default() };
    let u = &last["payload"]["info"]["total_token_usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let (input, cached, out) = (n("input_tokens"), n("cached_input_tokens"), n("output_tokens"));
    Usage { tokens_in: input, tokens_cached: cached, tokens_out: out, cost_usd: cost(&model, input.saturating_sub(cached) as f64, cached as f64, out as f64, 0.0) }
}

/// How commands ended, by call id. Codex tells hooks the output but not the exit code.
pub fn codex_results(transcript: &Path) -> Vec<(String, bool)> {
    lines(transcript, "\"CommandExecution\"")
        .filter_map(|v| {
            let item = &v["payload"]["item"];
            let command = item["command"].as_array().and_then(|c| c.last()).and_then(Value::as_str).unwrap_or("");
            Some((text(item, "id").to_string(), outcome(command, item["exit_code"].as_i64())?))
        })
        .collect()
}

/// `Some(true)` only when we are sure. A pipe can hide a failed test.
pub fn outcome(command: &str, code: Option<i64>) -> Option<bool> {
    match code? {
        0 if policy::is_test(command) && !policy::result_is_certain(command) => None,
        n => Some(n == 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names() {
        for (a, b) in [("claude-opus-5-6[1m]", "claude-opus-5-6"), ("claude-haiku-4-5-20251001", "claude-haiku-4-5"), ("us.anthropic.claude-sonnet-4-5-20250929-v1:0", "claude-sonnet-4-5"), ("gpt-6.2-sol", "gpt-6.2-sol"), ("gpt-5.4-2026-03-05", "gpt-5.4")] {
            assert_eq!(plain(a), b);
        }
        assert_eq!(cost("mystery", 1.0, 0.0, 1.0, 0.0), None);
        assert_eq!(cost("claude-haiku-5-5", 1e6, 0.0, 0.0, 200_000.0), Some(0.5));
    }
}
