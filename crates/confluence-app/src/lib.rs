//! Confluence's desktop GUI: the matrix, devices and clock health of a running
//! engine, drawn from a live `StateStore` copy; edits go through a worker
//! thread so the window never waits on the engine.

pub mod actions;
pub mod app;
pub mod app_icon;
pub mod arrange;
pub mod bays;
pub mod bridge;
pub mod commands;
pub mod devices;
pub mod devices_screen;
pub mod engine_launch;
pub mod faces;
pub mod file_dialog;
pub mod flow;
pub mod gear;
pub mod graph;
pub mod grid_view;
pub mod inspector;
pub mod matrix;
pub mod midi_monitor;
pub mod minimap;
pub mod names;
pub mod notify;
pub mod pairing_screen;
pub mod palette;
pub mod pending;
pub mod plugins;
pub mod prefs;
pub mod presets_menu;
pub mod rack;
pub mod rack_screen;
pub mod rack_view;
pub mod running_apps;
pub mod scenes;
pub mod scriptlets;
pub mod scripts;
pub mod settings;
pub mod shell;
pub mod skin;
pub mod soundboard;
pub mod stage;
pub mod theme;
pub mod zone;
