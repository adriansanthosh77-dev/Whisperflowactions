//! jarvis-core — planner, op model, and executors (Rust port of JARVIS).

pub mod exec;
pub mod intent;
pub mod llm;
pub mod op;
pub mod plan;
pub mod tts;
pub mod tts_sherpa;
pub mod wake;

pub use op::Op;

/// Full plan pipeline: deterministic fast-plan → Ollama LLM → smart fallback.
/// Mirrors Planner.plan()'s ordering (semantic matcher / teach cache not ported).
pub fn plan(text: &str) -> Vec<Op> {
    let ops = plan::fast_plan(text);
    if !ops.is_empty() {
        return ops;
    }
    // Tier 1: embedding intent match (~50 ms, catches rephrasings).
    if let Some(op) = intent::plan_intent(text) {
        return vec![op];
    }
    // JARVIS_NO_LLM=1 skips the Ollama tier (fast corpus regression runs).
    let llm_ops = if std::env::var("JARVIS_NO_LLM").is_ok() {
        Vec::new()
    } else {
        llm::plan_ollama(text)
    };
    if !llm_ops.is_empty() {
        return llm_ops;
    }
    llm::smart_fallback(text)
}
