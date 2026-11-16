//! Native 800 × 1280 boot-screen review without a Home Assistant connection.

use njorun_simulator::{RuntimeCommand, RuntimeEvent, ui};
use std::{error::Error, sync::mpsc};

fn main() -> Result<(), Box<dyn Error>> {
    let (_events_tx, events) = mpsc::sync_channel::<RuntimeEvent>(1);
    let (commands, _commands_rx) = mpsc::sync_channel::<RuntimeCommand>(1);
    ui::run(events, commands, 800, 1280)?;
    Ok(())
}
