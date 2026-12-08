//! Guest SDK for `ride:tui-view@0.1.0` WASM TUI modules.

pub mod backend;
pub mod host_api;
pub mod types;
pub mod view;

#[cfg(target_arch = "wasm32")]
pub mod wit_guest;

pub use backend::{VirtualBackend, VirtualBackendError};
pub use ratatui;
pub use types::{
    CellUpdate, FramePatch, KeyEvent, LogLevel, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER,
    MouseEvent, RouteMode, Size, ThemePalette, TuiEvent, decode_color, encode_color,
};
pub use view::{RenderContext, TuiApp, TuiView};

/// Exports a [`TuiView`] implementation as a `ride:tui-view/tui-module@0.1.0`
/// WASM component on `wasm32-wasip2` targets.
#[macro_export]
macro_rules! export_tui_view {
    ($view:ty) => {
        #[cfg(target_arch = "wasm32")]
        mod __ride_tui_export {
            use std::cell::RefCell;

            use super::*;

            thread_local! {
                static APP: RefCell<Option<$crate::TuiApp<$view>>> = const { RefCell::new(None) };
            }

            struct Component;

            impl $crate::wit_guest::exports::ride::tui_view::view::Guest for Component {
                fn handle_event(
                    ev: $crate::wit_guest::exports::ride::tui_view::view::TuiEvent,
                ) -> Result<bool, String> {
                    APP.with(|slot| $crate::wit_guest::dispatch_handle_event(slot, ev))
                }

                fn render_frame(
                    width: u16,
                    height: u16,
                    force_full: bool,
                ) -> Result<$crate::wit_guest::exports::ride::tui_view::view::FramePatch, String>
                {
                    APP.with(|slot| {
                        $crate::wit_guest::dispatch_render_frame(slot, width, height, force_full)
                    })
                }
            }

            $crate::wit_guest::export!(Component with_types_in $crate::wit_guest);
        }
    };
}
