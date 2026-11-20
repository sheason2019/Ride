//! The tallies the document keeps beside the history: what the provider
//! counted in all, and where a turn stands between takes.

use super::*;
use crate::error::RideError;
use crate::store::model::prompts;
use loro::LoroMap;
use ride_std_core::engine::Status;

impl Conversation {
    pub fn spent(&self) -> crate::history::Spent {
        let map = self.doc.get_map(SPENT);
        let count = |key: &str| match map.get(key) {
            Some(loro::ValueOrContainer::Value(loro::LoroValue::I64(n))) => u64::try_from(n).ok(),
            _ => None,
        };
        crate::history::Spent {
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

    pub fn add_spent(&self, usage: ride_std_core::types::Usage) -> Result<(), RideError> {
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

    pub async fn set_config(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), RideError> {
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
            // A failure names a reason, which is a record's to carry: what the
            // state says is that the run is not going on.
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
}
