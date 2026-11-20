//! Composition of the tools an agent of a workspace is offered: the
//! workspace's own — reload, sources, media, attach. The dispatch tools and
//! the listing of machines belong to the machine module, which appends them
//! on the tool-catalog onion.

use crate::workspace::Ride;
use crate::workspace::tools::{
    Caller, Offered, attach::Attach, media::Media, reload::Reload, sources::Sources,
};
use std::sync::{Arc, Weak};

/// What an agent of `workspace` is offered by the daemon: the workspace's
/// own tools. The dispatch tools and `machines` arrive on the catalog onion
/// from the machine module, appended after these.
pub(crate) fn offered(ride: Weak<Ride>) -> Offered {
    Arc::new(move |caller: Caller, updates| {
        let mut tools: Vec<Box<dyn crate::workspace::engine::Tool>> = Vec::new();
        if !caller.subagent {
            tools.push(crate::workspace::tools::in_place(
                Box::new(Reload::new(ride.clone())),
                updates.clone(),
            ));
        }
        tools.push(crate::workspace::tools::in_place(
            Box::new(Sources::new(ride.clone(), !caller.subagent)),
            updates.clone(),
        ));
        tools.push(crate::workspace::tools::in_place(
            Box::new(Media::new(
                ride.clone(),
                caller.agent_id.clone(),
                !caller.subagent,
            )),
            updates.clone(),
        ));
        tools.push(crate::workspace::tools::in_place(
            Box::new(Attach::new(
                ride.clone(),
                caller.agent_id.clone(),
                caller.cwd.clone(),
            )),
            updates,
        ));
        tools
    })
}
