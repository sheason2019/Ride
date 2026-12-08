//! Pure Cell+Router WASM TUI view for `ride-std-workspace` (`/models`).

mod model;
mod view;

ride_tui_sdk::export_tui_view!(view::ModelsView);
