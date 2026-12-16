use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::Target;
use crate::probe::{self, ProbeResult};

#[derive(Debug, Clone, Copy)]
pub enum Command {
    CheckNow,
    Pause,
    Resume,
}

#[derive(Debug)]
pub enum Event {
    Result { index: usize, result: ProbeResult },
}

/// Запускает по потоку на каждую цель и доставляет результаты в канал событий.
pub struct Monitor {
    pub events: Receiver<Event>,
    event_tx: Sender<Event>,
    workers: Vec<Sender<Command>>,
}

impl Monitor {
    pub fn start(targets: &[Target], interval: Duration, timeout: Duration) -> Result<Self, String> {
        let (event_tx, event_rx) = mpsc::channel();
        let mut workers = Vec::with_capacity(targets.len());

        for (index, target) in targets.iter().enumerate() {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            let target = target.clone();
            let event_tx = event_tx.clone();
            thread::Builder::new()
                .name(format!("netwatch-{}", index))
                .spawn(move || {
                    worker_loop(index, target, interval, timeout, false, cmd_rx, event_tx);
                })
                .map_err(|e| format!("не удалось запустить поток проверки: {}", e))?;
            workers.push(cmd_tx);
        }

        Ok(Self {
            events: event_rx,
            event_tx,
            workers,
        })
    }

    /// Запускает поток проверки для новой цели. Индекс цели равен её позиции
    /// в списке воркеров (он же индекс в массиве целей приложения).
    pub fn add_target(
        &mut self,
        target: &Target,
        interval: Duration,
        timeout: Duration,
        paused: bool,
    ) -> Result<usize, String> {
        let index = self.workers.len();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let target = target.clone();
        let event_tx = self.event_tx.clone();
        thread::Builder::new()
            .name(format!("netwatch-{}", index))
            .spawn(move || {
                worker_loop(index, target, interval, timeout, paused, cmd_rx, event_tx);
            })
            .map_err(|e| format!("не удалось запустить поток проверки: {}", e))?;
        self.workers.push(cmd_tx);
        Ok(index)
    }

    pub fn check_now(&self, index: usize) {
        if let Some(tx) = self.workers.get(index) {
            let _ = tx.send(Command::CheckNow);
        }
    }

    pub fn check_all(&self) {
        for tx in &self.workers {
            let _ = tx.send(Command::CheckNow);
        }
    }

    pub fn pause(&self) {
        for tx in &self.workers {
            let _ = tx.send(Command::Pause);
        }
    }

    pub fn resume(&self) {
        for tx in &self.workers {
            let _ = tx.send(Command::Resume);
        }
    }
}

fn worker_loop(
    index: usize,
    target: Target,
    interval: Duration,
    timeout: Duration,
    initial_paused: bool,
    cmd_rx: Receiver<Command>,
    event_tx: Sender<Event>,
) {
    let mut paused = initial_paused;
    let mut next_due = Instant::now();

    loop {
        if !paused && Instant::now() >= next_due {
            if !run_check(index, &target, timeout, &event_tx) {
                break;
            }
            next_due = Instant::now() + interval;
        }

        let first_cmd = if paused {
            match cmd_rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        } else {
            let wait = next_due.saturating_duration_since(Instant::now());
            match cmd_rx.recv_timeout(wait) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };

        let mut pending = vec![first_cmd];
        while let Ok(cmd) = cmd_rx.try_recv() {
            pending.push(cmd);
        }

        for cmd in pending {
            match cmd {
                Command::Pause => paused = true,
                Command::Resume => {
                    paused = false;
                    next_due = Instant::now();
                }
                Command::CheckNow => {
                    if !run_check(index, &target, timeout, &event_tx) {
                        return;
                    }
                    next_due = Instant::now() + interval;
                }
            }
        }
    }
}

fn run_check(index: usize, target: &Target, timeout: Duration, event_tx: &Sender<Event>) -> bool {
    let result = probe::check(&target.host, target.port, timeout);
    event_tx.send(Event::Result { index, result }).is_ok()
}
