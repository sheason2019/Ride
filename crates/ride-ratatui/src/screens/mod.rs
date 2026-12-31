pub mod central;
mod central_actions;
mod central_detail_modules;
mod central_detail_view;
pub mod central_forms;
mod central_list_view;
mod central_modals;
mod central_module_view;
mod central_mouse;
#[cfg(test)]
mod central_mouse_tests;
mod central_resources;
#[cfg(test)]
pub(crate) mod central_tests;
pub mod empty;
pub mod meta_ui;

pub use crate::engine::{SurfaceTheme, ThemeBrightness};
pub use central::{
    CentralAction, CentralProbeStatus, CentralScreen, CentralSubView, DetailZone, SavedCentral,
};
pub(crate) use central_forms::describe_permission_zh;
pub use empty::{EmptyAction, EmptyWorkspaceScreen};
