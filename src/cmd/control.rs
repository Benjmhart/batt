//! pause, play, play_toggle, skip, stop, rewind, ffwd, seek, volume, volumeup, volumedown, volumemute (17.5).

use super::{Global, UserError, select_device};
use crate::cli::ControlCommand;
use batt::controller::Controller;
use batt::discovery;

pub fn run(global: &Global, args: &ControlCommand) -> Result<(), UserError> {
    let fail = |e: &dyn std::fmt::Display| UserError(e.to_string());
    let desc = select_device(global)?;
    let device = discovery::find_device(desc.as_deref()).map_err(|e| fail(&e))?;
    // main builds no runtime (17.1), so each run has its own.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| fail(&e))?;
    rt.block_on(async {
        let c = Controller::connect(&device).await?;
        match args {
            ControlCommand::Pause => c.pause().await,
            ControlCommand::Play => c.play().await,
            ControlCommand::PlayToggle => c.play_toggle().await,
            ControlCommand::Skip => c.skip().await,
            ControlCommand::Stop { force } => c.stop(*force).await,
            ControlCommand::Rewind { time } => c.rewind(*time).await,
            ControlCommand::Ffwd { time } => c.ffwd(*time).await,
            ControlCommand::Seek { time } => c.seek(*time).await,
            ControlCommand::Volume { level } => c.volume(*level).await,
            ControlCommand::Volumeup { delta } => c.volume_by(i16::from(*delta)).await,
            ControlCommand::Volumedown { delta } => c.volume_by(-i16::from(*delta)).await,
            ControlCommand::Volumemute { muted } => c.mute(*muted).await,
        }
    })
    .map_err(|e| fail(&e))
}
