//! Engine-side timings from a Prometheus `/metrics` endpoint, matched to the
//! harness's per-request token counts, and the summaries built from them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// One series an engine names a counter with, and what its value is
/// multiplied by to give the counter's unit.
#[derive(Clone, Copy, Debug)]
struct Series {
    name: &'static str,
    scale: f64,
}

/// A series in the counter's own unit (seconds, tokens, requests).
const fn plain(name: &'static str) -> Series {
    Series { name, scale: 1.0 }
}

/// A series in milliseconds, for a counter in seconds.
const fn ms(name: &'static str) -> Series {
    Series { name, scale: 1e-3 }
}

/// The counters the runner reads, with the series names engines use for
/// them; the first a `/metrics` has is read.
///
/// Splash's `requests` (see [`EngineCounters`]) moves when the reply ends,
/// as the runner reads the counters then.
///
/// Splash names its own counters (`splash_*`). Two of them are kept only
/// for the match to check (see [`RequestRecord::with_engine`]):
/// `ttft_requests`, as Splash counts a first token as it is sent, and
/// `uncached_tokens`, the prompt tokens it prefilled, which it counts as
/// each chunk ends; a next request quick enough, after a quick tool, can
/// land in either. Its prompt, cache and HTTP latency counters are left
/// out, as they can land in the wrong reply's change unseen (see
/// `docs/COMPATIBILITY.md`).
const ENGINE_SERIES: &[(&str, &[Series])] = &[
    (
        "requests",
        &[
            plain("time_to_first_token_seconds_count"),
            plain("splash_requests_completed_total"),
        ],
    ),
    ("ttft_requests", &[plain("splash_http_ttft_seconds_count")]),
    (
        "ttft_s",
        &[
            plain("time_to_first_token_seconds_sum"),
            plain("splash_http_ttft_seconds_sum"),
        ],
    ),
    (
        "decode_s",
        &[
            plain("request_decode_seconds_sum"),
            plain("request_decode_time_seconds_sum"),
            ms("splash_decode_wall_milliseconds_total"),
        ],
    ),
    (
        "prefill_s",
        &[
            plain("request_prefill_time_seconds_sum"),
            ms("splash_prefill_wall_milliseconds_total"),
        ],
    ),
    (
        "latency_s",
        &[
            plain("request_latency_seconds_sum"),
            plain("e2e_request_latency_seconds_sum"),
        ],
    ),
    ("prompt_tokens", &[plain("prompt_tokens_total")]),
    (
        "uncached_tokens",
        &[plain("splash_prefill_input_tokens_total")],
    ),
    (
        "cached_tokens",
        &[
            plain("prompt_tokens_cached_total"),
            plain("prefix_cache_tokens_total"),
        ],
    ),
    (
        "output_tokens",
        &[
            plain("generation_tokens_total"),
            plain("splash_decode_output_tokens_total"),
        ],
    ),
    (
        "drafted",
        &[
            plain("mtp_drafted_total"),
            plain("spec_decode_num_draft_tokens_total"),
            plain("splash_drafted_tokens_total"),
        ],
    ),
    (
        "accepted",
        &[
            plain("mtp_accepted_total"),
            plain("spec_decode_num_accepted_tokens_total"),
            plain("splash_accepted_draft_tokens_total"),
        ],
    ),
];

/// Engine counters, cumulative at one moment or the change between two
/// readings (only known keys). For a matched reply `requests` changed by
/// one: first tokens served, or for Splash requests completed.
pub type EngineCounters = BTreeMap<String, f64>;

static SAMPLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[\w]+:)?(\w+?)(?:\{[^}]*\})?\s+([\d.eE+-]+)$").expect("static regex")
});

