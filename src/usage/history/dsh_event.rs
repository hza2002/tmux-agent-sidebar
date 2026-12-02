//! Usage projected from native DSH v4 attempt settlements.
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::evidence::{CounterVector, Evidence};
use crate::usage::{DshMeta, Record, RecordId, Tokens, family_for, is_deepseek};

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
pub(super) const MISSING_USAGE: &str = "DSH attempt did not report usage";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Context {
    route: Option<Route>,
    turn: Option<u64>,
    step: Option<(u64, Phase)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Route {
    model: String,
    provider: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Open,
    AttemptSettled,
    RetryPending,
    MessageSettled,
}

fn label(value: &Value) -> Option<String> {
    let value = value.as_str()?;
    (!value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn route(value: &Value) -> Option<Route> {
    Some(Route {
        model: label(&value["model"])?,
        provider: label(&value["provider"]),
    })
}

pub(super) fn observe_inherited(event: &Value, context: &mut Context) {
    if event["type"] == "request/context" {
        context.route = route(&event["data"]);
    }
}

/// A skipped settlement has consumed the open attempt, even though its
/// metering payload is unavailable. Preserve independent request metadata and
/// let a later step reestablish a matching lifecycle.
pub(super) fn invalidate_payload(kind: &str, context: &mut Context) {
    match kind {
        "request/context" => context.route = None,
        "turn/start" | "turn/end" => {
            context.turn = None;
            context.step = None;
        }
        "step/start" | "step/end" | "llm/retry" | "llm/retry-started" => context.step = None,
        "assistant/message" | "assistant/attempt" => {
            if let Some((_, phase @ Phase::Open)) = &mut context.step {
                *phase = if kind == "assistant/message" {
                    Phase::MessageSettled
                } else {
                    Phase::AttemptSettled
                };
            }
        }
        _ => {}
    }
}

pub(super) fn parse_event(
    path: &Path,
    session: &str,
    event: &Value,
    context: &mut Context,
) -> Result<Option<Evidence>, String> {
    let Some(kind) = event["type"].as_str() else {
        return Err("DSH event has no type".into());
    };
    let data = &event["data"];
    let turn = data["turn"].as_u64();
    let step = data["step"].as_u64();
    match kind {
        "request/context" => context.route = route(data),
        "turn/start" => {
            context.turn = turn;
            context.step = None;
        }
        "turn/end" if turn.is_some() && turn == context.turn => {
            context.turn = None;
            context.step = None;
        }
        "step/start" if turn.is_some() && turn == context.turn => {
            context.step = step.map(|step| (step, Phase::Open));
        }
        "step/end" if turn == context.turn && step == context.step.map(|(step, _)| step) => {
            context.step = None;
        }
        "llm/retry" if turn == context.turn => {
            if let Some((open_step, phase)) = &mut context.step
                && Some(*open_step) == step
                && matches!(phase, Phase::Open | Phase::AttemptSettled)
            {
                *phase = Phase::RetryPending;
            }
        }
        "llm/retry-started" if turn == context.turn => {
            if let Some((open_step, Phase::RetryPending)) = context.step
                && Some(open_step) == step
            {
                context.step = Some((open_step, Phase::Open));
            }
        }
        "assistant/message" | "assistant/attempt" => {
            let Some((open_step, Phase::Open)) = context.step else {
                return Err("DSH settlement has no open attempt".into());
            };
            let Some(turn) =
                turn.filter(|turn| Some(*turn) == context.turn && step == Some(open_step))
            else {
                return Err("DSH settlement does not match its open attempt".into());
            };
            let (phase, route) = if kind == "assistant/message" {
                (Phase::MessageSettled, route(&data["message"]["source"]))
            } else {
                (Phase::AttemptSettled, context.route.clone())
            };
            context.step = Some((open_step, phase));
            if route
                .as_ref()
                .is_some_and(|route| !is_deepseek(&route.model))
            {
                return Ok(None);
            }
            return settlement(path, session, event, turn, open_step, route).map(Some);
        }
        _ => {}
    }
    Ok(None)
}

fn last_sample(data: &Value, is_message: bool) -> Option<&Value> {
    if is_message && let Some(usage) = data.get("usage").filter(|usage| !usage.is_null()) {
        return Some(usage);
    }
    let chunk = data["stream"]
        .as_array()?
        .iter()
        .rev()
        .find(|record| record["type"] == "chunk" && record["chunk"]["type"] == "usage")?;
    chunk["chunk"].get("usage")
}

fn counters(usage: &Value) -> Result<CounterVector, &'static str> {
    if !usage.is_object() {
        return Err("invalid DSH attempt usage");
    }
    let count = |name| {
        usage
            .get(name)
            .map(|value: &Value| {
                value
                    .as_u64()
                    .filter(|count| *count <= MAX_SAFE_INTEGER)
                    .ok_or("invalid DSH token counter")
            })
            .transpose()
    };
    Ok(CounterVector {
        input: count("inputTokens")?,
        cached: count("cacheReadTokens")?,
        cache_write: count("cacheWriteTokens")?,
        output: count("outputTokens")?,
        reasoning: count("reasoningTokens")?,
        total: count("totalTokens")?,
        ..CounterVector::default()
    })
}

fn normalize(usage: &CounterVector) -> Result<CounterVector, &'static str> {
    let mut normalized = usage.clone();
    let buckets = [usage.input, usage.cached, usage.cache_write, usage.output];
    let known = buckets.iter().flatten().sum::<u64>();
    if known > MAX_SAFE_INTEGER
        || usage
            .reasoning
            .zip(usage.output)
            .is_some_and(|(r, o)| r > o)
    {
        return Err("inconsistent DSH token counters");
    }
    let unknown = buckets.iter().filter(|bucket| bucket.is_none()).count();
    if let Some(total) = usage.total {
        let remaining = total
            .checked_sub(known)
            .ok_or("inconsistent DSH token total")?;
        let minimum_output = usage.output.map_or(usage.reasoning.unwrap_or(0), |_| 0);
        if remaining < minimum_output || (unknown == 0 && remaining != 0) {
            return Err("inconsistent DSH token total");
        }
        // An exact total determines one missing bucket. With several missing
        // buckets, the only unique solution is when all are at their lower
        // bounds. Reasoning is part of output.
        if unknown == 1 || remaining == minimum_output {
            normalized.input = usage.input.or(Some(remaining - minimum_output));
            normalized.cached = usage.cached.or(Some(remaining - minimum_output));
            normalized.cache_write = usage.cache_write.or(Some(remaining - minimum_output));
            normalized.output = usage.output.or(Some(remaining));
        }
    } else if unknown == 0 {
        normalized.total = Some(known);
    }
    Ok(normalized)
}

fn settlement(
    path: &Path,
    session: &str,
    event: &Value,
    turn: u64,
    step: u64,
    route: Option<Route>,
) -> Result<Evidence, String> {
    let seq = event["seq"].as_u64().ok_or("invalid DSH event sequence")?;
    let time = event["time"]
        .as_i64()
        .filter(|time| time.unsigned_abs() <= MAX_SAFE_INTEGER)
        .ok_or("invalid DSH event time")?;
    let kind = event["type"].as_str().ok_or("invalid DSH event type")?;
    let raw = last_sample(&event["data"], kind == "assistant/message")
        .ok_or(MISSING_USAGE)
        .and_then(counters);
    let normalized = raw.as_ref().map_err(|issue| *issue).and_then(normalize);
    let issue = match (&route, &normalized) {
        (None, _) => Some("DSH attempt has no recorded model"),
        (_, Err(issue)) => Some(*issue),
        _ => None,
    };
    let key = json!(["dsh", session, seq]).to_string();
    let model = route.as_ref().map(|route| &route.model);
    let provider = route.as_ref().and_then(|route| route.provider.as_ref());
    let canonical = json!({
        "source": "dsh",
        "session": session,
        "seq": seq,
        "time": time,
        "kind": kind,
        "turn": turn,
        "step": step,
        "model": model,
        "provider": provider,
        "usage": raw.as_ref().ok(),
        "issue": issue,
    });
    let record = route.map(|route| {
        let usage = normalized.unwrap_or_default();
        Record {
            codex: None,
            family: family_for(&route.model),
            ts: time.div_euclid(1000),
            tokens: Tokens {
                uncached: usage.input.unwrap_or(0),
                cached: usage.cached.unwrap_or(0),
                output: usage.output.unwrap_or(0),
            },
            id: RecordId::Dsh {
                identity: key.clone().into(),
            },
            dsh: Some(DshMeta {
                model: route.model,
                provider: route.provider,
                input: usage.input,
                cache_read: usage.cached,
                cache_write: usage.cache_write,
                output: usage.output,
                reasoning: usage.reasoning,
                total: usage.total,
            }),
        }
    });
    Ok(Evidence {
        key,
        canonical: canonical.to_string(),
        record,
        candidate: None,
        source: "dsh".into(),
        raw_ts: time.to_string(),
        session: Some(session.into()),
        message: None,
        request: None,
        turn: Some(turn.to_string()),
        response: None,
        related_response: None,
        related_key: None,
        source_path: path.to_string_lossy().into_owned(),
        offset: seq,
        kind: kind.into(),
        issue: issue.map(str::to_owned),
        preference: 0,
        sidechain: None,
        parent_session: None,
        fork_ts: None,
        weak: false,
        cumulative: raw.ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIME: u64 = 1_796_166_000_147;

    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"seq": seq, "type": kind, "time": TIME, "data": data})
    }

    fn fold(context: &mut Context, event: Value) -> Result<Option<Evidence>, String> {
        parse_event(
            Path::new("/fixtures/native-dsh"),
            "test-session",
            &event,
            context,
        )
    }

    fn start(context: &mut Context) {
        fold(context, event(0, "turn/start", json!({"turn": 1}))).unwrap();
        fold(
            context,
            event(1, "step/start", json!({"turn": 1, "step": 0})),
        )
        .unwrap();
    }

    #[test]
    fn records_retry_then_settled_message_once_with_their_request_models() {
        let mut context = Context::default();
        start(&mut context);
        fold(
            &mut context,
            event(
                2,
                "request/context",
                json!({
                    "provider": "deepseek-official",
                    "model": "deepseek-flash",
                    "systemPromptUpdate": "do not retain the prompt",
                }),
            ),
        )
        .unwrap();
        // Replay from a saved parser cursor opened before the attempt settled.
        context = serde_json::from_value(serde_json::to_value(&context).unwrap()).unwrap();
        let attempt = fold(
            &mut context,
            event(
                3,
                "assistant/attempt",
                json!({
                    "turn": 1, "step": 0,
                    "stream": [
                        {"type": "chunk", "chunk": {"type": "usage", "usage": {"inputTokens": 1}}},
                        {"type": "chunk", "chunk": {"type": "usage", "usage": {
                            "inputTokens": 100, "cacheReadTokens": 80, "outputTokens": 20,
                            "reasoningTokens": 5, "totalTokens": 200
                        }}},
                        {"type": "text-chunks", "texts": ["do not retain the stream"]},
                    ],
                }),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(attempt.key, r#"["dsh","test-session",3]"#);
        assert_eq!(attempt.offset, 3);
        assert_eq!(attempt.raw_ts, TIME.to_string());
        assert_eq!(attempt.cumulative.as_ref().unwrap().cache_write, None);
        assert!(!attempt.canonical.contains("do not retain"));
        let record = attempt.record.unwrap();
        assert_eq!(record.ts, (TIME / 1000) as i64);
        assert_eq!(
            record.tokens,
            Tokens {
                uncached: 100,
                cached: 80,
                output: 20
            }
        );
        let meta = record.dsh.unwrap();
        assert_eq!(meta.provider.as_deref(), Some("deepseek-official"));
        assert_eq!(meta.model, "deepseek-flash");
        assert_eq!(meta.cache_write, Some(0));
        assert_eq!(meta.reasoning, Some(5));

        for (seq, name) in [(4, "llm/retry"), (5, "llm/retry-started")] {
            fold(
                &mut context,
                event(seq, name, json!({"turn": 1, "step": 0})),
            )
            .unwrap();
        }
        let completion = event(
            6,
            "assistant/message",
            json!({
                "turn": 1, "step": 0,
                "message": {
                    "source": {"provider": "deepseek-account", "model": "deepseek-v4-pro"},
                    "content": [{"text": "do not retain the final text"}]
                },
                "usage": {"inputTokens": 9, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": 1},
                "stream": [{"type": "chunk", "chunk": {"type": "usage", "usage": {"inputTokens": 2}}}],
            }),
        );
        let complete = fold(&mut context, completion.clone()).unwrap().unwrap();
        assert!(!complete.canonical.contains("do not retain"));
        let complete = complete.record.unwrap();
        assert_eq!(complete.tokens.total(), 10);
        assert_eq!(complete.dsh.unwrap().model, "deepseek-v4-pro");
        assert!(fold(&mut context, completion).is_err());
    }

    #[test]
    fn inherited_context_supports_attribution_without_admitting_inherited_usage() {
        let mut context = Context::default();
        observe_inherited(
            &event(
                20,
                "request/context",
                json!({"model": "deepseek-future", "provider": "deepseek-official"}),
            ),
            &mut context,
        );
        observe_inherited(&event(21, "turn/start", json!({"turn": 1})), &mut context);
        assert!(context.turn.is_none());
        start(&mut context);
        let item = fold(
            &mut context,
            event(
                25,
                "assistant/attempt",
                json!({"turn": 1, "step": 0, "stream": []}),
            ),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            item.issue.as_deref(),
            Some("DSH attempt did not report usage")
        );
        let record = item.record.unwrap();
        assert!(record.family.is_none());
        assert_eq!(record.dsh.unwrap().input, None);
    }

    #[test]
    fn a_skipped_attempt_keeps_independent_request_context() {
        let mut context = Context::default();
        start(&mut context);
        fold(
            &mut context,
            event(
                2,
                "request/context",
                json!({"provider": "deepseek-official", "model": "deepseek-flash"}),
            ),
        )
        .unwrap();
        invalidate_payload("assistant/attempt", &mut context);
        for (seq, name) in [(4, "llm/retry"), (5, "llm/retry-started")] {
            fold(
                &mut context,
                event(seq, name, json!({"turn": 1, "step": 0})),
            )
            .unwrap();
        }
        let mut attempt = event(
            6,
            "assistant/attempt",
            json!({
                "turn": 1, "step": 0,
                "stream": [{"type": "chunk", "chunk": {"type": "usage", "usage": {
                    "inputTokens": 5, "outputTokens": 3, "totalTokens": 8
                }}}],
            }),
        );
        attempt["time"] = json!(-1);
        let record = fold(&mut context, attempt)
            .unwrap()
            .unwrap()
            .record
            .unwrap();
        assert_eq!(record.ts, -1);
        assert_eq!(record.dsh.unwrap().model, "deepseek-flash");
    }

    #[test]
    fn preserves_known_total_without_guessing_unspecified_cache_buckets() {
        let unknown =
            counters(&json!({"inputTokens": 100, "outputTokens": 40, "totalTokens": 150})).unwrap();
        let normalized = normalize(&unknown).unwrap();
        assert_eq!(normalized.cached, None);
        assert_eq!(normalized.cache_write, None);
        assert_eq!(normalized.total, Some(150));

        let written = counters(&json!({"inputTokens": 100, "outputTokens": 40, "cacheReadTokens": 2, "totalTokens": 150})).unwrap();
        assert_eq!(normalize(&written).unwrap().cache_write, Some(8));

        let inconsistent = counters(&json!({
            "inputTokens": 100, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": 40, "totalTokens": 900
        })).unwrap();
        assert!(normalize(&inconsistent).is_err());
        assert!(counters(&json!({"cacheWriteTokens": 1u64 << 53})).is_err());
        assert!(counters(&json!({"outputTokens": -1})).is_err());
    }

    #[test]
    fn infers_missing_input_or_output_only_when_arithmetic_is_exact() {
        let input_missing = counters(&json!({
            "outputTokens": 40, "cacheReadTokens": 2, "cacheWriteTokens": 8, "totalTokens": 150,
        }))
        .unwrap();
        assert_eq!(normalize(&input_missing).unwrap().input, Some(100));

        let output_missing = counters(&json!({
            "inputTokens": 100, "cacheReadTokens": 40, "cacheWriteTokens": 8, "totalTokens": 150,
            "reasoningTokens": 1,
        }))
        .unwrap();
        assert_eq!(normalize(&output_missing).unwrap().output, Some(2));
        assert!(
            normalize(&CounterVector {
                reasoning: Some(3),
                ..output_missing
            })
            .is_err()
        );

        let only_lower_bounds = counters(&json!({
            "inputTokens": 150, "totalTokens": 155, "reasoningTokens": 5,
        }))
        .unwrap();
        let inferred = normalize(&only_lower_bounds).unwrap();
        assert_eq!(
            (inferred.output, inferred.cached, inferred.cache_write),
            (Some(5), Some(0), Some(0))
        );

        let ambiguous = normalize(&CounterVector {
            total: Some(156),
            ..only_lower_bounds
        })
        .unwrap();
        assert_eq!(
            (ambiguous.output, ambiguous.cached, ambiguous.cache_write),
            (None, None, None)
        );
    }

    #[test]
    fn keeps_unassigned_samples_for_diagnostics_and_excludes_other_models() {
        let data = json!({
            "turn": 1, "step": 0,
            "stream": [{"type": "chunk", "chunk": {"type": "usage", "usage": {
                "inputTokens": 10, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": 20,
            }}}],
        });
        let mut missing = Context::default();
        start(&mut missing);
        let issue = fold(&mut missing, event(2, "assistant/attempt", data.clone()))
            .unwrap()
            .unwrap();
        assert!(issue.record.is_none());
        assert_eq!(issue.cumulative.unwrap().input, Some(10));

        let mut other = Context::default();
        start(&mut other);
        fold(
            &mut other,
            event(
                2,
                "request/context",
                json!({"model": "gpt", "provider": "openai"}),
            ),
        )
        .unwrap();
        assert!(
            fold(&mut other, event(3, "assistant/attempt", data))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn native_encoder_fixture_matches_public_turn_meter() {
        // These synthetic rows and the per-turn oracle come from DSH rc.5's
        // public physical encoder and deriveTurnTokenUsage. Neither DSH nor
        // Node is needed when replaying the checked-in fixture.
        let fixture = include_str!("../../../tests/fixtures/dsh-usage-v4.jsonl");
        let golden: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/dsh-usage-v4.oracle.json"
        ))
        .unwrap();
        let mut context = Context::default();
        let mut turns = [Vec::new(), Vec::new()];
        for line in fixture.lines().skip(1) {
            let event: Value = serde_json::from_str(line).unwrap();
            let evidence = fold(&mut context, event).unwrap();
            if let Some(evidence) = evidence {
                assert!(!evidence.canonical.contains("fixture response"));
                let turn = evidence.turn.unwrap().parse::<usize>().unwrap();
                turns[turn - 1].push(evidence.record.unwrap().dsh.unwrap());
            }
        }
        assert_eq!(turns[0].len(), 2);
        assert_eq!(turns[1].len(), 1);
        for (settlements, expected) in turns.iter().zip(golden["turns"].as_array().unwrap()) {
            let sum = |name: &str, field: fn(&DshMeta) -> Option<u64>| {
                let count: u64 = settlements.iter().map(|usage| field(usage).unwrap()).sum();
                assert_eq!(Some(count), expected[name].as_u64(), "{name}");
            };
            sum("uncachedInputTokens", |usage| usage.input);
            sum("cacheReadTokens", |usage| usage.cache_read);
            sum("cacheWriteTokens", |usage| usage.cache_write);
            sum("outputTokens", |usage| usage.output);
            sum("reasoningTokens", |usage| usage.reasoning);
            sum("totalTokens", |usage| usage.total);
        }
        assert_eq!(turns[0][0].provider.as_deref(), Some("deepseek-official"));
        let route = &golden["turns"][1]["routes"][0];
        assert_eq!(turns[1][0].provider.as_deref(), route["provider"].as_str());
        assert_eq!(Some(turns[1][0].model.as_str()), route["model"].as_str());
    }
}
