//! Shared context topic bus and topic capability matching.

use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct TopicBus {
    values: HashMap<String, String>,
}

impl TopicBus {
    pub fn get(&self, topic: &str) -> Option<String> {
        self.values.get(topic).cloned()
    }

    pub fn set(&mut self, topic: String, payload_json: String) {
        self.values.insert(topic, payload_json);
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }
}

pub fn matches_topic_pattern(pattern: &str, topic: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        topic.starts_with(prefix)
    } else {
        pattern == topic
    }
}

pub fn check_topic_cap(
    caps: &[String],
    shared_topics: &[String],
    topic: &str,
    write: bool,
) -> Result<(), String> {
    let clean = topic.trim();
    if clean.is_empty() {
        return Err("topic name must not be empty".to_string());
    }
    let declared = shared_topics
        .iter()
        .any(|pat| matches_topic_pattern(pat, clean));
    if !declared {
        return Err(format!(
            "403 forbidden: topic `{clean}` is not listed in shared_context_topics"
        ));
    }
    let mode = if write { "write" } else { "read" };
    let prefix = format!("topic:{mode}:");
    let wildcard_mode = format!("topic:{mode}:*");
    let allowed = caps.iter().any(|cap| {
        cap == "*"
            || cap == "topic:*"
            || cap == &wildcard_mode
            || cap
                .strip_prefix(&prefix)
                .is_some_and(|pat| matches_topic_pattern(pat, clean))
    });
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "403 forbidden: capability denied (topic:{mode}:{clean})"
        ))
    }
}