/// Parses a Prometheus text exposition, summing labelled series by name, and
/// keeps the runner's counters. `None` when no request counter is present.
pub fn parse_prometheus(text: &str) -> Option<EngineCounters> {
    let mut values: BTreeMap<&str, f64> = BTreeMap::new();
    for line in text.lines() {
        if let Some(caps) = SAMPLE.captures(line)
            && let Ok(v) = caps[2].parse::<f64>()
        {
            let name = caps.get(1).map_or("", |m| m.as_str());
            *values.entry(name).or_insert(0.0) += v;
        }
    }
    let mut out = EngineCounters::new();
    for (key, series) in ENGINE_SERIES {
        if let Some(value) = series
            .iter()
            .find_map(|s| values.get(s.name).map(|v| v * s.scale))
        {
            out.insert((*key).to_owned(), value);
        }
    }
    out.contains_key("requests").then_some(out)
}

/// `now - before` per counter (missing before counts as 0), rounded to microseconds.
pub fn delta(now: &EngineCounters, before: &EngineCounters) -> EngineCounters {
    now.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                ((v - before.get(k).copied().unwrap_or(0.0)) * 1e6).round() / 1e6,
            )
        })
        .collect()
}

/// One model response, with the harness's counts and the engine's deltas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestRecord {
    pub session: String,
    pub sequence: u32,
    pub stop_reason: Option<String>,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    /// The part of `output_tokens` spent reasoning, when the harness reports it.
    #[serde(default)]
    pub reasoning_tokens: u64,
    pub client_first_token_s: Option<f64>,
    pub client_total_s: Option<f64>,
    /// The change in the engine's counters over this reply (see
    /// [`EngineCounters`]).
    pub engine: Option<EngineCounters>,
    /// Exactly one engine request finished and its counts agree with the harness's.
    pub engine_matched: bool,
    /// The engine's own `timings` for this request, when its response
    /// carried them (prefill and decode time, speculative drafts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<crate::session::ServerTimings>,
    /// The sampling and limits the request asked for, as the engine proxy
    /// forwarded it; a missing field is the engine's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<crate::session::RequestSettings>,
    /// The endpoint that served the session, when not the engine (ADR
    /// 0049). Such a record has no engine counters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

impl RequestRecord {
    /// Decides `engine_matched` from the deltas: one request ended with the
    /// harness's output tokens; and, each only where the engine reports
    /// it, the harness's prompt tokens, its uncached ones (prompt less
    /// cached) and one first token. At least one of the two prompt counts
    /// must be reported (see `ENGINE_SERIES`): Sushi and mlx-serve report
    /// the prompt tokens, Splash the uncached ones and its first tokens.
    #[must_use]
    pub fn with_engine(mut self, engine: Option<EngineCounters>) -> Self {
        let get = |e: &EngineCounters, k: &str| e.get(k).copied();
        #[expect(
            clippy::cast_precision_loss,
            reason = "Prometheus counters hold whole token counts, exact in f64"
        )]
        let matched = engine.as_ref().is_some_and(|e| {
            let agrees = |k: &str, want: f64| {
                let got = get(e, k);
                got.is_none() || got == Some(want)
            };
            get(e, "requests") == Some(1.0)
                && (e.contains_key("prompt_tokens") || e.contains_key("uncached_tokens"))
                && agrees("ttft_requests", 1.0)
                && agrees("prompt_tokens", self.prompt_tokens as f64)
                && agrees(
                    "uncached_tokens",
                    self.prompt_tokens.saturating_sub(self.cached_tokens) as f64,
                )
                && get(e, "output_tokens") == Some(self.output_tokens as f64)
        });
        self.engine = engine;
        self.engine_matched = matched;
        self
    }
}

/// Medians of engine-matched requests and the output-weighted decode rate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineSummary {
    pub requests: usize,
    pub engine_matched: usize,
    pub ttft_median_s: Option<f64>,
    pub decode_tps_median: Option<f64>,
    pub decode_tps_weighted: Option<f64>,
    pub ttft_s_total: f64,
    pub decode_s_total: f64,
    /// Draft tokens proposed and accepted, summed over the requests whose
    /// response reported them.
    #[serde(default)]
    pub drafted: u64,
    #[serde(default)]
    pub draft_accepted: u64,
    #[serde(default)]
    pub draft_acceptance: Option<f64>,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.retain(|v| v.is_finite());
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n == 0 {
        return None;
    }
    let m = if n % 2 == 1 {
        values[n / 2]
    } else {
        f64::midpoint(values[n / 2 - 1], values[n / 2])
    };
    Some((m * 1000.0).round() / 1000.0)
}

