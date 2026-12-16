use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::flag;

use crate::config::{Config, Settings, Target};
use crate::monitor::{Event as MonitorEvent, Monitor};
use crate::probe::ProbeResult;
use crate::ui;

const POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Up,
    Down,
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub at: SystemTime,
    pub ok: bool,
    pub latency: Option<Duration>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WindowStats {
    pub total: usize,
    pub ok: usize,
    pub fail: usize,
    pub min: Option<Duration>,
    pub avg: Option<Duration>,
    pub max: Option<Duration>,
}

#[derive(Debug)]
pub struct TargetState {
    pub target: Target,
    pub history: VecDeque<Sample>,
    pub last_checked: Option<Instant>,
    pub total_checks: u64,
    pub total_ok: u64,
    pub last_success: Option<Instant>,
}

impl TargetState {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            history: VecDeque::new(),
            last_checked: None,
            total_checks: 0,
            total_ok: 0,
            last_success: None,
        }
    }

    pub fn apply(&mut self, result: ProbeResult, history_cap: usize) {
        let now = Instant::now();
        self.last_checked = Some(now);
        self.total_checks += 1;
        if result.ok {
            self.total_ok += 1;
            self.last_success = Some(now);
        }
        self.history.push_back(Sample {
            at: SystemTime::now(),
            ok: result.ok,
            latency: result.latency,
            error: result.error,
        });
        while self.history.len() > history_cap {
            self.history.pop_front();
        }
    }

    pub fn status(&self) -> Status {
        match self.history.back() {
            None => Status::Pending,
            Some(sample) if sample.ok => Status::Up,
            Some(_) => Status::Down,
        }
    }

    pub fn last_sample(&self) -> Option<&Sample> {
        self.history.back()
    }

    /// Uptime в процентах по хранимому окну истории.
    pub fn uptime_percent(&self) -> Option<f64> {
        let total = self.history.len();
        if total == 0 {
            return None;
        }
        let ok = self.history.iter().filter(|sample| sample.ok).count();
        Some(ok as f64 / total as f64 * 100.0)
    }

    /// Uptime в процентах за всё время работы.
    pub fn total_uptime_percent(&self) -> Option<f64> {
        if self.total_checks == 0 {
            return None;
        }
        Some(self.total_ok as f64 / self.total_checks as f64 * 100.0)
    }

    pub fn window_stats(&self) -> WindowStats {
        let mut stats = WindowStats {
            total: self.history.len(),
            ..Default::default()
        };
        let mut sum_ms = 0.0;
        let mut latency_count = 0usize;

        for sample in &self.history {
            if !sample.ok {
                continue;
            }
            stats.ok += 1;
            if let Some(latency) = sample.latency {
                stats.min = Some(stats.min.map_or(latency, |value| value.min(latency)));
                stats.max = Some(stats.max.map_or(latency, |value| value.max(latency)));
                sum_ms += latency.as_secs_f64() * 1000.0;
                latency_count += 1;
            }
        }
        stats.fail = stats.total - stats.ok;
        stats.avg = if latency_count > 0 {
            Some(Duration::from_secs_f64(
                sum_ms / latency_count as f64 / 1000.0,
            ))
        } else {
            None
        };
        stats
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    Help,
    Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Continue,
    Quit,
}

pub struct App {
    pub settings: Settings,
    pub targets: Vec<TargetState>,
    pub selected: usize,
    pub paused: bool,
    pub overlay: Option<Overlay>,
    pub started_at: Instant,
    monitor: Monitor,
}

impl App {
    pub fn new(config: Config) -> Result<Self, String> {
        let monitor = Monitor::start(
            &config.targets,
            config.settings.interval,
            config.settings.timeout,
        )?;
        Ok(Self::from_parts(config.settings, config.targets, monitor))
    }

    fn from_parts(settings: Settings, targets: Vec<Target>, monitor: Monitor) -> Self {
        Self {
            settings,
            targets: targets.into_iter().map(TargetState::new).collect(),
            selected: 0,
            paused: false,
            overlay: None,
            started_at: Instant::now(),
            monitor,
        }
    }

    /// Приложение без фоновых потоков — для тестов отрисовки.
    #[cfg(test)]
    pub(crate) fn new_for_test(config: Config) -> Self {
        let monitor = Monitor::start(&[], config.settings.interval, config.settings.timeout)
            .expect("запуск пустого монитора");
        Self::from_parts(config.settings, config.targets, monitor)
    }

    pub fn selected_state(&self) -> Option<&TargetState> {
        self.targets.get(self.selected)
    }

