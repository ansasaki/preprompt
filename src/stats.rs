use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

/// Pricing per million input tokens by model.
pub fn input_price_per_million(model: &str) -> f64 {
    match model {
        "haiku" => 1.0,
        "sonnet" => 3.0,
        "opus" => 5.0,
        "opus4" => 15.0,
        _ => 3.0, // default to sonnet
    }
}

/// Resolve which model to use for pricing.
/// Priority: explicit override > PREPROMPT_MODEL env > "sonnet" default.
pub fn resolve_model(explicit: Option<&str>) -> String {
    if let Some(m) = explicit {
        return m.to_string();
    }
    std::env::var("PREPROMPT_MODEL").unwrap_or_else(|_| "sonnet".to_string())
}

/// In-memory session stats (for MCP server, lives for the session duration).
#[derive(Debug)]
pub struct SessionStats {
    pub original_tokens: AtomicUsize,
    pub output_tokens: AtomicUsize,
    pub files_processed: AtomicUsize,
    pub invocations: AtomicUsize,
}

impl SessionStats {
    pub fn new() -> Self {
        Self {
            original_tokens: AtomicUsize::new(0),
            output_tokens: AtomicUsize::new(0),
            files_processed: AtomicUsize::new(0),
            invocations: AtomicUsize::new(0),
        }
    }

    pub fn record(&self, original_tokens: usize, output_tokens: usize, files: usize) {
        self.original_tokens
            .fetch_add(original_tokens, Ordering::Relaxed);
        self.output_tokens
            .fetch_add(output_tokens, Ordering::Relaxed);
        self.files_processed.fetch_add(files, Ordering::Relaxed);
        self.invocations.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        let original = self.original_tokens.load(Ordering::Relaxed);
        let output = self.output_tokens.load(Ordering::Relaxed);
        StatsSnapshot {
            invocations: self.invocations.load(Ordering::Relaxed),
            files_processed: self.files_processed.load(Ordering::Relaxed),
            original_tokens: original,
            output_tokens: output,
            tokens_saved: original.saturating_sub(output),
        }
    }
}

impl Default for SessionStats {
    fn default() -> Self {
        Self::new()
    }
}

/// A point-in-time snapshot of session statistics.
#[derive(Debug, Clone, Serialize)]
pub struct StatsSnapshot {
    pub invocations: usize,
    pub files_processed: usize,
    pub original_tokens: usize,
    pub output_tokens: usize,
    pub tokens_saved: usize,
}

impl StatsSnapshot {
    pub fn savings_percent(&self) -> f64 {
        if self.original_tokens == 0 {
            return 0.0;
        }
        (self.tokens_saved as f64 / self.original_tokens as f64) * 100.0
    }

    pub fn dollars_saved(&self, model: &str) -> f64 {
        self.tokens_saved as f64 * input_price_per_million(model) / 1_000_000.0
    }
}

/// Persistent stats stored in `.preprompt/stats.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistentStats {
    pub original_tokens: usize,
    pub output_tokens: usize,
    pub tokens_saved: usize,
    pub invocations: usize,
    pub first_seen: Option<String>,
    pub last_updated: Option<String>,
}

impl PersistentStats {
    /// Load from file, returning default if file doesn't exist.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Save to file, creating parent directories if needed.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize stats: {e}"))?;
        fs::write(path, json)
            .map_err(|e| format!("failed to write stats to {}: {e}", path.display()))
    }

    /// Accumulate a snapshot into persistent stats.
    pub fn accumulate(&mut self, original_tokens: usize, output_tokens: usize) {
        let now = chrono::Utc::now().to_rfc3339();
        if self.first_seen.is_none() {
            self.first_seen = Some(now.clone());
        }
        self.last_updated = Some(now);
        self.original_tokens += original_tokens;
        self.output_tokens += output_tokens;
        self.tokens_saved += original_tokens.saturating_sub(output_tokens);
        self.invocations += 1;
    }

    pub fn savings_percent(&self) -> f64 {
        if self.original_tokens == 0 {
            return 0.0;
        }
        (self.tokens_saved as f64 / self.original_tokens as f64) * 100.0
    }

    pub fn dollars_saved(&self, model: &str) -> f64 {
        self.tokens_saved as f64 * input_price_per_million(model) / 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_stats_accumulate() {
        let stats = SessionStats::new();
        stats.record(1000, 700, 3);
        stats.record(500, 300, 2);

        let snap = stats.snapshot();
        assert_eq!(snap.original_tokens, 1500);
        assert_eq!(snap.output_tokens, 1000);
        assert_eq!(snap.tokens_saved, 500);
        assert_eq!(snap.invocations, 2);
        assert_eq!(snap.files_processed, 5);
    }

    #[test]
    fn pricing_model() {
        assert_eq!(input_price_per_million("haiku"), 1.0);
        assert_eq!(input_price_per_million("sonnet"), 3.0);
        assert_eq!(input_price_per_million("opus"), 5.0);
        assert_eq!(input_price_per_million("opus4"), 15.0);
        assert_eq!(input_price_per_million("unknown"), 3.0); // defaults to sonnet
    }

    #[test]
    fn dollars_saved_calculation() {
        let snap = StatsSnapshot {
            invocations: 10,
            files_processed: 30,
            original_tokens: 100_000,
            output_tokens: 60_000,
            tokens_saved: 40_000,
        };
        // 40000 tokens saved * $3/M = $0.12
        let dollars = snap.dollars_saved("sonnet");
        assert!((dollars - 0.12).abs() < 0.001);
    }

    #[test]
    fn persistent_stats_accumulate() {
        let mut stats = PersistentStats::default();
        stats.accumulate(1000, 700);
        stats.accumulate(500, 300);

        assert_eq!(stats.original_tokens, 1500);
        assert_eq!(stats.output_tokens, 1000);
        assert_eq!(stats.tokens_saved, 500);
        assert_eq!(stats.invocations, 2);
        assert!(stats.first_seen.is_some());
        assert!(stats.last_updated.is_some());
    }
}