/// The engine's requests among `requests`: another endpoint's (ADR 0049)
/// say nothing of the engine.
fn engine_requests(requests: &[RequestRecord]) -> Vec<&RequestRecord> {
    requests.iter().filter(|r| r.endpoint.is_none()).collect()
}

/// The engine's requests, summed up; `None` without any, and medians
/// `None` without matched requests.
pub fn engine_summary(requests: &[RequestRecord]) -> Option<EngineSummary> {
    let requests = engine_requests(requests);
    if requests.is_empty() {
        return None;
    }
    let matched: Vec<&EngineCounters> = requests
        .iter()
        .filter(|r| r.engine_matched)
        .filter_map(|r| r.engine.as_ref())
        .collect();
    let get = |e: &EngineCounters, k: &str| e.get(k).copied().unwrap_or(0.0);
    let decode_s: f64 = matched.iter().map(|e| get(e, "decode_s")).sum();
    let output: f64 = matched.iter().map(|e| get(e, "output_tokens")).sum();
    let drafts: Vec<(u64, u64)> = requests
        .iter()
        .filter_map(|r| r.server.and_then(|s| s.drafted.zip(s.accepted)))
        .collect();
    let drafted: u64 = drafts.iter().map(|(d, _)| d).sum();
    let draft_accepted: u64 = drafts.iter().map(|(_, a)| a).sum();
    #[expect(
        clippy::cast_precision_loss,
        reason = "token counts stay far below 2^53; the ratio is rounded to three places"
    )]
    let draft_acceptance =
        (drafted > 0).then(|| (draft_accepted as f64 / drafted as f64 * 1000.0).round() / 1000.0);
    Some(EngineSummary {
        requests: requests.len(),
        engine_matched: matched.len(),
        ttft_median_s: median(matched.iter().map(|e| get(e, "ttft_s")).collect()),
        decode_tps_median: median(
            matched
                .iter()
                .filter(|e| get(e, "decode_s") > 0.0)
                .map(|e| get(e, "output_tokens") / get(e, "decode_s"))
                .collect(),
        ),
        decode_tps_weighted: (decode_s > 0.0).then(|| (output / decode_s * 100.0).round() / 100.0),
        ttft_s_total: (matched.iter().map(|e| get(e, "ttft_s")).sum::<f64>() * 1000.0).round()
            / 1000.0,
        decode_s_total: (decode_s * 1000.0).round() / 1000.0,
        drafted,
        draft_accepted,
        draft_acceptance,
    })
}

/// The percentage of the engine's prompt tokens read from its cache;
/// `None` without engine requests.
pub fn prompt_cache_percent(requests: &[RequestRecord]) -> Option<f64> {
    let requests = engine_requests(requests);
    if requests.is_empty() {
        return None;
    }
    let prompt: u64 = requests.iter().map(|r| r.prompt_tokens).sum();
    let cached: u64 = requests.iter().map(|r| r.cached_tokens).sum();
    #[expect(
        clippy::cast_precision_loss,
        reason = "token counts stay far below 2^53; the share is rounded to one place"
    )]
    let share = cached as f64 / prompt.max(1) as f64 * 100.0;
    Some((share * 10.0).round() / 10.0)
}

/// The `Engine:` line of `status`, with the share of prompt tokens read
/// from the cache; `None` when the engine does not report it, which is
/// not 0 %.
pub fn engine_line(requests: &[RequestRecord], cache_percent: Option<f64>) -> String {
    let Some(e) = engine_summary(requests) else {
        return "Engine: no requests recorded".to_owned();
    };
    let cache = cache_percent.map_or_else(|| "not reported".to_owned(), |c| format!("{c:.1}%"));
    let mut line = format!(
        "Engine: {} requests ({} with engine timings), prompt cache {cache}",
        e.requests, e.engine_matched
    );
    if e.engine_matched > 0 {
        let _ = write!(
            line,
            ", TTFT median {} s, decode {} tok/s (output-weighted)",
            fmt(e.ttft_median_s),
            fmt(e.decode_tps_weighted)
        );
    }
    if let Some(rate) = e.draft_acceptance {
        let _ = write!(
            line,
            ", drafts {:.1}% accepted ({} of {})",
            rate * 100.0,
            e.draft_accepted,
            e.drafted
        );
    }
    line
}

