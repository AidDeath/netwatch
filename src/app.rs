use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::flag;

use crate::config::{self, Config, Settings, Target};
use crate::monitor::{Event as MonitorEvent, Monitor};
use crate::probe::ProbeResult;
use crate::route::{self, ROUTE_CACHE_TTL, RouteResult};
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

/// Однострочное поле ввода с курсором (позиция курсора — в символах).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TextField {
    pub value: String,
    pub cursor: usize,
}

impl TextField {
    pub fn new() -> Self {
        Self::default()
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_index)
            .map(|(index, _)| index)
            .unwrap_or(self.value.len())
    }

    fn char_len(&self) -> usize {
        self.value.chars().count()
    }

    pub fn insert(&mut self, c: char) {
        let index = self.byte_index(self.cursor);
        self.value.insert(index, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index(self.cursor);
        let start = self.byte_index(self.cursor - 1);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.char_len() {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.char_len());
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.char_len();
    }
}

/// Форма добавления новой цели, открытая поверх основного экрана.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddTargetForm {
    pub name: TextField,
    pub host: TextField,
    pub port: TextField,
    pub active: usize,
    pub error: Option<String>,
}

impl AddTargetForm {
    pub fn new() -> Self {
        Self {
            name: TextField::new(),
            host: TextField::new(),
            port: TextField::new(),
            active: 0,
            error: None,
        }
    }

    fn active_field_mut(&mut self) -> &mut TextField {
        match self.active {
            0 => &mut self.name,
            1 => &mut self.host,
            _ => &mut self.port,
        }
    }

    fn next_field(&mut self) {
        self.active = (self.active + 1) % 3;
        self.error = None;
    }

    fn previous_field(&mut self) {
        self.active = (self.active + 2) % 3;
        self.error = None;
    }
}

#[derive(Debug, Clone)]
pub struct RouteEntry {
    pub result: Option<RouteResult>,
    pub loading: bool,
    pub last_attempt: Option<Instant>,
}

impl RouteEntry {
    fn new() -> Self {
        Self {
            result: None,
            loading: false,
            last_attempt: None,
        }
    }
}

struct RouteEvent {
    index: usize,
    result: RouteResult,
}

pub struct App {
    pub settings: Settings,
    pub targets: Vec<TargetState>,
    pub selected: usize,
    pub paused: bool,
    pub overlay: Option<Overlay>,
    pub add_form: Option<AddTargetForm>,
    pub routes: HashMap<usize, RouteEntry>,
    pub started_at: Instant,
    pub config_path: PathBuf,
    monitor: Monitor,
    route_tx: Sender<RouteEvent>,
    route_rx: Receiver<RouteEvent>,
}

impl App {
    pub fn new(config: Config, config_path: PathBuf) -> Result<Self, String> {
        let monitor = Monitor::start(
            &config.targets,
            config.settings.interval,
            config.settings.timeout,
        )?;
        Ok(Self::from_parts(
            config.settings,
            config.targets,
            config_path,
            monitor,
        ))
    }

    fn from_parts(
        settings: Settings,
        targets: Vec<Target>,
        config_path: PathBuf,
        monitor: Monitor,
    ) -> Self {
        let (route_tx, route_rx) = mpsc::channel();
        Self {
            settings,
            targets: targets.into_iter().map(TargetState::new).collect(),
            selected: 0,
            paused: false,
            overlay: None,
            add_form: None,
            routes: HashMap::new(),
            started_at: Instant::now(),
            config_path,
            monitor,
            route_tx,
            route_rx,
        }
    }

    /// Приложение без фоновых потоков — для тестов отрисовки.
    #[cfg(test)]
    pub(crate) fn new_for_test(config: Config) -> Self {
        Self::new_for_test_with_path(config, PathBuf::from("/nonexistent/netwatch-test.toml"))
    }

    #[cfg(test)]
    pub(crate) fn new_for_test_with_path(config: Config, config_path: PathBuf) -> Self {
        let monitor = Monitor::start(&[], config.settings.interval, config.settings.timeout)
            .expect("запуск пустого монитора");
        Self::from_parts(config.settings, config.targets, config_path, monitor)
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

        while let Ok(update) = self.route_rx.try_recv() {
            let entry = self
                .routes
                .entry(update.index)
                .or_insert_with(RouteEntry::new);
            entry.result = Some(update.result);
            entry.loading = false;
            entry.last_attempt = Some(Instant::now());
        }
    }

