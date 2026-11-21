//! The dispatch feed: one dispatched call against this machine's own tools,
//! held to its budget.

use std::time::{Duration, Instant};

use futures::StreamExt;
use ride_std_core::channel::{DispatchFrame, MachineCall};

use crate::rt;

/// One call against this machine's own tools, held to its budget.
pub(crate) fn run(call: MachineCall, budget: Duration) -> ride_std_core::channel::DispatchStream {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        let unsupported = DispatchFrame::Error(format!(
            "tool `{}` is not supported on {}",
            call.tool,
            std::env::consts::OS,
        ));
        return futures::stream::iter([unsupported]).boxed();
    }
    let started = Instant::now();
    async_stream::stream! {
        let tools = crate::tools::tools(&call.caller);
        let Some(tool) = tools.iter().find(|tool| tool.spec().name == call.tool) else {
            yield DispatchFrame::Error(format!("this machine has no tool `{}`", call.tool));
            return;
        };
        let mut events = tool.call(call.input);
        loop {
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                yield DispatchFrame::Error("timed out".into());
                return;
            }
            let frame = match rt::timeout(remaining, events.next()).await {
                Ok(Some(event)) => DispatchFrame::from(event),
                Ok(None) => DispatchFrame::Error("the tool ended without an answer".into()),
                Err(()) => DispatchFrame::Error("timed out".into()),
            };
            let terminal = frame.is_terminal();
            yield frame;
            if terminal {
                return;
            }
        }
    }
    .boxed()
}
