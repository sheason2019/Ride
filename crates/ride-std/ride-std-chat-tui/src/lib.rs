//! Pure Cell+Router WASM TUI view for `ride-std-chat` (`/chat`).

mod chat_scroll;
mod composer;
mod help_card;
mod history;
mod inbox;
mod model;
mod row_render;
mod status_bar;
mod sub_agent_panel;
mod view;

ride_tui_sdk::export_tui_view!(view::ChatView);
