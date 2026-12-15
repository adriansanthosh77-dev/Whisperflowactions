//! Operation model — mirrors the Python `IntentResult.data` contract so ops
//! are interchangeable between the Python and Rust planners/executors.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Op payload map — same keys the Python executor reads
/// (`operation`, `app`, `target`, `text`, `key`, `keys`, `url`, ...).
pub type OpData = Map<String, Value>;

/// A single planned action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Op {
    /// Original transcript text.
    #[serde(default)]
    pub raw: String,
    /// Planner intent class (pc_action, browser_action, ...) — informational.
    #[serde(default = "default_intent")]
    pub intent_type: String,
    /// Owning executor app ("pc", "browser", ...).
    #[serde(default = "default_app")]
    pub app: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub data: OpData,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
}

fn default_intent() -> String {
    "pc_action".into()
}
fn default_app() -> String {
    "pc".into()
}
fn default_confidence() -> f64 {
    0.9
}

impl Op {
    pub fn new(intent: &str, app: &str, target: &str, data: OpData) -> Self {
        Self {
            raw: String::new(),
            intent_type: intent.into(),
            app: app.into(),
            target: target.into(),
            data,
            confidence: 0.9,
        }
    }

    /// Shorthand: pc_action op with `operation` already in data.
    pub fn pc(data: OpData) -> Self {
        Self::new("pc_action", "pc", "", data)
    }

    /// The dispatch key — same rule as PCExecutor.execute: `operation` else intent.
    pub fn operation(&self) -> String {
        self.data
            .get("operation")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.intent_type.clone())
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.data.get(key).and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.data
            .get(key)
            .and_then(|v| v.as_f64())
            .unwrap_or(default)
    }

    pub fn safety(&self) -> &str {
        self.data
            .get("safety_level")
            .and_then(|v| v.as_str())
            .unwrap_or("safe")
    }
}