    /// Запускает построение маршрута в фоне, если его ещё нет, он устарел
    /// или запрошено принудительное обновление. Уже идущий запрос не дублируется.
    pub fn ensure_route(&mut self, index: usize, force: bool) {
        if index >= self.targets.len() {
            return;
        }
        let should_start = match self.routes.get(&index) {
            Some(entry) if entry.loading => false,
            Some(entry) if !force => entry
                .last_attempt
                .map(|at| at.elapsed() >= ROUTE_CACHE_TTL)
                .unwrap_or(true),
            Some(_) => true,
            None => true,
        };
        if !should_start {
            return;
        }

        let now = Instant::now();
        let entry = self
            .routes
            .entry(index)
            .or_insert_with(RouteEntry::new);
        entry.loading = true;
        entry.last_attempt = Some(now);

        let host = self.targets[index].target.host.clone();
        let port = self.targets[index].target.port;
        let route_tx = self.route_tx.clone();
        std::thread::spawn(move || {
            let result = route::lookup(&host, port);
            let _ = route_tx.send(RouteEvent { index, result });
        });
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        let shortcut_key = normalize_shortcut_key(key);

        if shortcut_key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(
                shortcut_key.code,
                KeyCode::Char('c') | KeyCode::Char('C')
            )
        {
            return Action::Quit;
        }

        if self.add_form.is_some() {
            // В форме ввода буквы должны попадать в поле как есть, без
            // перевода раскладки в горячие клавиши.
            self.handle_add_form_key(key);
            return Action::Continue;
        }

        let key = shortcut_key;

        if let Some(overlay) = self.overlay {
            if overlay == Overlay::Details
                && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
            {
                self.ensure_route(self.selected, true);
                return Action::Continue;
            }
            if matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::Enter
                    | KeyCode::Char('q')
                    | KeyCode::Char('Q')
                    | KeyCode::Char('?')
            ) {
                self.overlay = None;
            }
            return Action::Continue;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') => return Action::Quit,
            KeyCode::Char('a') | KeyCode::Char('A') => {
                self.add_form = Some(AddTargetForm::new())
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('K') => self.select_previous(),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('J') => self.select_next(),
            KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
            KeyCode::End | KeyCode::Char('G') => {
                if !self.targets.is_empty() {
                    self.selected = self.targets.len() - 1;
                }
            }
            KeyCode::Enter => {
                if !self.targets.is_empty() {
                    self.overlay = Some(Overlay::Details);
                    self.ensure_route(self.selected, false);
                }
            }
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('r') => {
                if !self.targets.is_empty() {
                    self.monitor.check_now(self.selected);
                }
            }
            KeyCode::Char('R') => self.monitor.check_all(),
            KeyCode::Char('p') | KeyCode::Char('P') | KeyCode::Char(' ') => self.toggle_pause(),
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

    fn handle_add_form_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.add_form = None;
                return;
            }
            KeyCode::Enter => {
                self.submit_add_form();
                return;
            }
            _ => {}
        }

        let Some(form) = self.add_form.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Tab | KeyCode::Down => form.next_field(),
            KeyCode::BackTab | KeyCode::Up => form.previous_field(),
            KeyCode::Left => form.active_field_mut().move_left(),
            KeyCode::Right => form.active_field_mut().move_right(),
            KeyCode::Home => form.active_field_mut().move_home(),
            KeyCode::End => form.active_field_mut().move_end(),
            KeyCode::Backspace => {
                form.active_field_mut().backspace();
                form.error = None;
            }
            KeyCode::Delete => {
                form.active_field_mut().delete();
                form.error = None;
            }
            KeyCode::Char(c) => {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    || key.modifiers.contains(KeyModifiers::ALT)
                    || c.is_control()
                {
                    return;
                }
                if form.active == 2 {
                    if c.is_ascii_digit() && form.port.value.chars().count() < 5 {
                        form.port.insert(c);
                        form.error = None;
                    }
                } else {
                    form.active_field_mut().insert(c);
                    form.error = None;
                }
            }
            _ => {}
        }
    }

    fn submit_add_form(&mut self) {
        let Some(form) = self.add_form.as_ref() else {
            return;
        };
        let name = form.name.value.trim().to_string();
        let host = form.host.value.trim().to_string();
        let port_text = form.port.value.trim();
        let port = if port_text.is_empty() {
            None
        } else {
            match port_text.parse::<u16>() {
                Ok(port) if port > 0 => Some(port),
                _ => {
                    self.set_form_error("порт должен быть числом от 1 до 65535".into());
                    return;
                }
            }
        };

        let target = match config::validate_target(&name, &host, port) {
            Ok(target) => target,
            Err(error) => {
                self.set_form_error(error);
                return;
            }
        };

        if self
            .targets
            .iter()
            .any(|state| state.target.name == target.name)
        {
            self.set_form_error(format!("цель «{}» уже есть в списке", target.name));
            return;
        }

        if let Err(error) = config::append_target_to_file(&self.config_path, &target) {
            self.set_form_error(format!("не удалось сохранить: {}", error));
            return;
        }

        if let Err(error) = self.monitor.add_target(
            &target,
            self.settings.interval,
            self.settings.timeout,
            self.paused,
        ) {
            self.set_form_error(format!(
                "сохранено в файл, но не удалось запустить проверку: {}",
                error
            ));
            return;
        }

        self.targets.push(TargetState::new(target));
        self.selected = self.targets.len() - 1;
        self.add_form = None;
    }

    fn set_form_error(&mut self, message: String) {
        if let Some(form) = self.add_form.as_mut() {
            form.error = Some(message);
        }
    }
}