    /// Количество целей: (up, down, pending).
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut up = 0;
        let mut down = 0;
        let mut pending = 0;
        for state in &self.targets {
            match state.status() {
                Status::Up => up += 1,
                Status::Down => down += 1,
                Status::Pending => pending += 1,
            }
        }
        (up, down, pending)
    }

    pub fn drain_events(&mut self) {
        while let Ok(event) = self.monitor.events.try_recv() {
            match event {
                MonitorEvent::Result { index, result } => {
                    if let Some(state) = self.targets.get_mut(index) {
                        state.apply(result, self.settings.history);
                    }
                }
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return Action::Quit;
        }

        if self.overlay.is_some() {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?')
            ) {
                self.overlay = None;
            }
            return Action::Continue;
        }

        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.select_previous(),
            KeyCode::Down | KeyCode::Char('j') => self.select_next(),
            KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
            KeyCode::End | KeyCode::Char('G') => {
                if !self.targets.is_empty() {
                    self.selected = self.targets.len() - 1;
                }
            }
            KeyCode::Enter => self.overlay = Some(Overlay::Details),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('r') => self.monitor.check_now(self.selected),
            KeyCode::Char('R') => self.monitor.check_all(),
            KeyCode::Char('p') | KeyCode::Char(' ') => self.toggle_pause(),
            _ => {}
        }
        Action::Continue
    }

    fn select_previous(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.targets.len() - 1
        } else {
            self.selected - 1
        };
    }

    fn select_next(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.targets.len();
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if self.paused {
            self.monitor.pause();
        } else {
            self.monitor.resume();
        }
    }
}

pub fn run(config: Config) -> Result<(), String> {
    let terminate = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        flag::register(signal, Arc::clone(&terminate))
            .map_err(|e| format!("не удалось установить обработчик сигнала: {}", e))?;
    }

    let mut app = App::new(config)?;
    let mut terminal = ratatui::try_init()
        .map_err(|e| format!("не удалось инициализировать терминал (нужен интерактивный TTY): {}", e))?;
    let result = event_loop(&mut terminal, &mut app, &terminate);
    ratatui::restore();
    result
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    terminate: &AtomicBool,
) -> Result<(), String> {
    loop {
        if terminate.load(Ordering::Relaxed) {
            break;
        }

        app.drain_events();
        terminal
            .draw(|frame| ui::draw(frame, app))
            .map_err(|e| format!("ошибка отрисовки: {}", e))?;

        let has_input = event::poll(POLL_INTERVAL)
            .map_err(|e| format!("ошибка чтения ввода: {}", e))?;
        if has_input {
            loop {
                match event::read().map_err(|e| format!("ошибка чтения ввода: {}", e))? {
                    CrosstermEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        if app.handle_key(key) == Action::Quit {
                            return Ok(());
                        }
                    }
                    CrosstermEvent::Resize(_, _) => {}
                    _ => {}
                }
                if !event::poll(Duration::ZERO)
                    .map_err(|e| format!("ошибка чтения ввода: {}", e))?
                {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Target;
    use ratatui::crossterm::event::KeyEvent;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn config_with_targets(count: usize, history: usize) -> Config {
        Config {
            settings: Settings {
                interval: Duration::from_secs(1),
                timeout: Duration::from_millis(500),
                history,
            },
            targets: (0..count)
                .map(|i| Target {
                    name: format!("target-{}", i),
                    host: "127.0.0.1".into(),
                    port: None,
                })
                .collect(),
        }
    }

    #[test]
    fn selection_wraps_and_handles_empty() {
        let mut app = App::new_for_test(config_with_targets(3, 10));
        assert_eq!(app.selected, 0);
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.selected, 2);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected, 0);
        app.handle_key(key(KeyCode::End));
        assert_eq!(app.selected, 2);
        app.handle_key(key(KeyCode::Home));
        assert_eq!(app.selected, 0);

        let mut empty = App::new_for_test(config_with_targets(0, 10));
        assert_eq!(empty.handle_key(key(KeyCode::Down)), Action::Continue);
        assert_eq!(empty.selected, 0);
    }

    #[test]
    fn overlay_closes_before_quit() {
        let mut app = App::new_for_test(config_with_targets(2, 10));
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.overlay, Some(Overlay::Help));
        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), Action::Continue);
        assert_eq!(app.overlay, None);
        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn state_history_and_uptime() {
        let mut state = TargetState::new(Target {
            name: "t".into(),
            host: "127.0.0.1".into(),
            port: Some(80),
        });
        assert_eq!(state.status(), Status::Pending);
        assert_eq!(state.uptime_percent(), None);

        state.apply(
            ProbeResult::up(Some(Duration::from_millis(10))),
            2,
        );
        assert_eq!(state.status(), Status::Up);
        state.apply(ProbeResult::down("timeout"), 2);
        assert_eq!(state.status(), Status::Down);
        assert_eq!(state.uptime_percent(), Some(50.0));
        state.apply(
            ProbeResult::up(Some(Duration::from_millis(30))),
            2,
        );
        assert_eq!(state.history.len(), 2);
        assert_eq!(state.uptime_percent(), Some(50.0));
        assert_eq!(state.total_checks, 3);
        assert_eq!(state.total_ok, 2);
        let total = state.total_uptime_percent().unwrap();
        assert!((total - 200.0 / 3.0).abs() < 1e-9, "неожиданный uptime: {total}");

        let stats = state.window_stats();
        assert_eq!(stats.total, 2);
        assert_eq!(stats.ok, 1);
        assert_eq!(stats.fail, 1);
        assert_eq!(stats.min, Some(Duration::from_millis(30)));
        assert_eq!(stats.max, Some(Duration::from_millis(30)));
        assert_eq!(stats.avg, Some(Duration::from_millis(30)));
    }

    #[test]
    fn pause_toggles_flag() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Char('p')));
        assert!(app.paused);
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(!app.paused);
    }
}
