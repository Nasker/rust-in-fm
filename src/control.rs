//! FM command ring — the app-typed half of `control` (pattern copied from
//! the reference firmware's `control/queue_glue.rs`).

use rinsynth_fw::control::queue::{Consumer, Queue};

/// Block-boundary FM commands. Stub set — extend as the engine grows.
#[derive(Clone, Copy)]
pub enum FmCommand {
    Nop,
    /// Named engine parameter index + value.
    Param(u8, f32),
    /// User polyphony ceiling.
    VoiceCap(u8),
    /// Global tempo in BPM.
    Bpm(f32),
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
