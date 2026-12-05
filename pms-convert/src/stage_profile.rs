//! Env-gated stage timings used to build conversion performance baselines.
//!
//! Set `PMS_STAGE_PROFILE=1` to make every instrumented scope emit exactly one
//! `[stage] <label> <name>=<ms>ms ... total=<ms>ms` line when it goes out of
//! scope - including on early returns, so a failing patient still reports where
//! its time went. The profiler is inert when the variable is unset: marks only
//! push a `(name, ms)` pair, and nothing is formatted or printed.

use std::time::Instant;

/// Whether stage profiling is enabled for this process. Parsed once so the
/// check never allocates inside a hot conversion loop.
fn profile_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PMS_STAGE_PROFILE")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
            })
            .unwrap_or(false)
    })
}

/// Collects the stage durations of one unit of work (a patient, a plan, an
/// archive) and prints them as a single line on drop.
pub struct StageProfile {
    label: String,
    started: Instant,
    marks: Vec<(&'static str, u128)>,
}

impl StageProfile {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            started: Instant::now(),
            marks: Vec::new(),
        }
    }

    /// Record how long the stage that began at `stage_started` took.
    pub fn mark(&mut self, name: &'static str, stage_started: Instant) {
        self.marks.push((name, stage_started.elapsed().as_millis()));
    }

    pub fn label(&self) -> &str {
        &self.label
    }
}

impl Drop for StageProfile {
    fn drop(&mut self) {
        if self.marks.is_empty() || !profile_enabled() {
            return;
        }
        let detail = self
            .marks
            .iter()
            .map(|(name, millis)| format!("{name}={millis}ms"))
            .collect::<Vec<_>>()
            .join(" ");
        println!(
            "[stage] {} {} total={}ms",
            self.label,
            detail,
            self.started.elapsed().as_millis()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_marks_in_order_without_printing_when_disabled() {
        let mut profile = StageProfile::new("unit");
        let first = Instant::now();
        profile.mark("first", first);
        let second = Instant::now();
        profile.mark("second", second);

        let names = profile
            .marks
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["first", "second"]);
        assert_eq!(profile.label(), "unit");
    }
}