/// Переводит букву русской раскладки ЙЦУКЕН в соответствующую клавишу
/// английской QWERTY, сохраняя регистр. Нужна для горячих клавиш при
/// активной русской раскладке (например, й → q, ф → a, к → r, К → R).
fn map_ru_to_en(c: char) -> Option<char> {
    let lower = c.to_lowercase().next()?;
    let latin = match lower {
        'й' => 'q',
        'ц' => 'w',
        'у' => 'e',
        'к' => 'r',
        'е' => 't',
        'н' => 'y',
        'г' => 'u',
        'ш' => 'i',
        'щ' => 'o',
        'з' => 'p',
        'х' => '[',
        'ъ' => ']',
        'ф' => 'a',
        'ы' => 's',
        'в' => 'd',
        'а' => 'f',
        'п' => 'g',
        'р' => 'h',
        'о' => 'j',
        'л' => 'k',
        'д' => 'l',
        'ж' => ';',
        'э' => '\'',
        'я' => 'z',
        'ч' => 'x',
        'с' => 'c',
        'м' => 'v',
        'и' => 'b',
        'т' => 'n',
        'ь' => 'm',
        'б' => ',',
        'ю' => '.',
        '.' => '/',
        _ => return None,
    };
    Some(if c.is_uppercase() {
        latin.to_ascii_uppercase()
    } else {
        latin
    })
}

fn normalize_shortcut_key(key: KeyEvent) -> KeyEvent {
    match key.code {
        KeyCode::Char(c) => match map_ru_to_en(c) {
            Some(mapped) => KeyEvent::new(KeyCode::Char(mapped), key.modifiers),
            None => key,
        },
        _ => key,
    }
}

