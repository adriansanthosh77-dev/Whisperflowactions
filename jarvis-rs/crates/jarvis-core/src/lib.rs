//! jarvis-core — planner, op model, and executors (Rust port of JARVIS).

pub mod cloud_asr;
pub mod compose;
pub mod context;
pub mod doctor;
pub mod exec;
pub mod gemini_live;
pub mod hud;
pub mod intent;
pub mod live;
pub mod llm;
pub mod cmdlog;
pub mod memory;
pub mod op;
pub mod plan;
pub mod reflex;
pub mod tts;
pub mod tts_sherpa;
pub mod validate;
pub mod wake;
pub mod wake_text;

pub use op::Op;

/// Full plan pipeline: deterministic composition → fast-plan → embedding
/// intent → Ollama LLM (validated) → smart fallback.
/// Mirrors Planner.plan()'s ordering (semantic matcher / teach cache not ported).
pub fn plan(text: &str) -> Vec<Op> {
    plan_with_tier(text).1
}

/// Same as [`plan`] but reports which tier produced the ops.
pub fn plan_with_tier(text: &str) -> (&'static str, Vec<Op>) {
    // Explicit autonomy requests go straight to the agent loop — before
    // composition, which would otherwise split "agent X and Y" apart.
    if let Some(op) = llm::agent_task_op(text) {
        let ops = vec![op];
        log_plan("agent", &ops);
        return ("agent", ops);
    }
    // Learned reflexes: replay a previously-successful slow-path plan
    // instantly. Ahead of composition so learned multi-step commands skip
    // re-planning entirely.
    if let Some(ops) = reflex::lookup(text) {
        log_plan("reflex", &ops);
        return ("reflex", ops);
    }
    // Context-aware rewrite: a bare "search for X" binds to the searchable
    // site the user is already browsing (Python `_apply_context` parity).
    let text = &contextualize(text);
    if let Some(ops) = compose::plan_composed(text) {
        log_plan("compose", &ops);
        return ("compose", ops);
    }
    let (tier, ops) = plan_plain_tiered(text);
    log_plan(tier, &ops);
    (tier, ops)
}

/// Plan without composition (used internally by the composer so it cannot
/// recurse, and useful for testing a single step).
pub fn plan_plain(text: &str) -> Vec<Op> {
    plan_plain_tiered(text).1
}

/// Rewrite a bare "search for X" (no explicit site) to target the searchable
/// site the user is already browsing. Returns the input unchanged otherwise.
fn contextualize(text: &str) -> String {
    let t = text.trim();
    let lower = t.to_lowercase();
    if lower.starts_with("search for ") && !lower.contains(" on ") {
        if let Some(site) = context::current_search_site() {
            return format!("{t} on {site}");
        }
    }
    t.to_string()
}

fn plan_plain_tiered(text: &str) -> (&'static str, Vec<Op>) {
    // Tier 1: deterministic regex rules (incl. "open X and type Y" halves).
    let ops = plan::fast_plan(text);
    if !ops.is_empty() {
        return ("fast", ops);
    }
    // Learned fuzzy reflexes: paraphrases of previously-successful slow-path
    // commands replay before paying for intent/LLM. Sits after fast_plan so
    // cheap commands never touch the embedder.
    if let Some(ops) = reflex::lookup_fuzzy(text) {
        return ("reflex", ops);
    }
    // Tier 2: embedding intent match (~50 ms, catches rephrasings).
    // JARVIS_NO_INTENT=1 skips it (e.g. when the cloud planner is the
    // primary and you want to skip the fastembed model load).
    if std::env::var_os("JARVIS_NO_INTENT").is_none() {
        if let Some(op) = intent::plan_intent(text) {
            return ("intent", vec![op]);
        }
    }
    // Tier 3: Ollama LLM with strict output validation + one retry.
    // JARVIS_NO_LLM=1 skips the LLM tier (fast corpus regression runs).
    let llm_ops = if std::env::var("JARVIS_NO_LLM").is_ok() {
        Vec::new()
    } else {
        llm_plan_with_budget(text)
    };
    if !llm_ops.is_empty() {
        return ("llm", llm_ops);
    }
    ("fallback", llm::smart_fallback(text))
}

/// Run the LLM planner on a worker thread with a hard budget. Unreachable
/// backends (dead Ollama, flaky VPN to Groq) otherwise stall a voice command
/// for minutes; past the budget we fall through to smart_fallback instead.
/// JARVIS_LLM_BUDGET_MS overrides the default (12 s).
fn llm_plan_with_budget(text: &str) -> Vec<Op> {
    let budget_ms: u64 = std::env::var("JARVIS_LLM_BUDGET_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12_000);
    let (tx, rx) = std::sync::mpsc::channel();
    let t = text.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(llm::plan_llm_checked(&t));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(budget_ms)) {
        Ok(ops) => ops,
        Err(_) => {
            eprintln!("[plan] llm tier exceeded {budget_ms}ms budget — fallback");
            Vec::new()
        }
    }
}

fn log_plan(tier: &str, ops: &[Op]) {
    if std::env::var_os("JARVIS_PLAN_DEBUG").is_none() {
        return;
    }
    eprintln!("[plan] tier={tier} ops={}", ops.len());
    for op in ops {
        eprintln!(
            "[plan]   {} app={:?} target={:?} text={:?}",
            op.operation(),
            op.get_str("app"),
            op.get_str("target"),
            op.get_str("text")
        );
    }
}
