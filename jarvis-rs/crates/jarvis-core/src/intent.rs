//! Tier-1 semantic intent matcher.
//!
//! Embeds each exemplar phrase in `intents.json` once (fastembed /
//! all-MiniLM-L6-v2, CPU), then matches a transcript by cosine similarity.
//! This is the middle tier between the regex fast-plan (~1 ms) and the
//! Ollama LLM fallback — it understands *rephrasings* ("got the time?",
//! "fire up spotify") without an LLM on the hot path.
//!
//! Confidence gate: `JARVIS_INTENT_MIN` (default 0.58) — below it we defer
//! to the LLM/smart fallback. Disable entirely with `JARVIS_INTENT=0`.

use crate::op::{Op, OpData};
use fastembed::{EmbeddingModel, TextEmbedding, TextInitOptions};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Intent {
    id: String,
    #[serde(default)]
    examples: Vec<String>,
}

struct Engine {
    embedder: std::sync::Mutex<TextEmbedding>,
    /// L2-normalized exemplar vectors.
    vecs: Vec<Vec<f32>>,
    /// vecs[i] belongs to intents[owners[i]].
    owners: Vec<usize>,
    intents: Vec<Intent>,
    /// Prompt prefix the model expects on queries (BGE/E5 are asymmetric
    /// retrieval models — queries and passages embed differently).
    query_prefix: &'static str,
    passage_prefix: &'static str,
}

static ENGINE: OnceLock<Option<Engine>> = OnceLock::new();

fn cache_dir() -> PathBuf {
    if let Ok(d) = std::env::var("JARVIS_MODELS") {
        return PathBuf::from(d).join("fastembed");
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            for cand in [
                d.join("models"),
                d.join("..").join("models"),
                d.join("..").join("..").join("models"),
            ] {
                if cand.is_dir() {
                    return cand.join("fastembed");
                }
            }
        }
    }
    PathBuf::from("models").join("fastembed")
}

fn engine() -> Option<&'static Engine> {
    ENGINE
        .get_or_init(|| {
            let intents: Vec<Intent> =
                serde_json::from_str(include_str!("../intents.json")).ok()?;
            let mut texts = Vec::new();
            let mut owners = Vec::new();
            for (i, it) in intents.iter().enumerate() {
                for ex in &it.examples {
                    texts.push(ex.clone());
                    owners.push(i);
                }
            }
            if texts.is_empty() {
                return None;
            }
            // Embedding model: google/embeddinggemma-300m by default —
            // strongest quality-per-MB for short voice commands on CPU.
            // JARVIS_EMBED_MODEL=gemma|minilm|bge|e5 overrides.
            let (model, query_prefix, passage_prefix) = match std::env::var("JARVIS_EMBED_MODEL")
                .unwrap_or_else(|_| "gemma".into())
                .to_lowercase()
                .as_str()
            {
                "minilm" | "allminilm" => (EmbeddingModel::AllMiniLML6V2, "", ""),
                "bge" | "bgesmall" | "bge-small" => (
                    EmbeddingModel::BGESmallENV15,
                    "Represent this sentence for searching relevant passages: ",
                    "",
                ),
                "e5" | "multilingual" | "multilinguale5small" => {
                    (EmbeddingModel::MultilingualE5Small, "query: ", "passage: ")
                }
                _ => (EmbeddingModel::EmbeddingGemma300MQ4, "", ""),
            };
            let texts: Vec<String> = texts
                .iter()
                .map(|t| format!("{passage_prefix}{t}"))
                .collect();
            let mut embedder = TextEmbedding::try_new(
                TextInitOptions::new(model)
                    .with_cache_dir(cache_dir())
                    .with_intra_threads(4)
                    .with_show_download_progress(false),
            )
            .map_err(|e| eprintln!("[intent] embedder init failed: {e}"))
            .ok()?;
            let raw = embedder
                .embed(texts, None)
                .map_err(|e| eprintln!("[intent] exemplar embed failed: {e}"))
                .ok()?;
            let vecs: Vec<Vec<f32>> = raw.iter().map(|v| normalize(v)).collect();
            Some(Engine {
                embedder: std::sync::Mutex::new(embedder),
                vecs,
                owners,
                intents,
                query_prefix,
                passage_prefix,
            })
        })
        .as_ref()
}

