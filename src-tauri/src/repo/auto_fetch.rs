use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub const DEFAULT_INTERVAL_MINUTES: u32 = 5;
pub const MIN_INTERVAL_MINUTES: u32 = 1;
pub const MAX_INTERVAL_MINUTES: u32 = 120;

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoFetchReason {
    TabActivated,
    WindowFocused,
}

#[derive(Clone, Copy)]
pub struct AutoFetchConditions {
    pub enabled: bool,
    pub has_remote: bool,
    pub fetch_pending: bool,
    pub operation_in_progress: bool,
    pub window_visible: bool,
    pub interval_minutes: u32,
}

#[derive(Default)]
pub struct AutoFetchScheduler {
    last_fetch_attempt: HashMap<String, Instant>,
}

impl AutoFetchScheduler {
    pub fn should_fetch(
        &self,
        repo_id: &str,
        conditions: AutoFetchConditions,
        now: Instant,
    ) -> bool {
        should_auto_fetch(
            conditions,
            self.last_fetch_attempt.get(repo_id).copied(),
            now,
        )
    }

    pub fn record_fetch_attempt(&mut self, repo_id: impl Into<String>, at: Instant) {
        self.last_fetch_attempt.insert(repo_id.into(), at);
    }

    #[cfg(test)]
    fn last_fetch_attempt(&self, repo_id: &str) -> Option<Instant> {
        self.last_fetch_attempt.get(repo_id).copied()
    }
}

pub fn clamp_interval_minutes(minutes: u32) -> u32 {
    minutes.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES)
}

fn should_auto_fetch(
    conditions: AutoFetchConditions,
    last_fetch_attempt: Option<Instant>,
    now: Instant,
) -> bool {
    conditions.enabled
        && conditions.has_remote
        && !conditions.fetch_pending
        && !conditions.operation_in_progress
        && conditions.window_visible
        && last_fetch_attempt.is_none_or(|last| {
            now.saturating_duration_since(last)
                >= Duration::from_secs(
                    u64::from(clamp_interval_minutes(conditions.interval_minutes)) * 60,
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Instant {
        Instant::now()
    }

    fn allowed(scheduler: &AutoFetchScheduler, now: Instant) -> bool {
        scheduler.should_fetch(
            "repo",
            AutoFetchConditions {
                enabled: true,
                has_remote: true,
                fetch_pending: false,
                operation_in_progress: false,
                window_visible: true,
                interval_minutes: 5,
            },
            now,
        )
    }

    #[test]
    fn gates_auto_fetch_requests() {
        let current = now();
        let recent = current - Duration::from_secs(4 * 60);
        let old = current - Duration::from_secs(6 * 60);
        let conditions = AutoFetchConditions {
            enabled: true,
            has_remote: true,
            fetch_pending: false,
            operation_in_progress: false,
            window_visible: true,
            interval_minutes: 5,
        };
        assert!(!should_auto_fetch(
            AutoFetchConditions {
                enabled: false,
                ..conditions
            },
            None,
            current
        ));
        assert!(!should_auto_fetch(
            AutoFetchConditions {
                has_remote: false,
                ..conditions
            },
            None,
            current
        ));
        assert!(!should_auto_fetch(conditions, Some(recent), current));
        assert!(should_auto_fetch(conditions, Some(old), current));
        assert!(!should_auto_fetch(
            AutoFetchConditions {
                fetch_pending: true,
                ..conditions
            },
            None,
            current
        ));
        assert!(!should_auto_fetch(
            AutoFetchConditions {
                operation_in_progress: true,
                ..conditions
            },
            None,
            current
        ));
        assert!(!should_auto_fetch(
            AutoFetchConditions {
                window_visible: false,
                ..conditions
            },
            None,
            current
        ));
    }

    #[test]
    fn recording_a_manual_fetch_attempt_throttles_auto_fetch() {
        let mut scheduler = AutoFetchScheduler::default();
        let current = now();
        scheduler.record_fetch_attempt("repo", current);
        assert_eq!(scheduler.last_fetch_attempt("repo"), Some(current));
        assert!(!allowed(&scheduler, current + Duration::from_secs(4 * 60)));
        assert!(allowed(&scheduler, current + Duration::from_secs(5 * 60)));
    }

    #[test]
    fn clamps_intervals_to_one_through_120_minutes() {
        assert_eq!(clamp_interval_minutes(0), 1);
        assert_eq!(clamp_interval_minutes(1), 1);
        assert_eq!(clamp_interval_minutes(120), 120);
        assert_eq!(clamp_interval_minutes(121), 120);
    }
}
