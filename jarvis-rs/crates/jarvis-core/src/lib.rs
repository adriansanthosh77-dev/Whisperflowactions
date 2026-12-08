//! jarvis-core — planner, op model, and executors (Rust port of JARVIS).

pub mod exec;
pub mod llm;
pub mod op;
pub mod plan;
pub mod tts;
pub mod tts_sherpa;

pub use op::Op;

/// Full plan pipeline: deterministic fast-plan → Ollama LLM → smart fallback.
/// Mirrors Planner.plan()'s ordering (semantic matcher / teach cache not ported).
pub fn plan(text: &str) -> Vec<Op> {
    let ops = plan::fast_plan(text);
    if !ops.is_empty() {
        return ops;
    }
    let llm_ops = llm::plan_ollama(text);
    if !llm_ops.is_empty() {
        return llm_ops;
    }
    llm::smart_fallback(text)
}
