use std::future::pending;

use anyhow::Result;
use futures_util::FutureExt;
use tokio::process::Child;
use tokio::signal::unix::{signal, Signal, SignalKind};

use crate::agents::launch::Exit;

pub enum Got {
    /// `SIGINT` / `SIGQUIT`: the terminal delivered it to the agent as well.
    Agents(i32),
    /// `SIGTERM` / `SIGHUP`: the launch is being told to stop.
    Stop(i32),
}

impl Got {
    /// The same signal, arriving before the agent started.
    pub fn cancelled(self) -> Exit {
        match self {
            Got::Agents(n) | Got::Stop(n) => Exit::Signal(n),
        }
    }
}

/// One stream per signal the launch must outlive. A signal that was already ignored
/// when the launch started (`nohup`, a background job of a script) stays ignored: no
/// handler is installed, and the agent inherits the same.
pub struct Signals {
    interrupt: Option<Signal>,
    quit: Option<Signal>,
    terminate: Option<Signal>,
    hangup: Option<Signal>,
}

fn ignored(signal: libc::c_int) -> bool {
    // SAFETY: a null new action only reads the current disposition into `old`.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut old) == 0 && old.sa_sigaction == libc::SIG_IGN
    }
}

fn stream(number: libc::c_int, kind: SignalKind) -> Result<Option<Signal>> {
    Ok(if ignored(number) { None } else { Some(signal(kind)?) })
}

async fn recv(stream: &mut Option<Signal>) {
    match stream {
        Some(stream) => {
            stream.recv().await;
        }
        None => pending().await,
    }
}

impl Signals {
    /// Handlers, not "ignore": a handler is reset in the child, so the agent keeps its
    /// own Ctrl-C.
    pub fn install() -> Result<Self> {
        Ok(Self {
            interrupt: stream(libc::SIGINT, SignalKind::interrupt())?,
            quit: stream(libc::SIGQUIT, SignalKind::quit())?,
            terminate: stream(libc::SIGTERM, SignalKind::terminate())?,
            hangup: stream(libc::SIGHUP, SignalKind::hangup())?,
        })
    }

    pub async fn next(&mut self) -> Got {
        tokio::select! {
            _ = recv(&mut self.interrupt) => Got::Agents(libc::SIGINT),
            _ = recv(&mut self.quit) => Got::Agents(libc::SIGQUIT),
            _ = recv(&mut self.terminate) => Got::Stop(libc::SIGTERM),
            _ = recv(&mut self.hangup) => Got::Stop(libc::SIGHUP),
        }
    }

    /// A signal that already arrived, without waiting for one.
    pub fn arrived(&mut self) -> Option<Got> {
        self.next().now_or_never()
    }
}

/// Pass a stop signal on to the agent, which a signal sent to the launch alone
/// (`kill`, a service manager) never reached.
pub fn forward(child: &Child, signal: i32) {
    if let Some(pid) = child.id() {
        // SAFETY: the pid is this launch's own child, still unreaped while `child` holds it.
        unsafe {
            libc::kill(pid as libc::pid_t, signal);
        }
    }
}

/// Leave the way the signal would have ended the launch, so a shell loop around it
/// stops on Ctrl-C; `128 + n` for a signal that is not safe to raise again.
pub fn leave_by(signal: i32) -> ! {
    if [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].contains(&signal) {
        // SAFETY: restoring the default action and raising a signal on this process.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    std::process::exit(128 + signal)
}
