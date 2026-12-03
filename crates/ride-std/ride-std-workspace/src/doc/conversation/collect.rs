//! Tallies, run state, model config and crash-recovery breaker fields on the
//! workspace conversation document.

use super::*;
use crate::doc::error::RideError;
use crate::doc::status::{Spent, Status};
use crate::doc::store::model::prompts;
use crate::ride::std_provider::types::Usage;
use loro::LoroMap;

impl Conversation {
    pub fn spent(&self) -> Spent {
        let map = self.doc.get_map(SPENT);
        let count = |key: &str| match map.get(key) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => u64::try_from(n).ok(),
            _ => None,
        };
        Spent {
            input_tokens: count("input_tokens"),
            output_tokens: count("output_tokens"),
            cache_read_tokens: count("cache_read_tokens"),
            cache_write_tokens: count("cache_write_tokens"),
        }
    }

    pub fn count_spent(&self, record: &prompts::Model) -> Result<(), RideError> {
        if record.state == super::State::Writing {
            return Ok(());
        }
        match record.usage() {
            Some(usage) => self.add_spent(usage),
            None => Ok(()),
        }
    }

    pub fn add_spent(&self, usage: Usage) -> Result<(), RideError> {
        let map = self.doc.get_map(SPENT);
        fn add(map: &LoroMap, key: &str, count: Option<u32>) -> Result<(), RideError> {
            let Some(count) = count else {
                return Ok(());
            };
            let held = match map.get(key) {
                Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => n,
                _ => 0,
            };
            map.insert(key, held + i64::from(count)).map_err(corrupt)
        }
        add(&map, "input_tokens", usage.input_tokens)?;
        add(&map, "output_tokens", usage.output_tokens)?;
        add(&map, "cache_read_tokens", usage.cache_read_tokens)?;
        add(&map, "cache_write_tokens", usage.cache_write_tokens)?;
        Ok(())
    }

    pub fn config(&self) -> (Option<String>, Option<String>) {
        let held = self.doc.get_map(CONFIG);
        (string_at(&held, "model"), string_at(&held, "effort"))
    }

    pub fn set_config(&self, model: Option<&str>, effort: Option<&str>) -> Result<(), RideError> {
        let held = self.doc.get_map(CONFIG);
        if model.is_some()
            && string_at(&held, "model").as_deref() == model
            && string_at(&held, "effort").as_deref() == effort
        {
            return Ok(());
        }
        match model {
            Some(model) => held.insert("model", model).map_err(corrupt)?,
            None => held.delete("model").map_err(corrupt)?,
        };
        match effort {
            Some(effort) => held.insert("effort", effort).map_err(corrupt)?,
            None => held.delete("effort").map_err(corrupt)?,
        };
        self.doc.commit();
        Ok(())
    }

    pub fn state(&self) -> Option<Status> {
        let held = string_at(&self.doc.get_map(STATE), "run")?;
        Some(match held.as_str() {
            "idle" => Status::Idle,
            "answering" => Status::Answering,
            "compacting" => Status::Compacting,
            "interrupted" => Status::Interrupted,
            _ => return None,
        })
    }

    pub fn set_state(&self, status: &Status) -> Result<(), RideError> {
        let name = match status {
            Status::Idle => "idle",
            Status::Answering => "answering",
            Status::Compacting => "compacting",
            Status::Interrupted | Status::Failed(_) => "interrupted",
        };
        let held = self.doc.get_map(STATE);
        if string_at(&held, "run").as_deref() == Some(name) {
            return Ok(());
        }
        held.insert("run", name).map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }

    pub fn record_recovery_attempt(&self, now_secs: i64) -> Result<bool, RideError> {
        let held = self.doc.get_map(STATE);
        let count = match held.get(RECOVERY_COUNT) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(count))) => count,
            _ => 0,
        };
        let window = match held.get(RECOVERY_WINDOW_AT) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(at))) => Some(at),
            _ => None,
        };
        if window.is_none_or(|at| now_secs - at > RECOVERY_WINDOW_SECS) {
            held.insert(RECOVERY_WINDOW_AT, now_secs).map_err(corrupt)?;
            held.insert(RECOVERY_COUNT, 1_i64).map_err(corrupt)?;
            self.doc.commit();
            return Ok(true);
        }
        if count >= i64::from(RECOVERY_MAX_ATTEMPTS) {
            return Ok(false);
        }
        held.insert(RECOVERY_COUNT, count + 1).map_err(corrupt)?;
        self.doc.commit();
        Ok(true)
    }

    pub fn reset_recovery_attempts(&self) -> Result<(), RideError> {
        let held = self.doc.get_map(STATE);
        let counted = [RECOVERY_COUNT, RECOVERY_WINDOW_AT]
            .iter()
            .any(|key| held.get(key).is_some());
        if !counted {
            return Ok(());
        }
        for key in [RECOVERY_COUNT, RECOVERY_WINDOW_AT] {
            held.delete(key).map_err(corrupt)?;
        }
        self.doc.commit();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Conversation {
        Conversation::from_records(&[]).expect("a conversation")
    }

    #[test]
    fn three_attempts_are_allowed_and_the_fourth_is_not() {
        let conversation = empty();
        assert!(conversation.record_recovery_attempt(1_000).unwrap());
        assert!(conversation.record_recovery_attempt(1_001).unwrap());
        assert!(conversation.record_recovery_attempt(1_002).unwrap());
        assert!(!conversation.record_recovery_attempt(1_003).unwrap());
        assert!(!conversation.record_recovery_attempt(1_004).unwrap());
    }

    #[test]
    fn a_new_window_allows_attempts_again() {
        let conversation = empty();
        for at in 0..3 {
            assert!(conversation.record_recovery_attempt(at).unwrap());
        }
        assert!(!conversation.record_recovery_attempt(3).unwrap());
        let later = RECOVERY_WINDOW_SECS + 1;
        assert!(conversation.record_recovery_attempt(later).unwrap());
    }

    #[test]
    fn a_reset_lets_the_next_attempt_through() {
        let conversation = empty();
        for at in 0..3 {
            assert!(conversation.record_recovery_attempt(at).unwrap());
        }
        assert!(!conversation.record_recovery_attempt(3).unwrap());
        conversation.reset_recovery_attempts().unwrap();
        assert!(conversation.record_recovery_attempt(4).unwrap());
    }

    #[test]
    fn a_reset_of_an_uncounted_document_commits_nothing() {
        let conversation = empty();
        let before = conversation.version_now();
        conversation.reset_recovery_attempts().unwrap();
        assert_eq!(conversation.version_now(), before);
    }
}
