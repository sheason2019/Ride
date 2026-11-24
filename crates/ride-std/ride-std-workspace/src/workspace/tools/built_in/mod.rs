//! No tool is built into the workspace any more: persona lives in
//! `ride-mod-persona`, the sub-agent tools in `ride-mod-subagents`.

use crate::workspace::tools::Tool;

/// Optional bundles contribute every tool on the catalog chain.
pub(super) fn tools() -> Vec<Box<dyn Tool>> {
    Vec::new()
}