fn fmt(v: Option<f64>) -> String {
    v.map_or_else(|| "null".to_owned(), |v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const METRICS: &str = "# HELP x\ntime_to_first_token_seconds_count 3\ntime_to_first_token_seconds_sum 1.5\nrequest_decode_seconds_sum{model=\"a\"} 2.0\nrequest_decode_seconds_sum{model=\"b\"} 1.0\nprompt_tokens_total 1000\ngeneration_tokens_total 90\nvllm:prefix_cache_tokens_total 400\nunrelated 7\n";

    #[test]
    fn parses_known_series_and_sums_labels() {
        let c = parse_prometheus(METRICS).unwrap();
        assert_eq!(c["requests"], 3.0);
        assert_eq!(c["decode_s"], 3.0);
        assert_eq!(c["cached_tokens"], 400.0);
        assert!(!c.contains_key("drafted"));
        assert_eq!(parse_prometheus("prompt_tokens_total 5\n"), None);
    }

    /// Splash 1.7.6's `/metrics`, read when a reply ended and when the next
    /// one ended (Qwen4 on the raycaster brief, 2026-12-04). The request
    /// after it had already started, so Splash's start-counted prompt
    /// tokens (89405) are two requests' (43545 and 45860).
    const SPLASH_BEFORE: &str = include_str!("../testdata/splash-1.7.6-metrics-before.txt");
    const SPLASH_AFTER: &str = include_str!("../testdata/splash-1.7.6-metrics-after.txt");

    /// The change in Splash's counters over the recorded reply.
    fn splash_change() -> EngineCounters {
        delta(
            &parse_prometheus(SPLASH_AFTER).unwrap(),
            &parse_prometheus(SPLASH_BEFORE).unwrap(),
        )
    }

    /// A reply of `prompt` tokens, `cached` of them from the cache, and
    /// `output` tokens, with no engine counters yet.
    fn reply(prompt: u64, cached: u64, output: u64) -> RequestRecord {
        RequestRecord {
            session: "s".into(),
            sequence: 1,
            stop_reason: None,
            prompt_tokens: prompt,
            cached_tokens: cached,
            output_tokens: output,
            reasoning_tokens: 0,
            client_first_token_s: None,
            client_total_s: None,
            engine: None,
            engine_matched: false,
            server: None,
            sent: None,
            endpoint: None,
        }
    }

    #[test]
    fn splash_counters_give_one_reply_its_engine_timings() {
        let d = splash_change();
        assert_eq!(
            d.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "accepted",
                "decode_s",
                "drafted",
                "output_tokens",
                "prefill_s",
                "requests",
                "ttft_requests",
                "ttft_s",
                "uncached_tokens"
            ],
            "Splash's other series are not read (see ENGINE_SERIES and SPLASH_BEFORE)"
        );
        assert_eq!(d["requests"], 1.0);
        assert_eq!(d["ttft_requests"], 1.0);
        assert_eq!(
            d["uncached_tokens"], 4921.0,
            "43545 prompt less 38624 cached"
        );
        assert_eq!(d["output_tokens"], 1571.0);
        // Each is after minus before in the fixtures, so the times in
        // milliseconds become seconds: 225223.269 - 222617.9853 ms of
        // prefill, 1976979.606 - 1962156.848 ms of decode.
        assert_eq!(d["ttft_s"], 2.625049);
        assert_eq!(d["prefill_s"], 2.605284);
        assert_eq!(d["decode_s"], 14.822758);
        assert_eq!((d["drafted"], d["accepted"]), (3337.0, 1047.0));
    }

    #[test]
    fn the_recorded_splash_reply_matches_its_harness_counts() {
        let d = splash_change();
        assert!(
            reply(43545, 38624, 1571)
                .with_engine(Some(d.clone()))
                .engine_matched
        );
        assert!(
            !reply(43545, 38624, 1570)
                .with_engine(Some(d))
                .engine_matched
        );
    }

    /// The change in `METRICS` over one request of 250 prompt and 30
    /// output tokens.
    fn one_request_change() -> EngineCounters {
        let now = parse_prometheus(
            &METRICS
                .replace("_count 3", "_count 4")
                .replace("prompt_tokens_total 1000", "prompt_tokens_total 1250")
                .replace("generation_tokens_total 90", "generation_tokens_total 120")
                .replace("_sum 1.5", "_sum 1.9"),
        )
        .unwrap();
        delta(&now, &parse_prometheus(METRICS).unwrap())
    }

    #[test]
    fn deltas_subtract_counters() {
        let d = one_request_change();
        assert_eq!(d["requests"], 1.0);
        assert_eq!(d["prompt_tokens"], 250.0);
        assert_eq!(d["ttft_s"], 0.4);
    }

    #[test]
    fn a_change_of_one_request_matches_only_its_reply() {
        let d = one_request_change();
        assert!(
            reply(250, 0, 30)
                .with_engine(Some(d.clone()))
                .engine_matched
        );
        assert!(
            !reply(250, 0, 31)
                .with_engine(Some(d.clone()))
                .engine_matched
        );
        assert!(!reply(251, 0, 30).with_engine(Some(d)).engine_matched);
    }

    /// A reply of `prompt` tokens, `cached` of them from the cache, and 30
    /// output tokens, with a change of one request that agrees with it on
    /// every counter the match compares.
    fn agreeing_reply(prompt: u64, cached: u64) -> (RequestRecord, EngineCounters) {
        let record = reply(prompt, cached, 30);
        #[expect(
            clippy::cast_precision_loss,
            reason = "test token counts are small whole numbers"
        )]
        let change = BTreeMap::from([
            ("requests".to_owned(), 1.0),
            ("ttft_requests".to_owned(), 1.0),
            ("prompt_tokens".to_owned(), prompt as f64),
            ("uncached_tokens".to_owned(), (prompt - cached) as f64),
            ("output_tokens".to_owned(), 30.0),
        ]);
        (record, change)
    }

    /// What is said of the engine counts its own requests alone: another
    /// endpoint's (ADR 0049) never reached it.
    #[test]
    fn another_endpoint_s_requests_say_nothing_of_the_engine() {
        let cloud = RequestRecord {
            endpoint: Some("cloud".to_owned()),
            ..reply(1000, 900, 10)
        };
        assert_eq!(engine_summary(std::slice::from_ref(&cloud)), None);
        assert_eq!(prompt_cache_percent(std::slice::from_ref(&cloud)), None);
        let both = [reply(100, 0, 10), cloud];
        assert_eq!(engine_summary(&both).map(|s| s.requests), Some(1));
        assert_eq!(prompt_cache_percent(&both), Some(0.0));
    }

    #[test]
    fn a_change_that_agrees_on_every_counter_matches() {
        let (record, change) = agreeing_reply(250, 200);
        assert!(record.with_engine(Some(change)).engine_matched);
    }

    #[test]
    fn a_counter_the_engine_reports_must_agree() {
        for (key, value) in [
            ("prompt_tokens", 249.0),
            ("uncached_tokens", 51.0),
            ("ttft_requests", 2.0),
        ] {
            let (record, mut change) = agreeing_reply(250, 200);
            change.insert(key.to_owned(), value);
            assert!(!record.with_engine(Some(change)).engine_matched, "{key}");
        }
    }

    #[test]
    fn a_counter_the_engine_does_not_report_is_not_compared() {
        // The change has 250 prompt tokens and 50 uncached; with its prompt
        // and first-token counts unreported, a reply of 1250 (1200 cached)
        // still matches.
        let (_, mut change) = agreeing_reply(250, 200);
        change.remove("prompt_tokens");
        change.remove("ttft_requests");
        assert!(
            reply(1250, 1200, 30)
                .with_engine(Some(change))
                .engine_matched,
            "unreported prompt_tokens and ttft_requests must not be compared"
        );
    }

    #[test]
    fn a_change_with_no_prompt_count_does_not_match() {
        let (record, mut change) = agreeing_reply(250, 200);
        change.remove("prompt_tokens");
        change.remove("uncached_tokens");
        assert!(
            !record.with_engine(Some(change)).engine_matched,
            "one of the prompt counts must be compared"
        );
    }

    #[test]
    fn drafts_are_summed_from_the_server_timings() {
        let mk = |server: Option<crate::session::ServerTimings>| RequestRecord {
            server,
            ..reply(10, 5, 1)
        };
        let drafts = |d, a| {
            Some(crate::session::ServerTimings {
                drafted: Some(d),
                accepted: Some(a),
                ..Default::default()
            })
        };
        let requests = vec![
            mk(drafts(60, 45)),
            mk(None),
            mk(drafts(40, 21)),
            mk(Some(crate::session::ServerTimings {
                prompt_ms: Some(1.0),
                ..Default::default()
            })),
        ];
        let s = engine_summary(&requests).unwrap();
        assert_eq!(
            (s.drafted, s.draft_accepted, s.draft_acceptance),
            (100, 66, Some(0.66))
        );
        assert!(
            engine_line(&requests, prompt_cache_percent(&requests))
                .ends_with(", drafts 66.0% accepted (66 of 100)"),
            "{}",
            engine_line(&requests, prompt_cache_percent(&requests))
        );
        let none = engine_summary(&[mk(None)]).unwrap();
        assert_eq!((none.drafted, none.draft_acceptance), (0, None));
        assert!(!engine_line(&[mk(None)], None).contains("drafts"));
        let old: EngineSummary = serde_json::from_value(serde_json::json!({"requests": 1, "engine_matched": 0, "ttft_median_s": null, "decode_tps_median": null, "decode_tps_weighted": null, "ttft_s_total": 0.0, "decode_s_total": 0.0})).unwrap();
        assert_eq!(
            old.drafted, 0,
            "summaries written before drafts existed still load"
        );
    }

    #[test]
    fn summary_uses_only_matched_requests() {
        let mk = |ttft: f64, decode: f64, out: f64, matched: bool| RequestRecord {
            engine: Some(BTreeMap::from([
                ("ttft_s".to_owned(), ttft),
                ("decode_s".to_owned(), decode),
                ("output_tokens".to_owned(), out),
            ])),
            engine_matched: matched,
            ..reply(1, 1, 1)
        };
        let requests = vec![
            mk(0.5, 1.0, 50.0, true),
            mk(1.5, 2.0, 50.0, true),
            mk(9.0, 9.0, 9.0, false),
            mk(1.0, 3.0, 30.0, true),
        ];
        let s = engine_summary(&requests).unwrap();
        assert_eq!((s.requests, s.engine_matched), (4, 3));
        assert_eq!(s.ttft_median_s, Some(1.0));
        assert_eq!(s.decode_tps_median, Some(25.0));
        assert_eq!(s.decode_tps_weighted, Some(21.67));
        assert_eq!(s.ttft_s_total, 3.0);
        assert_eq!(engine_summary(&[]), None);
        assert_eq!(engine_line(&[], None), "Engine: no requests recorded");
        assert!(engine_line(&requests, prompt_cache_percent(&requests)).starts_with("Engine: 4 requests (3 with engine timings), prompt cache 100.0%, TTFT median 1 s, decode 21.67 tok/s"));
        let unmatched = vec![mk(1.0, 1.0, 1.0, false)];
        assert_eq!(engine_summary(&unmatched).unwrap().ttft_median_s, None);
    }

    #[test]
    fn a_cache_that_is_not_reported_is_not_printed_as_zero() {
        let mk = |prompt, cached| reply(prompt, cached, 1);
        assert_eq!(prompt_cache_percent(&[]), None);
        let requests = vec![mk(1, 0), mk(2, 2)];
        assert_eq!(prompt_cache_percent(&requests), Some(66.7));
        assert!(engine_line(&requests, Some(0.0)).contains("prompt cache 0.0%"));
        assert!(engine_line(&requests, None).contains("prompt cache not reported"));
    }
}
