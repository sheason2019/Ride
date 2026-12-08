//! Pure Cell+Router WASM TUI view for `ride-std-chat` (`/chat`).

mod composer;
mod history;
mod model;
mod row_render;
mod view;

ride_tui_sdk::export_tui_view!(view::ChatView);
