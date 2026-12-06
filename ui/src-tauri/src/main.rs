//! FileOps Tauri UI binary entrypoint.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    fileops_ui_lib::run();
}
