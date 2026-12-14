//! FM command ring — the app-typed half of `control` (pattern copied from
//! the reference firmware's `control/queue_glue.rs`).

use rinsynth_fm::{Dx7Voice, FmParam};
use rinsynth_fw::control::queue::{Consumer, Queue};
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
