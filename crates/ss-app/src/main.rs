//! Shadowbox Studio: desktop application.

// Release builds on Windows are GUI-subsystem executables so launching one does not open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod canvas;
mod cursors;
mod export_dialogs;
mod icons;
mod mock_send;
mod panels;
mod quick_bar;
mod shell;
mod trace_panel;
mod workspace;
// Retain the legacy sender for later hardware work; the V5 dock is mock-only.
#[allow(dead_code)]
mod send;

use std::path::PathBuf;

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    let file = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Shadowbox Studio")
            .with_app_id("shadowbox-studio")
            .with_decorations(true)
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("Shadowbox Studio", options, Box::new(move |cc| Ok(Box::new(app::StudioApp::new(cc, file)))))
}
