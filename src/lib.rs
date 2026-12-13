//! Host-testable policies for the FM firmware.
//!
//! Shared framework pieces live in `rinsynth-fw`; this library adds the
//! FM command set and dispatch. ESP-IDF adapters come from
//! `rinsynth-esp32-hw`.

pub mod control;

// Re-exported so `rinsynth_fm_esp32::` paths mirror the reference firmware.
pub use rinsynth_fw::{midi_input, ui_navigation, usb_role};
