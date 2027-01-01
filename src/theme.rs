//! Colours, sizes and motion: Knead's when it is there, else the wallpaper's,
//! else the defaults in bread-ui.

use serde_json::Value;
use slint::{ComponentHandle, Timer};

use crate::{MainWindow, Theme};

pub fn from_knead(window: &MainWindow, all: &Value) {
    bread_ui::apply_knead!(window.global::<Theme>(), all);
}

fn from_wallpaper(window: &MainWindow, all: &Value) {
    bread_ui::apply_wallpaper!(window.global::<Theme>(), all);
}

pub fn follow(window: &MainWindow) -> Option<Timer> {
    let knead = window.as_weak();
    let wallpaper = window.as_weak();
    bread_ui::follow!(
        move |all| {
            let window = knead.clone();
            let _ = window.upgrade_in_event_loop(move |window| from_knead(&window, &all));
        },
        move |all| {
            if let Some(window) = wallpaper.upgrade() {
                from_wallpaper(&window, &all);
            }
        }
    )
}
