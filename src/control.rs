//! FM command ring — the app-typed half of `control` (pattern copied from
//! the reference firmware's `control/queue_glue.rs`).

use rinsynth_fm::FmParam;
use rinsynth_fw::control::queue::{Consumer, Queue};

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
