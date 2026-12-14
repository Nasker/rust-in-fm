//! FM command ring — the app-typed half of `control` (pattern copied from
//! the reference firmware's `control/queue_glue.rs`).

use rinsynth_fm::{Dx7Voice, FmParam};
use rinsynth_fw::control::queue::{Consumer, Queue};
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Block-boundary FM commands.
#[derive(Clone, Copy)]
pub enum FmCommand {
    Nop,
    /// Engine parameter update (op-scoped params carry the op index).
    Param(FmParam, f32),
}

const CMD_RING_CAP: usize = 256; // power of two
static COMMANDS: Queue<FmCommand, CMD_RING_CAP> = Queue::new(FmCommand::Nop);

pub type CommandReceiver = Consumer<'static, FmCommand, CMD_RING_CAP>;

pub fn command_receiver() -> Option<CommandReceiver> {
    COMMANDS.take_consumer()
}

/// Enqueue from a non-real-time producer. A full queue rejects the command.
pub fn push_cmd(cmd: FmCommand) {
    COMMANDS.push(cmd);
}

pub fn dropped_commands() -> usize {
    COMMANDS.dropped()
}

// ---------------------------------------------------------------------------
// .syx upload mailbox — web task produces, audio task consumes/owns the bank
// ---------------------------------------------------------------------------

/// Voices parsed from a `POST /syx` bulk dump, waiting to be appended to
/// the audio task's bank. One slot: a second upload replaces a pending one.
static UPLOAD_BANK: Mutex<Option<Vec<Dx7Voice>>> = Mutex::new(None);

/// Called from the HTTP handler (web task) after a successful parse.
pub fn set_uploaded_bank(voices: Vec<Dx7Voice>) {
    if let Ok(mut g) = UPLOAD_BANK.lock() {
        *g = Some(voices);
    }
}

/// Drained once per audio block; `Some` extends the engine-side bank.
pub fn take_uploaded_bank() -> Option<Vec<Dx7Voice>> {
    UPLOAD_BANK.lock().ok().and_then(|mut g| g.take())
}

// ---------------------------------------------------------------------------
// OLED mirror mailboxes — audio task publishes, UI task consumes
// ---------------------------------------------------------------------------

/// Last published values for the 18 OLED parameter rows, plus the live
/// patch's legacy-routing marker and a sequence counter. Kept app-side (not
/// in `rinsynth-fw`) because the row layout is FM-specific.
static UI_ROWS: Mutex<([f32; 18], Option<u8>, u32)> = Mutex::new(([0.0; 18], None, 0));

/// Publish the current display-row mirror after an engine mutation.
pub fn publish_ui_rows(rows: &[f32; 18], legacy_alg: Option<u8>) {
    if let Ok(mut g) = UI_ROWS.lock() {
        g.0 = *rows;
        g.1 = legacy_alg;
        g.2 = g.2.wrapping_add(1);
    }
}

/// Read the latest mirror; the caller compares the returned sequence number
/// with the last one it applied.
pub fn take_ui_rows() -> Option<([f32; 18], Option<u8>, u32)> {
    UI_ROWS.lock().ok().map(|g| *g)
}

/// Uploaded `.syx` voices appended to the audio task's live bank. The UI owns
/// only a boot-time clone, so the audio task mirrors the appended tail here
/// to let the OLED address web-uploaded presets safely.
static UI_EXTRA_BANK: Mutex<Vec<Dx7Voice>> = Mutex::new(Vec::new());
static UI_EXTRA_BANK_LEN: AtomicUsize = AtomicUsize::new(0);

pub fn set_ui_extra_bank(voices: &[Dx7Voice]) {
    if let Ok(mut g) = UI_EXTRA_BANK.lock() {
        *g = voices.to_vec();
        UI_EXTRA_BANK_LEN.store(g.len(), Ordering::Release);
    }
}

/// Cheap change check for the UI tick; clone the tail only when this differs.
pub fn ui_extra_bank_len() -> usize {
    UI_EXTRA_BANK_LEN.load(Ordering::Acquire)
}

pub fn ui_extra_bank_snapshot() -> Vec<Dx7Voice> {
    UI_EXTRA_BANK
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}
