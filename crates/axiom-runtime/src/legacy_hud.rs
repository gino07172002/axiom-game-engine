//! Legacy immediate-mode HUD adapter (engine separation M5, UI-01).
//!
//! HUDs written against egui implement [`LegacyHud`] and hand it to the host through
//! `RuntimeSystem::legacy_hud`; the simulation trait itself names no UI backend, so a host
//! built on another UI (the separate Axiom UI project) can run the same systems and ignore
//! this adapter. `WorldRuntime::draw_ui` is the egui host's entry point. egui stays until
//! Axiom UI passes its parity gates (AGENTS.md).
use crate::{
    ui::{Action, UiState},
    world::RuntimeState,
};

/// A system's egui HUD.
pub trait LegacyHud {
    /// Draws the HUD for this frame; `None` when it draws nothing (the host then falls back
    /// to the generic bound UI if no other system drew).
    fn draw_ui(
        &self,
        ctx: &egui::Context,
        state: &RuntimeState,
        ui: &mut UiState,
    ) -> Option<Vec<Action>>;
}
