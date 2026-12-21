//! Read and write the monitor on a background thread so the UI does not freeze.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::{Error, Result};
use gtk::glib;

use crate::controls;
use crate::monitor::{Monitor, Values};

/// Work other than reading and writing.
pub enum Job {
    Read,
    Apply(Values),
    /// Read the current settings and save them as a profile
    Capture(String),
    /// Finish the pending work, then end the thread
    Stop,
}

/// One job for the background thread.
enum Task {
    Write(&'static str, i32),
    Job(Job),
}

/// Result reported by the background thread.
pub enum Event {
    Values(Values),
    Captured(String, Values),
    Failed(Error),
    /// A slow job started (`true`) or finished (`false`)
    Busy(bool),
}

#[derive(Default)]
struct Tasks {
    /// Only the last value per control is kept, so dragging a slider does not clog the queue
    pending: Vec<(&'static str, i32)>,
    jobs: VecDeque<Job>,
}

/// Jobs handed from the UI to the background thread.
#[derive(Default)]
pub struct Queue {
    tasks: Mutex<Tasks>,
    ready: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Write a control; an older value that has not been written yet is replaced.
    pub fn write(&self, name: &'static str, value: i32) {
        let mut t = self.lock();
        match t.pending.iter_mut().find(|(n, _)| *n == name) {
            Some(p) => p.1 = value,
            None => t.pending.push((name, value)),
        }
        self.ready.notify_one();
    }

    /// Queue work other than a write.
    pub fn submit(&self, job: Job) {
        self.lock().jobs.push_back(job);
        self.ready.notify_one();
    }

    /// Whether any values are still waiting to be written.
    #[cfg(test)]
    pub fn has_pending(&self) -> bool {
        !self.lock().pending.is_empty()
    }

    /// Names of the controls waiting to be written.
    pub fn pending_names(&self) -> Vec<&'static str> {
        self.lock().pending.iter().map(|(name, _)| *name).collect()
    }

    /// Wait for the next job; writes take priority over other work.
    fn next(&self) -> Task {
        let mut t = self.lock();
        loop {
            if !t.pending.is_empty() {
                let (name, value) = t.pending.remove(0);
                return Task::Write(name, value);
            }
            if let Some(job) = t.jobs.pop_front() {
                return Task::Job(job);
            }
            t = self.ready.wait(t).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Work slow enough to need a busy indicator; quick writes while dragging a slider do not count.
fn is_slow(task: &Task) -> bool {
    match task {
        Task::Job(Job::Read | Job::Apply(_) | Job::Capture(_)) => true,
        Task::Job(Job::Stop) => false,
        Task::Write(name, _) => matches!(*name, "mode" | "scale" | "temp" | "gamma" | "bi"),
    }
}

/// Decide which controls to read when reloading.
pub type Reader = fn(&mut Monitor) -> Result<Values>;

fn perform(monitor: &mut Monitor, task: Task, read: Reader) -> Result<Option<Event>> {
    match task {
        Task::Write(name, value) => {
            monitor.write(controls::get(name), value)?;
            // Other controls do not change any other setting, so no reload is needed
            if !matches!(name, "mode" | "temp" | "gamma" | "bi") {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(400));
        }
        Task::Job(Job::Read | Job::Stop) => {}
        Task::Job(Job::Apply(values)) => monitor.apply(&values)?,
        Task::Job(Job::Capture(name)) => {
            return Ok(Some(Event::Captured(name, monitor.capture()?)));
        }
    }
    Ok(Some(Event::Values(read(monitor)?)))
}

/// Reuse the open connection; search for the monitor only on first use or after the connection fails.
fn connect(slot: &mut Option<Monitor>) -> Result<&mut Monitor> {
    match slot {
        Some(monitor) => Ok(monitor),
        None => Ok(slot.insert(Monitor::open()?)),
    }
}

/// Run one job and return the results to report to the UI.
fn run(queue: &Queue, monitor: &mut Option<Monitor>, task: Task, read: Reader) -> Option<Event> {
    let is_read = matches!(task, Task::Job(Job::Read));
    match connect(monitor).and_then(|monitor| perform(monitor, task, read)) {
        Ok(event) => event,
        Err(e) => {
            if is_read {
                // The monitor may have moved to another port, so search again next time
                *monitor = None;
            } else {
                // The write failed, so the UI must go back to the monitor's actual value
                queue.submit(Job::Read);
            }
            Some(Event::Failed(e))
        }
    }
}

/// Process jobs one by one until `Job::Stop` arrives or the UI stops receiving results.
fn worker(queue: &Queue, events: &async_channel::Sender<Event>, read: Reader) {
    let mut monitor = None;
    loop {
        let task = queue.next();
        if matches!(task, Task::Job(Job::Stop)) {
            return;
        }
        let is_slow = is_slow(&task);
        if is_slow && events.send_blocking(Event::Busy(true)).is_err() {
            return;
        }
        if let Some(event) = run(queue, &mut monitor, task, read)
            && events.send_blocking(event).is_err()
        {
            return;
        }
        if is_slow && events.send_blocking(Event::Busy(false)).is_err() {
            return;
        }
    }
}

/// Start the background thread and handle its results on the UI thread; stop when `handle` returns `false`.
/// `finish` is called after `Job::Stop` is received and the other work is done.
pub fn start(
    queue: &Arc<Queue>,
    read: Reader,
    handle: impl Fn(Event) -> bool + 'static,
    finish: impl FnOnce() + 'static,
) {
    let (tx, rx) = async_channel::unbounded();
    let shared = queue.clone();
    thread::spawn(move || worker(&shared, &tx, read));
    glib::spawn_future_local(async move {
        while let Ok(event) = rx.recv().await {
            if !handle(event) {
                return;
            }
        }
        finish();
    });
    queue.submit(Job::Read);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_coalesces_and_prioritises_writes() {
        let q = Queue::default();
        q.submit(Job::Read);
        q.write("brightness", 1);
        q.write("contrast", 5);
        q.write("brightness", 9);
        assert!(matches!(q.next(), Task::Write("brightness", 9)));
        assert!(matches!(q.next(), Task::Write("contrast", 5)));
        assert!(matches!(q.next(), Task::Job(Job::Read)));
    }

    #[test]
    fn stop_waits_for_pending_writes() {
        let q = Queue::default();
        q.submit(Job::Stop);
        q.write("brightness", 9);
        assert_eq!(q.pending_names(), ["brightness"]);
        assert!(matches!(q.next(), Task::Write("brightness", 9)));
        assert!(!q.has_pending());
        assert!(matches!(q.next(), Task::Job(Job::Stop)));
    }

    #[test]
    fn only_slow_tasks_show_busy() {
        let jobs = [
            Job::Read,
            Job::Apply(Values::new()),
            Job::Capture("工作".into()),
        ];
        assert!(jobs.into_iter().all(|job| is_slow(&Task::Job(job))));
        for name in ["mode", "scale", "temp", "gamma", "bi"] {
            assert!(is_slow(&Task::Write(name, 0)), "{name}");
        }
        assert!(!is_slow(&Task::Write("brightness", 50)));
        assert!(!is_slow(&Task::Write("volume", 10)));
        assert!(!is_slow(&Task::Job(Job::Stop)));
    }
}
