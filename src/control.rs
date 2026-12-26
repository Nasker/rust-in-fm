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
    if !COMMANDS.push(cmd) {
        rinsynth_fw::control::note_cmd_drop();
    }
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

// ---------------------------------------------------------------------------
// User-bank persistence — uploaded .syx voices and web-stored patches live
// past reboots in /spiffs/ubank.bin (packed DX7 voices + category index).
// ---------------------------------------------------------------------------

/// Category table persisted voices can carry — the union of the factory
/// `FmPreset` categories, the .syx default, and the web "STORE" bucket.
/// Index 8 = "DX7", 9 = "USER". Order is part of the on-disk format.
pub const CATEGORIES: [&'static str; 10] = [
    "Bass", "Bell", "Brass", "Keys", "Lead", "Organ", "Pad", "Pluck", "DX7", "USER",
];
pub const CAT_DX7: u8 = 8;
pub const CAT_USER: u8 = 9;

/// Resolve a category name (case-insensitive) to its persisted index.
/// Unknown names fall back to "DX7" (what .syx uploads already land in).
pub fn category_index(name: &str) -> u8 {
    CATEGORIES
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name.trim()))
        .unwrap_or(CAT_DX7 as usize) as u8
}

/// Little-endian "U7B1" magic.
pub const UBANK_MAGIC: u32 = u32::from_le_bytes(*b"U7B1");
pub const UBANK_PATH: &str = "/spiffs/ubank.bin";

/// Serialize the user-bank tail: magic + u16 count + per voice
/// [128B packed DX7 voice | 1B category index].
pub fn encode_user_bank(voices: &[Dx7Voice]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + voices.len() * 129);
    out.extend_from_slice(&UBANK_MAGIC.to_le_bytes());
    out.extend_from_slice(&(voices.len() as u16).to_le_bytes());
    for v in voices {
        out.extend_from_slice(&rinsynth_fm::pack_voice(v));
        out.push(category_index(v.category));
    }
    out
}

/// Inverse of `encode_user_bank` — None on bad magic/truncation (caller
/// then simply boots on the factory bank; a corrupt file never wedges).
pub fn decode_user_bank(d: &[u8]) -> Option<Vec<Dx7Voice>> {
    if d.len() < 6 || d[..4] != UBANK_MAGIC.to_le_bytes() {
        return None;
    }
    let n = u16::from_le_bytes([d[4], d[5]]) as usize;
    if d.len() < 6 + n * 129 {
        return None;
    }
    Some(
        (0..n)
            .map(|i| {
                let off = 6 + i * 129;
                let mut v = rinsynth_fm::unpack_voice(&d[off..off + 128]);
                v.category = CATEGORIES[(d[off + 128] as usize).min(CATEGORIES.len() - 1)];
                v
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// Web /patch mirror — the audio task snapshots patch + FX state; the Core-0
// worker serializes the JSON (dtoa on the render core caused underrun
// crackle during slider drags). Mailbox holds the latest only, so drags
// coalesce naturally.
// ---------------------------------------------------------------------------

/// Snapshot of the engine's global FX units for the /patch mirror.
#[derive(Clone, Copy, Default)]
pub struct FxSnapshot {
    pub dist_on: u8,
    pub dist_type: u8,
    pub dist_drive: f32,
    pub dist_mix: f32,
    pub chorus_on: u8,
    pub chorus_rate: f32,
    pub chorus_depth: f32,
    pub chorus_mix: f32,
    pub delay_on: u8,
    pub delay_time: f32,
    pub delay_fb: f32,
    pub delay_mix: f32,
    pub reverb_on: u8,
    pub reverb_room: f32,
    pub reverb_damp: f32,
    pub reverb_mix: f32,
}

static UI_SNAPSHOT: Mutex<Option<(usize, Dx7Voice, FxSnapshot)>> = Mutex::new(None);

pub fn queue_ui_snapshot(idx: usize, patch: Dx7Voice, fx: FxSnapshot) {
    if let Ok(mut g) = UI_SNAPSHOT.lock() {
        *g = Some((idx, patch, fx));
    }
}

pub fn take_ui_snapshot() -> Option<(usize, Dx7Voice, FxSnapshot)> {
    UI_SNAPSHOT.lock().ok().and_then(|mut g| g.take())
}

/// Serialized user-bank blob waiting for the Core-0 save worker.
/// Flash writes suspend XIP — the worker waits for quiet before writing.
static SAVE_BANK: Mutex<Option<Vec<u8>>> = Mutex::new(None);

pub fn queue_bank_save(blob: Vec<u8>) {
    if let Ok(mut g) = SAVE_BANK.lock() {
        *g = Some(blob);
    }
}

pub fn take_bank_save() -> Option<Vec<u8>> {
    SAVE_BANK.lock().ok().and_then(|mut g| g.take())
}
