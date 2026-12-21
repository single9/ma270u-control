//! 在背景執行緒讀寫螢幕，讓介面不會卡住。

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::{Error, Result};
use gtk::glib;

use crate::controls;
use crate::monitor::{Monitor, Values};

/// 讀寫以外的工作。
pub enum Job {
    Read,
    Apply(Values),
    /// 讀取目前設定並存成情境
    Capture(String),
    /// 做完手上的工作後結束執行緒
    Stop,
}

/// 背景執行緒的一件工作。
enum Task {
    Write(&'static str, i32),
    Job(Job),
}

/// 背景執行緒回報的結果。
pub enum Event {
    Values(Values),
    Captured(String, Values),
    Failed(Error),
    /// 耗時的工作開始 (`true`) 或結束 (`false`)
    Busy(bool),
}

#[derive(Default)]
struct Tasks {
    /// 同一項目只保留最後的值，拖曳滑桿時不會塞住
    pending: Vec<(&'static str, i32)>,
    jobs: VecDeque<Job>,
}

/// 介面交給背景執行緒的工作。
#[derive(Default)]
pub struct Queue {
    tasks: Mutex<Tasks>,
    ready: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 寫入一個項目；還沒寫入的舊值會被取代。
    pub fn write(&self, name: &'static str, value: i32) {
        let mut t = self.lock();
        match t.pending.iter_mut().find(|(n, _)| *n == name) {
            Some(p) => p.1 = value,
            None => t.pending.push((name, value)),
        }
        self.ready.notify_one();
    }

    /// 排入寫入以外的工作。
    pub fn submit(&self, job: Job) {
        self.lock().jobs.push_back(job);
        self.ready.notify_one();
    }

    /// 是否還有沒寫入的值。
    #[cfg(test)]
    pub fn has_pending(&self) -> bool {
        !self.lock().pending.is_empty()
    }

    /// 還沒寫入的項目名稱。
    pub fn pending_names(&self) -> Vec<&'static str> {
        self.lock().pending.iter().map(|(name, _)| *name).collect()
    }

    /// 等待下一件工作；寫入優先於其他工作。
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

/// 耗時到需要顯示忙碌指示的工作；拖曳滑桿的快速寫入不算。
fn is_slow(task: &Task) -> bool {
    match task {
        Task::Job(Job::Read | Job::Apply(_) | Job::Capture(_)) => true,
        Task::Job(Job::Stop) => false,
        Task::Write(name, _) => matches!(*name, "mode" | "scale" | "temp" | "gamma" | "bi"),
    }
}

/// 決定重新讀取時要讀哪些項目。
pub type Reader = fn(&mut Monitor) -> Result<Values>;

fn perform(monitor: &mut Monitor, task: Task, read: Reader) -> Result<Option<Event>> {
    match task {
        Task::Write(name, value) => {
            monitor.write(controls::get(name), value)?;
            // 其他項目不會連帶改變別的設定，不必重新讀取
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

/// 沿用已開啟的連線；第一次使用或連線失效後才重新尋找螢幕。
fn connect(slot: &mut Option<Monitor>) -> Result<&mut Monitor> {
    match slot {
        Some(monitor) => Ok(monitor),
        None => Ok(slot.insert(Monitor::open()?)),
    }
}

/// 執行一件工作，回傳要通知介面的結果。
fn run(queue: &Queue, monitor: &mut Option<Monitor>, task: Task, read: Reader) -> Option<Event> {
    let is_read = matches!(task, Task::Job(Job::Read));
    match connect(monitor).and_then(|monitor| perform(monitor, task, read)) {
        Ok(event) => event,
        Err(e) => {
            if is_read {
                // 螢幕可能換了接孔，下次重新尋找
                *monitor = None;
            } else {
                // 寫入失敗，畫面要回到螢幕的實際值
                queue.submit(Job::Read);
            }
            Some(Event::Failed(e))
        }
    }
}

/// 逐一處理工作，直到收到 `Job::Stop` 或介面不再接收結果。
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

/// 啟動背景執行緒，並在介面執行緒逐一處理結果；`handle` 回傳 `false` 時停止。
/// 收到 `Job::Stop` 並做完其他工作後，會呼叫 `finish`。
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
