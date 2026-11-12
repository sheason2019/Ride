//! Strongly-typed lifecycle events emitted by `ride-std`.

wit_bindgen::generate!({
    path: "wit",
    world: "std-events",
    generate_all,
});

pub use self::ride::std::context::{ToolCallContext, TurnContext};
use self::ride::std::{before_tool, before_turn};

pub async fn before_turn(ctx: TurnContext) -> Result<TurnContext, String> {
    before_turn::on_event(ctx).await
}

pub async fn before_tool(ctx: ToolCallContext) -> Result<ToolCallContext, String> {
    before_tool::on_event(ctx).await
}
