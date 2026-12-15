//! The provider module: the wire protocols (`openai_chat_complete`,
//! `openai_responses`, `anthropic_messages`) and the WASI HTTP SSE client,
//! as their own wasm component.
//!
//! Three channels, all declared in this bundle's `listens`:
//!
//! * `ride-std::provider::stream` — one provider turn. The request goes
//!   through the `ride-std::ext::provider-request` onion first, so
//!   interceptors patch it on the bus where every module sees the patch;
//!   then the reply streams over WASI HTTP, and every delta leaves on the
//!   caller-named sink channel as a bare-JSON `ProviderDeltaPacket`. A request
//!   with no sink is refused — the caller must say where its stream goes. This handler returns only when the
//!   stream ends — for the emitter, `emit` returning is the stream's EOF —
//!   and writes `{"ok":true}` as the chain's reply either way.
//! * `ride-std::provider::cancel` — set one stream's cancel flag; the
//!   streaming loop hears it between frames and stops.
//! * `ride-std::ext::provider-request` — the onion's default terminus: a
//!   pass-through that writes the request back as the response the
//!   interceptors wrap.
//!
//! `init` has nothing to rebuild; `teardown` cancels every stream still in
//! flight.

mod http;
mod protocol;
mod streams;
mod types_ext;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-provider/provider-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

use exports::ride::kernel::module_guest::Guest;
use ride::kernel::bus::ModuleContext;
use ride::kernel::sys::NodeRole;
use wit_bindgen::rt::async_support::spawn_local;

pub struct ProviderComponent;

impl Guest for ProviderComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let channels = [
            streams::STREAM_CHANNEL,
            streams::CANCEL_CHANNEL,
            streams::ONION_CHANNEL,
        ];
        let mut subs = Vec::with_capacity(channels.len());
        for ch in channels {
            subs.push((ch, ctx.subscribe(ch.to_string()).await?));
        }
        for (ch, mut sub) in subs {
            spawn_local(async move {
                while let Some(c) = sub.next().await {
                    spawn_local(async move {
                        if let Err(err) = streams::handle(ch, &c).await {
                            c.fail(&err);
                        } else {
                            c.finish();
                        }
                    });
                }
            });
        }
        ctx.ready();
        ctx.wait_teardown().await;
        streams::cancel_all();
        Ok(())
    }
}

export!(ProviderComponent);
