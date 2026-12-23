//! Stopping a long job from another thread.
//!
//! A job's thread calls [`Cancel::attach`] first. The loops of long work call [`check`],
//! which is an error once somebody called [`Cancel::stop`]; on any other thread it never is.
//! Where a program runs for the job, `stop` ends that too, with the programs it started.

use std::cell::RefCell;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{bail, Result};

thread_local! {
    static CURRENT: RefCell<Option<Arc<Cancel>>> = const { RefCell::new(None) };
}

#[derive(Debug, Default)]
pub struct Cancel {
    stopped: AtomicBool,
    /// The program that runs for the job now.
    child: Mutex<Option<u32>>,
}

impl Cancel {
    /// Makes this what [`check`] looks at on the calling thread, until the thread ends.
    pub fn attach(self: &Arc<Self>) {
        CURRENT.with(|c| *c.borrow_mut() = Some(self.clone()));
    }

    /// Asks the job to stop. It ends at its next [`check`].
    pub fn stop(&self) {
        // under the lock, so a program that starts now is either seen here or sees `stopped`
        let child = self.child();
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(pid) = *child {
            end_program(pid);
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn child(&self) -> MutexGuard<'_, Option<u32>> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn current() -> Option<Arc<Cancel>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// An error once the calling thread's job was asked to stop.
pub fn check() -> Result<()> {
    if current().is_some_and(|c| c.stopped()) {
        bail!("stopped");
    }
    Ok(())
}

/// Says that the job waits for the program `pid`, until the value is dropped. Drop it before
/// waiting for the program's exit code: after that, the number can be another program's.
pub(crate) struct Running(Option<Arc<Cancel>>);

pub(crate) fn running(pid: u32) -> Running {
    let c = current();
    if let Some(c) = &c {
        let mut child = c.child();
        *child = Some(pid);
        if c.stopped() {
            end_program(pid);
        }
    }
    Running(c)
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = &self.0 {
            *c.child() = None;
        }
    }
}

/// Ends a program that [`own_group`] started, and the programs it started.
fn end_program(pid: u32) {
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        c.creation_flags(crate::playtest::CREATE_NO_WINDOW);
        c
    };
    // ninja passes the signal on to its compilers, which have groups of their own
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("kill");
        c.args(["-TERM", "--", &format!("-{pid}")]);
        c
    };
    let _ = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Lets [`Cancel::stop`] reach the programs that `command` starts.
pub(crate) fn own_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn only_the_jobs_own_thread_stops() {
        let c = Arc::new(Cancel::default());
        let job = c.clone();
        let before_and_after = std::thread::spawn(move || {
            job.attach();
            let before = check().is_ok();
            job.stop();
            (before, check().is_ok())
        });
        assert_eq!(before_and_after.join().unwrap(), (true, false));
        assert!(c.stopped());
        assert!(check().is_ok());
    }

    /// A program that starts another one, which would run for a minute.
    fn slow() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo started& ping -n 60 127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo started; sleep 60; echo done"]);
            c
        }
    }

    #[test]
    fn stopping_ends_the_program_and_what_it_started() {
        let c = Arc::new(Cancel::default());
        let job = c.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = Instant::now();
        let run = std::thread::spawn(move || {
            job.attach();
            crate::playtest::run_logged(slow(), &mut |_| {
                let _ = tx.send(());
            })
        });
        rx.recv().unwrap();
        c.stop();
        // the output only ends when every program that writes to it has ended
        let e = run.join().unwrap().unwrap_err();
        assert_eq!(e.to_string(), "stopped");
        assert!(t.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn nothing_starts_in_a_stopped_job() {
        let job = Arc::new(Cancel::default());
        job.stop();
        let run = std::thread::spawn(move || {
            job.attach();
            crate::playtest::run_logged(slow(), &mut |_| panic!("it ran"))
        });
        assert!(run.join().unwrap().is_err());
    }
}
