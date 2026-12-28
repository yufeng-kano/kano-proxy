use anyhow::Result;
use futures_util::FutureExt;
use tokio::process::Child;
use tokio::signal::windows::{ctrl_break, ctrl_c, CtrlBreak, CtrlC};

use crate::agents::launch::Exit;

#[allow(dead_code)]
pub enum Got {
    /// Ctrl-C / Ctrl-Break: the console delivered it to the agent as well.
    Agents(i32),
    /// Never produced on Windows: there is no signal that asks the launch alone to stop.
    Stop(i32),
}

impl Got {
    pub fn cancelled(self) -> Exit {
        Exit::Code(130)
    }
}

pub struct Signals {
    ctrl_c: CtrlC,
    ctrl_break: CtrlBreak,
}

impl Signals {
    pub fn install() -> Result<Self> {
        Ok(Self { ctrl_c: ctrl_c()?, ctrl_break: ctrl_break()? })
    }

    pub async fn next(&mut self) -> Got {
        tokio::select! {
            _ = self.ctrl_c.recv() => Got::Agents(2),
            _ = self.ctrl_break.recv() => Got::Agents(2),
        }
    }

    pub fn arrived(&mut self) -> Option<Got> {
        self.next().now_or_never()
    }
}

pub fn forward(_child: &Child, _signal: i32) {}

pub fn leave_by(signal: i32) -> ! {
    std::process::exit(128 + signal)
}
