//! What agents read from disk: markdown files under `.agents/`. The reading
//! itself lives in `ride-std-core`, shared with the machine module; these
//! re-exports keep every path this crate spells.

pub use ride_std_core::docs::{Doc, machine_rules, machine_skills, skills_at, skills_catalog};