pub fn run(config: Config, config_path: PathBuf) -> Result<(), String> {
    let terminate = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        flag::register(signal, Arc::clone(&terminate))
            .map_err(|e| format!("не удалось установить обработчик сигнала: {}", e))?;
    }

    let mut app = App::new(config, config_path)?;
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

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
    }

    fn temp_config_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "netwatch-app-test-{}-{}-{}.toml",
            tag,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn text_field_editing() {
        let mut field = TextField::new();
        for ch in "Привет".chars() {
            field.insert(ch);
        }
        assert_eq!(field.value, "Привет");
        assert_eq!(field.cursor, 6);

        field.move_home();
        field.delete();
        assert_eq!(field.value, "ривет");
        assert_eq!(field.cursor, 0);

        field.move_end();
        field.backspace();
        assert_eq!(field.value, "риве");
        assert_eq!(field.cursor, 4);

        field.move_left();
        field.insert('X');
        assert_eq!(field.value, "ривXе");
        assert_eq!(field.cursor, 4);

        field.move_right();
        field.move_right();
        assert_eq!(field.cursor, 5);
        field.backspace();
        assert_eq!(field.value, "ривX");
        assert_eq!(field.cursor, 4);
    }

    #[test]
    fn add_form_navigates_fields_and_accepts_input() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.add_form, Some(AddTargetForm::new()));

        type_text(&mut app, "Веб");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "example.com");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "44x3");
        app.handle_key(key(KeyCode::BackTab));

        let form = app.add_form.as_ref().unwrap();
        assert_eq!(form.name.value, "Веб");
        assert_eq!(form.host.value, "example.com");
        assert_eq!(form.port.value, "443");
        assert_eq!(form.active, 1);

        app.handle_key(key(KeyCode::Esc));
        assert!(app.add_form.is_none());
        assert_eq!(app.targets.len(), 1);
    }

    #[test]
    fn add_form_shows_validation_errors() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Char('a')));
        app.handle_key(key(KeyCode::Enter));
        assert!(app
            .add_form
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("пустое имя"));

        // Дубликат имени из уже отслеживаемых целей (target-0).
        type_text(&mut app, "target-0");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "127.0.0.1");
        app.handle_key(key(KeyCode::Enter));
        let form = app.add_form.as_ref().unwrap();
        assert!(form.error.as_deref().unwrap().contains("уже есть"));
        assert_eq!(app.targets.len(), 1);
    }

    #[test]
    fn add_form_saves_target_to_file_and_adds_row() {
        let path = temp_config_path("add");
        let contents = "[settings]\ninterval = \"5s\"\ntimeout = \"2s\"\nhistory = 10\n\n[[targets]]\nname = \"old\"\nhost = \"127.0.0.1\"\n";
        std::fs::write(&path, contents).unwrap();
        let config = Config::from_toml(contents).unwrap();
        let mut app = App::new_for_test_with_path(config, path.clone());

        assert_eq!(app.handle_key(key(KeyCode::Char('a'))), Action::Continue);
        type_text(&mut app, "Новая цель");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "127.0.0.1");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "65536");
        app.handle_key(key(KeyCode::Enter));
        assert!(app
            .add_form
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("65535"));
        assert_eq!(app.targets.len(), 1);

        for _ in 0..5 {
            app.handle_key(key(KeyCode::Backspace));
        }
        app.handle_key(key(KeyCode::Enter));

        assert!(app.add_form.is_none());
        assert_eq!(app.targets.len(), 2);
        assert_eq!(app.selected, 1);
        assert_eq!(app.targets[1].target.name, "Новая цель");
        assert_eq!(app.targets[1].target.host, "127.0.0.1");
        assert_eq!(app.targets[1].target.port, None);

        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.settings.history, 10);
        assert_eq!(saved.targets.len(), 2);
        assert_eq!(saved.targets[0].name, "old");
        assert_eq!(saved.targets[1].name, "Новая цель");
        assert_eq!(saved.targets[1].host, "127.0.0.1");
        assert_eq!(saved.targets[1].port, None);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn add_form_reports_save_error_and_keeps_form() {
        let mut app =
            App::new_for_test_with_path(config_with_targets(1, 10), std::env::temp_dir());
        app.handle_key(key(KeyCode::Char('a')));
        type_text(&mut app, "Новая цель");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "127.0.0.1");
        app.handle_key(key(KeyCode::Enter));

        let form = app.add_form.as_ref().expect("форма должна остаться открытой");
        let error = form.error.as_deref().expect("нужна ошибка сохранения");
        assert!(error.contains("не удалось сохранить"), "{error}");
        assert_eq!(form.name.value, "Новая цель");
        assert_eq!(form.host.value, "127.0.0.1");
        assert_eq!(app.targets.len(), 1);
    }

    #[test]
    fn drain_events_updates_route_cache() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.routes.insert(
            0,
            RouteEntry {
                result: None,
                loading: true,
                last_attempt: Some(Instant::now()),
            },
        );
        app.route_tx
            .send(RouteEvent {
                index: 0,
                result: RouteResult {
                    destination: Some("1.1.1.1".into()),
                    hops: vec![],
                    tool: Some("tracepath".into()),
                    error: None,
                },
            })
            .unwrap();
        app.drain_events();

        let entry = app.routes.get(&0).unwrap();
        assert!(!entry.loading);
        assert_eq!(
            entry.result.as_ref().unwrap().destination.as_deref(),
            Some("1.1.1.1")
        );
    }

    #[test]
    fn empty_app_ignores_details_and_check_keys() {
        let mut app = App::new_for_test(config_with_targets(0, 10));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, None);
        assert!(app.routes.is_empty());
        assert_eq!(app.handle_key(key(KeyCode::Char('r'))), Action::Continue);
        assert_eq!(app.handle_key(key(KeyCode::Char('?'))), Action::Continue);
        assert_eq!(app.overlay, Some(Overlay::Help));
    }

    #[test]
    fn add_form_adds_first_target_to_empty_config_file() {
        let path = temp_config_path("first");
        std::fs::write(&path, "").unwrap();
        let config = Config::from_toml("").unwrap();
        let mut app = App::new_for_test_with_path(config, path.clone());
        assert!(app.targets.is_empty());

        app.handle_key(key(KeyCode::Char('a')));
        type_text(&mut app, "Шлюз");
        app.handle_key(key(KeyCode::Tab));
        type_text(&mut app, "10.8.0.1");
        app.handle_key(key(KeyCode::Enter));

        assert!(app.add_form.is_none());
        assert_eq!(app.targets.len(), 1);
        assert_eq!(app.selected, 0);
        assert_eq!(app.targets[0].target.name, "Шлюз");
        assert_eq!(app.targets[0].target.host, "10.8.0.1");

        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.targets.len(), 1);
        assert_eq!(saved.targets[0].name, "Шлюз");
        assert_eq!(saved.targets[0].host, "10.8.0.1");
        assert_eq!(saved.targets[0].port, None);
        assert!(std::fs::read_to_string(&path).unwrap().contains("[[targets]]"));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn opening_details_starts_route_lookup_without_duplicates() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Some(Overlay::Details));
        let entry = app.routes.get(&0).expect("маршрут должен запрашиваться");
        assert!(entry.loading);
        let first_attempt = entry.last_attempt;

        app.ensure_route(0, false);
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.routes.get(&0).unwrap().last_attempt, first_attempt);

        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.overlay, None);
    }

    #[test]
    #[ignore = "требует traceroute или tracepath"]
    fn route_lookup_completes_for_localhost() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Enter));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.drain_events();
            if let Some(entry) = app.routes.get(&0) {
                if !entry.loading {
                    let result = entry.result.as_ref().expect("результат маршрута");
                    assert!(result.error.is_none(), "ошибка: {:?}", result.error);
                    assert!(!result.hops.is_empty());
                    break;
                }
            }
            assert!(Instant::now() < deadline, "маршрут не пришёл за 5 с");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn maps_russian_layout_letters_to_qwerty() {
        assert_eq!(map_ru_to_en('й'), Some('q'));
        assert_eq!(map_ru_to_en('Й'), Some('Q'));
        assert_eq!(map_ru_to_en('к'), Some('r'));
        assert_eq!(map_ru_to_en('К'), Some('R'));
        assert_eq!(map_ru_to_en('ф'), Some('a'));
        assert_eq!(map_ru_to_en('з'), Some('p'));
        assert_eq!(map_ru_to_en('е'), Some('t'));
        assert_eq!(map_ru_to_en('с'), Some('c'));
        assert_eq!(map_ru_to_en('л'), Some('k'));
        assert_eq!(map_ru_to_en('о'), Some('j'));
        assert_eq!(map_ru_to_en('п'), Some('g'));
        assert_eq!(map_ru_to_en('П'), Some('G'));
        assert_eq!(map_ru_to_en('q'), None);
        assert_eq!(map_ru_to_en('ё'), None);
    }

    #[test]
    fn russian_layout_shortcuts_work() {
        let mut app = App::new_for_test(config_with_targets(3, 10));

        app.handle_key(key(KeyCode::Char('ф'))); // a — добавить
        assert!(app.add_form.is_some());
        app.handle_key(key(KeyCode::Esc));
        assert!(app.add_form.is_none());

        app.handle_key(key(KeyCode::Char('л'))); // k — вверх
        assert_eq!(app.selected, 2);
        app.handle_key(key(KeyCode::Char('о'))); // j — вниз
        assert_eq!(app.selected, 0);
        app.handle_key(key(KeyCode::Char('П'))); // G — в конец
        assert_eq!(app.selected, 2);
        app.handle_key(key(KeyCode::Char('п'))); // g — в начало
        assert_eq!(app.selected, 0);

        app.handle_key(key(KeyCode::Char('з'))); // p — пауза
        assert!(app.paused);
        app.handle_key(key(KeyCode::Char('з')));
        assert!(!app.paused);

        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.overlay, Some(Overlay::Help));
        assert_eq!(
            app.handle_key(key(KeyCode::Char('й'))), // q — закрыть справку
            Action::Continue
        );
        assert_eq!(app.overlay, None);
        assert_eq!(
            app.handle_key(key(KeyCode::Char('й'))), // q — выход
            Action::Quit
        );
    }

    #[test]
    fn russian_ctrl_c_quits() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('с'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(
            app.handle_key(KeyEvent::new(KeyCode::Char('С'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn russian_letters_are_typed_in_add_form_and_refresh_details() {
        let mut app = App::new_for_test(config_with_targets(1, 10));
        app.handle_key(key(KeyCode::Char('ф'))); // a — открыть форму
        type_text(&mut app, "й");
        let form = app.add_form.as_ref().unwrap();
        assert_eq!(form.name.value, "й");
        assert_eq!(form.name.cursor, 1);
        assert!(app.add_form.is_some());
        app.handle_key(key(KeyCode::Esc));

        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.overlay, Some(Overlay::Details));
        app.handle_key(key(KeyCode::Char('е'))); // t — обновить маршрут, не закрывая окно
        assert_eq!(app.overlay, Some(Overlay::Details));
        assert!(app.routes.get(&0).is_some());
        app.handle_key(key(KeyCode::Char('й'))); // q — закрыть подробности
        assert_eq!(app.overlay, None);
    }
}
