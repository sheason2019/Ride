//! Pure Cell+Router WASM TUI view for `ride-std-persona` (`/persona`).

mod editor_pane;
mod model;
mod view;

ride_tui_sdk::export_tui_view!(view::PersonaView);