pub(crate) fn normalize(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 {
        return v.to_vec();
    }
    v.iter().map(|x| x / n).collect()
}

pub(crate) fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Pre-load the embedder + exemplar vectors in the background so the first
/// real command doesn't pay model-init cost. Call once at startup.
pub fn warmup() {
    std::thread::spawn(|| {
        let _ = engine();
    });
}

/// Best (intent_id, score) for a transcript. Returns None when the engine
/// is unavailable, disabled, or below threshold.
pub fn match_intent(raw: &str) -> Option<(String, f64)> {
    if std::env::var("JARVIS_INTENT")
        .map(|v| v == "0")
        .unwrap_or(false)
    {
        return None;
    }
    let eng = engine()?;
    let t = crate::plan::normalize(raw);
    if t.is_empty() {
        return None;
    }
    let qtext = format!("{}{}", eng.query_prefix, t);
    let q = eng
        .embedder
        .lock()
        .ok()?
        .embed([qtext.as_str()], None)
        .ok()?
        .into_iter()
        .next()?;
    let q = normalize(&q);
    let mut best: Option<(usize, f32)> = None;
    for (i, v) in eng.vecs.iter().enumerate() {
        let s = cosine(&q, v);
        if best.map(|(_, bs)| s > bs).unwrap_or(true) {
            best = Some((i, s));
        }
    }
    let (idx, score) = best?;
    let min: f32 = std::env::var("JARVIS_INTENT_MIN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.58);
    if score < min {
        eprintln!(
            "[intent] best={} score={score:.3} < {min}",
            eng.intents[eng.owners[idx]].id
        );
        return None;
    }
    let id = eng.intents[eng.owners[idx]].id.clone();
    Some((id, score as f64))
}

/// True once the embedder engine has been initialized — lets callers skip
/// work that would otherwise pay the (expensive) cold model load.
pub(crate) fn embedder_ready() -> bool {
    ENGINE.get().is_some_and(|e| e.is_some())
}

/// Embed one text with the shared engine (L2-normalized). `for_query` picks
/// the query-side prefix for asymmetric models; stored-side texts (reflex
/// phrases, exemplars) use the passage prefix. Returns None when disabled
/// or the engine is unavailable.
pub(crate) fn embed_text(text: &str, for_query: bool) -> Option<Vec<f32>> {
    if std::env::var("JARVIS_INTENT")
        .map(|v| v == "0")
        .unwrap_or(false)
    {
        return None;
    }
    let eng = engine()?;
    let prefix = if for_query {
        eng.query_prefix
    } else {
        eng.passage_prefix
    };
    let t = crate::plan::normalize(text);
    if t.is_empty() {
        return None;
    }
    let qtext = format!("{prefix}{t}");
    let v = eng
        .embedder
        .lock()
        .ok()?
        .embed([qtext.as_str()], None)
        .ok()?
        .into_iter()
        .next()?;
    Some(normalize(&v))
}

fn op_with(id: &str, data: OpData, raw: &str, confidence: f64) -> Option<Op> {
    let mut o = Op::pc(data);
    o.raw = raw.to_string();
    o.confidence = confidence;
    o.data.insert("operation".into(), id.into());
    Some(o)
}

fn simple_op(operation: &str, raw: &str, score: f64) -> Op {
    let mut d = OpData::new();
    d.insert("operation".into(), operation.into());
    d.insert("safety_level".into(), "safe".into());
    let mut o = Op::pc(d);
    o.raw = raw.to_string();
    o.confidence = 0.9 * score;
    o
}

/// Build an executable Op from a matched intent id + transcript.
pub fn build_op(id: &str, raw: &str, score: f64) -> Option<Op> {
    let t = crate::plan::normalize(raw);
    match id {
        // ── parameterized intents ──
        "launch_app" => build_launch_app(&t, raw, score),
        "open_url" => build_open_url(&t, raw, score),
        "search_web" => build_search(&t, raw, score, None),
        "hex_meetings_search" => build_meetings_search(&t, raw, score),
        "hex_dictation_start" => dictation_op("start", raw, score),
        "hex_dictation_stop" => dictation_op("stop", raw, score),
        "hex_meetings" => {
            let mut d = OpData::new();
            d.insert("operation".into(), "hex_meetings".into());
            d.insert("query".into(), "".into());
            d.insert("limit".into(), 5.into());
            op_with("hex_meetings", d, raw, score)
        }
        "press_enter" => key_op("enter", raw, score),
        "press_escape" => key_op("escape", raw, score),
        "type_text" => build_trailing(
            "type",
            "text",
            &t,
            raw,
            score,
            r"(?i)^(?:type|write|dictate|spell(?:\s+out)?)\s+(.+)$",
            "",
        ),
        "open_file_arg" => build_trailing(
            "open_file",
            "path",
            &t,
            raw,
            score,
            r"(?i)^(?:open|launch|pull\s+up|show|bring\s+up|view)\s+(?:the\s+|my\s+|a\s+|an\s+|that\s+)?(.+?)(?:\s+(?:file|document|folder|please))?$",
            "safe",
        ),
        "find_file_arg" => build_trailing(
            "find_file",
            "query",
            &t,
            raw,
            score,
            r"(?i)^(?:find|locate|where\s+is|look\s+for|search\s+for)\s+(?:my\s+|the\s+)?(.+?)(?:\s+(?:file|document|folder|please))?$",
            "safe",
        ),
        "delete_arg" => build_trailing(
            "delete",
            "path",
            &t,
            raw,
            score,
            r"(?i)^(?:delete|erase|remove|get\s+rid\s+of)\s+(?:the\s+|my\s+|that\s+)?(.+?)(?:\s+(?:file|document|please))?$",
            "confirm",
        ),
        "kill_arg" => build_trailing(
            "kill",
            "process",
            &t,
            raw,
            score,
            r"(?i)^(?:kill|end|terminate|stop)\s+(?:the\s+|my\s+)?(.+?)(?:\s+(?:process|app|please))?$",
            "confirm",
        ),
        "close_app_arg" => build_close_app(&t, raw, score),
        "wait_seconds" => build_wait(&t, raw, score),
        "new_window" => {
            let mut d = OpData::new();
            d.insert("operation".into(), "hotkey".into());
            d.insert("keys".into(), serde_json::json!(["ctrl", "n"]));
            d.insert("safety_level".into(), "safe".into());
            op_with("hotkey", d, raw, score)
        }
        "chat" => {
            let mut d = OpData::new();
            d.insert("operation".into(), "chat_reflex".into());
            d.insert("topic".into(), t.clone().into());
            op_with("chat_reflex", d, raw, score)
        }
        // ── zero-arg ops: id IS the operation name ──
        _ => Some(simple_op(id, raw, score)),
    }
}

/// Parameterized intent: strip the leading verb phrase, emit `op_name`
/// with the remainder as `field`.
fn build_trailing(
    op_name: &str,
    field: &str,
    t: &str,
    raw: &str,
    score: f64,
    pat: &str,
    safety: &str,
) -> Option<Op> {
    let re = regex::Regex::new(pat).ok()?;
    let arg = re.captures(t)?.get(1)?.as_str().trim().to_string();
    if arg.is_empty() {
        return None;
    }
    let mut d = OpData::new();
    d.insert("operation".into(), op_name.into());
    d.insert(field.into(), arg.into());
    if !safety.is_empty() {
        d.insert("safety_level".into(), safety.into());
    }
    op_with(op_name, d, raw, score)
}

/// "close youtube" / "shut down spotify" → close_app with the named target.
/// Generic words ("close the app") are rejected — those belong to close_window.
fn build_close_app(t: &str, raw: &str, score: f64) -> Option<Op> {
    let re = regex::Regex::new(
        r"(?i)^(?:close|shut(?:\s+down)?|exit|quit|dismiss)\s+(?:the\s+|this\s+|my\s+|that\s+)?(.+?)(?:\s+(?:app|application|program|window|please))?$",
    )
    .ok()?;
    let arg = re.captures(t)?.get(1)?.as_str().trim().to_lowercase();
    const GENERIC: &[&str] = &[
        "app",
        "window",
        "program",
        "application",
        "it",
        "this",
        "that",
        "thing",
        "everything",
    ];
    if arg.is_empty() || GENERIC.contains(&arg.as_str()) {
        return None;
    }
    let mut d = OpData::new();
    d.insert("operation".into(), "close_app".into());
    d.insert("app".into(), arg.into());
    d.insert("safety_level".into(), "confirm".into());
    op_with("close_app", d, raw, score)
}

fn num_word(w: &str) -> Option<f64> {
    Some(match w {
        "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        _ => return None,
    })
}

/// "wait 5 seconds" / "pause for three seconds" → wait op.
fn build_wait(t: &str, raw: &str, score: f64) -> Option<Op> {
    let re = regex::Regex::new(
        r"(?i)^(?:wait|pause|hold\s+on|give\s+me)\s+(?:for\s+)?(\w+)\s*(?:seconds?|secs?)\b",
    )
    .ok()?;
    let w = re.captures(t)?.get(1)?.as_str();
    let n: f64 = w.parse().ok().or_else(|| num_word(&w.to_lowercase()))?;
    if !(0.5..=60.0).contains(&n) {
        return None;
    }
    let mut d = OpData::new();
    d.insert("operation".into(), "wait".into());
    d.insert("seconds".into(), n.into());
    op_with("wait", d, raw, score)
}

fn key_op(key: &str, raw: &str, score: f64) -> Option<Op> {
    let mut d = OpData::new();
    d.insert("operation".into(), "web_keys".into());
    d.insert("key".into(), key.into());
    op_with("web_keys", d, raw, score)
}

fn dictation_op(action: &str, raw: &str, score: f64) -> Option<Op> {
    let mut d = OpData::new();
    d.insert("operation".into(), "hex_dictation".into());
    d.insert("action".into(), action.into());
    d.insert("raw".into(), "false".into());
    op_with("hex_dictation", d, raw, score)
}

/// "fire up spotify" / "open notepad" → launch_app, with known-site → URL.
fn build_launch_app(t: &str, raw: &str, score: f64) -> Option<Op> {
    // strip leading verb phrases (normalized text has fillers removed already)
    let re = regex::Regex::new(
        r"(?i)^(?:open|launch|start|fire\s+up|bring\s+up|boot(?:\s+up)?|run|load|pull\s+up|spin\s+up|activate|open\s+up|fire|start\s+up|wake|boot)\s+(?:the\s+|my\s+|a\s+|an\s+)?(.+?)(?:\s+(?:app|application|program|please))?$",
    )
    .ok()?;
    let caps = re.captures(t)?;
    let app = caps.get(1)?.as_str().trim().to_string();
    if app.is_empty() {
        return None;
    }
    // known site names → URL op (mirrors speed-dial)
    if let Some(url) = site_url(&app) {
        let mut d = OpData::new();
        d.insert("url".into(), url.into());
        return op_with("launch_app", d, raw, score);
    }
    let mut d = OpData::new();
    d.insert("operation".into(), "launch_app".into());
    d.insert("app".into(), app.into());
    d.insert("safety_level".into(), "safe".into());
    op_with("launch_app", d, raw, score)
}

fn site_url(name: &str) -> Option<String> {
    let url = match name.to_lowercase().as_str() {
        "youtube" => "https://youtube.com",
        "google" => "https://google.com",
        "gmail" => "https://mail.google.com",
        "maps" => "https://maps.google.com",
        "drive" => "https://drive.google.com",
        "docs" => "https://docs.google.com",
        "sheets" => "https://sheets.google.com",
        "calendar" => "https://calendar.google.com",
        "translate" => "https://translate.google.com",
        "meet" => "https://meet.google.com",
        "netflix" => "https://netflix.com",
        "amazon" => "https://amazon.com",
        "reddit" => "https://reddit.com",
        "github" => "https://github.com",
        "spotify" => "https://open.spotify.com",
        "twitch" => "https://twitch.tv",
        "linkedin" => "https://linkedin.com",
        "instagram" => "https://instagram.com",
        "facebook" => "https://facebook.com",
        "twitter" | "x" => "https://x.com",
        "wikipedia" => "https://wikipedia.org",
        "outlook" => "https://outlook.com",
        "discord" => "https://discord.com/app",
        "chatgpt" | "chat gpt" => "https://chat.openai.com",
        "claude" => "https://claude.ai",
        "stackoverflow" => "https://stackoverflow.com",
        _ => return None,
    };
    Some(url.into())
}

/// "go to youtube.com" / "take me to github.com" → launch_app url op.
fn build_open_url(t: &str, raw: &str, score: f64) -> Option<Op> {
    // find a domain-like token
    let re = regex::Regex::new(
        r"(?i)(?:https?://)?(?:www\.)?[a-z0-9][a-z0-9-]*(?:\.[a-z0-9-]+)+(?:/[^\s]*)?",
    )
    .ok()?;
    let m = re.find(t)?;
    let mut url = m.as_str().to_string();
    if !url.starts_with("http") {
        url = format!("https://{url}");
    }
    let mut d = OpData::new();
    d.insert("url".into(), url.into());
    op_with("launch_app", d, raw, score)
}

/// "search the web for X" / "google X" / "look up X on youtube".
fn build_search(t: &str, raw: &str, score: f64, forced_site: Option<&str>) -> Option<Op> {
    let site_re = r"(youtube|google|github|reddit|amazon|twitter|x|spotify|netflix|maps|news|translate|drive|gmail|wikipedia)";
    let re = regex::Regex::new(&format!(
        r"(?i)(?:search(?:\s+the\s+web)?|look\s*up|google|find|look\s+for)(?:\s+for)?\s+(.+?)(?:\s+on\s+{site_re})?$"
    ))
    .ok()?;
    // No leading search verb (e.g. "whats the weather in paris") —
    // treat the whole utterance as the query.
    let (q, site) = match re.captures(t) {
        Some(c) => {
            let q = c
                .get(1)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            let site = forced_site
                .map(|s| s.to_string())
                .or_else(|| c.get(2).map(|m| m.as_str().to_lowercase()));
            (q, site)
        }
        None => (
            t.trim_end_matches(" please").to_string(),
            forced_site.map(|s| s.to_string()),
        ),
    };
    if q.is_empty() {
        return None;
    }
    let goal = match site {
        Some(s)
            if site_url(&s).is_some()
                || matches!(
                    s.as_str(),
                    "youtube"
                        | "google"
                        | "github"
                        | "reddit"
                        | "amazon"
                        | "twitter"
                        | "x"
                        | "spotify"
                        | "netflix"
                        | "maps"
                        | "news"
                        | "translate"
                        | "drive"
                        | "gmail"
                        | "wikipedia"
                ) =>
        {
            format!("search for {q} on {s}")
        }
        _ => format!("search for {q} on google"),
    };
    let mut d = OpData::new();
    d.insert("operation".into(), "web_task".into());
    d.insert("goal".into(), goal.into());
    d.insert("safety_level".into(), "safe".into());
    op_with("web_task", d, raw, score)
}

fn build_meetings_search(t: &str, raw: &str, score: f64) -> Option<Op> {
    // extract query after "for/about" or trailing words
    let re = regex::Regex::new(
        r"(?i)(?:search|find|look\s+for)(?:\s+in)?(?:\s+my)?\s+meetings(?:\s+(?:for|about))?\s*(.*)$",
    )
    .ok()?;
    let q = re
        .captures(t)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .unwrap_or_default();
    if q.is_empty() {
        return None;
    }
    let mut d = OpData::new();
    d.insert("operation".into(), "hex_meetings".into());
    d.insert("query".into(), q.into());
    d.insert("limit".into(), 5.into());
    op_with("hex_meetings", d, raw, score)
}

/// Entry point used by the plan pipeline: match + build in one call.
pub fn plan_intent(raw: &str) -> Option<Op> {
    let (id, score) = match_intent(raw)?;
    let op = build_op(&id, raw, score)?;
    Some(op)
}
