//! Running helper processes (ffmpeg) out of sight of the terminal.
//!
//! macOS Terminal names a window after the foreground process *and its
//! descendants* ("yamusiq ▸ ffmpeg"). A new session detaches the child from
//! the controlling terminal while preserving an owned `Child` handle so its
//! lifetime and PID cannot become stale.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command};

pub enum Proc {
    /// Owned child, optionally detached into its own session.
    Child(Child),
}

impl Proc {
    /// Spawns `cmd`; with `detached`, in its own session with no controlling
    /// terminal. Returns the owned process and its stdout, if piped.
    pub fn spawn(cmd: &mut Command, detached: bool) -> io::Result<(Proc, Option<ChildStdout>)> {
        if !detached {
            let mut child = cmd.spawn()?;
            let out = child.stdout.take();
            return Ok((Proc::Child(child), out));
        }
        // SAFETY: `setsid` is async-signal-safe and runs in the child before
        // exec. The process remains our waitable child; only its terminal is
        // detached, avoiding an orphan PID that could later be reused.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        let out = child.stdout.take();
        Ok((Proc::Child(child), out))
    }

    #[cfg(test)]
    pub fn id(&self) -> u32 {
        match self {
            Proc::Child(c) => c.id(),
        }
    }

    /// Stops the process (if still running) and reaps it when it is ours.
    pub fn kill(&mut self) {
        match self {
            Proc::Child(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// Reaps a finished child.
    pub fn reap(&mut self) {
        let Proc::Child(c) = self;
        let _ = c.wait();
    }

    /// Checks for completion without blocking.
    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        match self {
            Proc::Child(c) => c.try_wait(),
        }
    }
}
