use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Paragraph, Row, Table, TableState};
use unicode_width::UnicodeWidthChar;

use crate::app::{App, Overlay, Sample, Status, TargetState};
use crate::probe::format_timeout;

const MIN_WIDTH: u16 = 76;
const MIN_HEIGHT: u16 = 12;
const SPARK_LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const DETAILS_OVERLAY_WIDTH: u16 = 112;
const HELP_OVERLAY_WIDTH: u16 = 68;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = format!(
            "Терминал слишком мал: нужно минимум {}×{}, сейчас {}×{}.",
            MIN_WIDTH, MIN_HEIGHT, area.width, area.height
        );
        frame.render_widget(Paragraph::new(message).centered(), area);
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(5),
        Constraint::Length(1),
    ])
    .split(area);

    render_header(frame, chunks[0], app);
    render_table(frame, chunks[1], app);
    render_details(frame, chunks[2], app);
    render_footer(frame, chunks[3], app);

    if app.add_form.is_some() {
        render_add_overlay(frame, area, app);
    } else {
        match app.overlay {
            Some(Overlay::Help) => render_help_overlay(frame, area),
            Some(Overlay::Details) => render_details_overlay(frame, area, app),
            None => {}
        }
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let (up, down, pending) = app.counts();

    let mut spans = vec![
        Span::styled(
            " NETWATCH ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("● {} up", up),
            Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("● {} down", down),
            Style::new()
                .fg(if down > 0 { Color::Red } else { Color::Gray })
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if pending > 0 {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!("○ {} ожид.", pending),
            Style::new().fg(Color::Gray),
        ));
    }
    if app.paused {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            " ПАУЗА ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let right_text = format!(
        "интервал {}  ·  {}",
        format_duration_short(app.settings.interval),
        Local::now().format("%H:%M:%S")
    );
    let right_width = right_text.chars().count() as u16;
    let columns = Layout::horizontal([Constraint::Min(0), Constraint::Length(right_width)])
        .split(area);

    frame.render_widget(Paragraph::new(Line::from(spans)), columns[0]);
    frame.render_widget(
        Paragraph::new(right_text)
            .style(Style::new().fg(Color::Gray))
            .alignment(Alignment::Right),
        columns[1],
    );
}

fn render_table(frame: &mut Frame, area: Rect, app: &App) {
    if app.targets.is_empty() {
        render_empty_table(frame, area);
        return;
    }

    // border 2 + highlight 2 + spacing 6 + fixed columns 22
    let remaining = area
        .width
        .saturating_sub(2 + 2 + 6 + 22)
        .max(24) as usize;
    let name_width = (remaining * 30 / 100).max(8);
    let target_width = (remaining * 35 / 100).max(8);
    let history_width = remaining.saturating_sub(name_width + target_width).max(8);

    let widths = [
        Constraint::Length(2),
        Constraint::Length(name_width as u16),
        Constraint::Length(target_width as u16),
        Constraint::Length(4),
        Constraint::Length(9),
        Constraint::Length(7),
        Constraint::Min(history_width as u16),
    ];

    let header_style = Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD);
    let header = Row::new(vec![
        Cell::from(""),
        Cell::from("Цель"),
        Cell::from("Адрес"),
        Cell::from("Тип"),
        Cell::from(Line::from("Задержка").right_aligned()),
        Cell::from(Line::from("Uptime").right_aligned()),
        Cell::from("История"),
    ])
    .style(header_style);
    // Отступ под шапкой добавляем, только когда в таблице достаточно места,
    // чтобы на минимальной высоте терминала не пропадали строки целей.
    let header = if area.height >= 8 {
        header.bottom_margin(1)
    } else {
        header
    };

    let rows: Vec<Row> = app
        .targets
        .iter()
        .map(|state| build_row(state, history_width))
        .collect();

    let title = format!(" Цели · {} ", app.targets.len());
    let table = Table::new(rows, widths)
        .header(header)
        .block(
            Block::bordered()
                .title(Line::from(title).style(Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD)))
                .border_style(Style::new().fg(Color::DarkGray)),
        )
        .column_spacing(1)
        .highlight_symbol("▸ ")
        .row_highlight_style(
            Style::new()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );

    let selected = if app.targets.is_empty() {
        None
    } else {
        Some(app.selected)
    };
    let mut state = TableState::new().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_empty_table(frame: &mut Frame, area: Rect) {
    let block = Block::bordered()
        .title(
            Line::from(" Цели · 0 ")
                .style(Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD)),
        )
        .border_style(Style::new().fg(Color::DarkGray));
    let lines = vec![
        Line::from(Span::styled(
            "Целей пока нет",
            Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
        ))
        .centered(),
        Line::from(Span::styled(
            "Нажмите a, чтобы добавить ресурс для мониторинга.",
            Style::new().fg(Color::Gray),
        ))
        .centered(),
        Line::from(Span::styled(
            "или допишите [[targets]] в файл настроек и перезапустите.",
            Style::new().fg(Color::Gray),
        ))
        .centered(),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn build_row<'a>(state: &TargetState, history_width: usize) -> Row<'a> {
    let (symbol, symbol_style) = status_symbol_style(state.status());
    let last = state.last_sample();

    let (latency_text, latency_style) = match last {
        None => ("—".to_string(), Style::new().fg(Color::Gray)),
        Some(sample) if sample.ok => match sample.latency {
            Some(latency) => (format_latency(latency), Style::new().fg(Color::White)),
            None => ("—".to_string(), Style::new().fg(Color::Gray)),
        },
        Some(_) => ("—".to_string(), Style::new().fg(Color::Red)),
    };

    let (uptime_text, uptime_style) = match state.uptime_percent() {
        Some(percent) => (
            format_uptime(percent),
            Style::new().fg(uptime_color(percent)),
        ),
        None => ("—".to_string(), Style::new().fg(Color::Gray)),
    };

    Row::new(vec![
        Cell::new(Line::from(symbol).style(symbol_style)),
        Cell::from(state.target.name.clone()).style(Style::new().add_modifier(Modifier::BOLD)),
        Cell::from(state.target.address()).style(Style::new().fg(Color::Gray)),
        Cell::from(state.target.check_kind()).style(Style::new().fg(Color::Cyan)),
        Cell::new(Line::from(latency_text).right_aligned()).style(latency_style),
        Cell::new(Line::from(uptime_text).right_aligned()).style(uptime_style),
        Cell::new(history_line(state, history_width)),
    ])
    // Пустая строка между целями, чтобы спарклайны соседних строк
    // не сливались в один вертикальный график.
    .bottom_margin(1)
}

fn history_line(state: &TargetState, width: usize) -> Line<'static> {
    let samples: Vec<&Sample> = state.history.iter().rev().take(width).rev().collect();
    let padding = width.saturating_sub(samples.len());
    let max_ms = samples
        .iter()
        .filter(|sample| sample.ok)
        .filter_map(|sample| sample.latency)
        .map(|latency| latency.as_secs_f64() * 1000.0)
        .fold(0.0_f64, f64::max);

    let mut spans: Vec<Span<'static>> = Vec::new();
    if padding > 0 {
        spans.push(Span::raw(" ".repeat(padding)));
    }

    for sample in samples {
        if !sample.ok {
            spans.push(Span::styled(
                "✕".to_string(),
                Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
            ));
        } else if let Some(latency) = sample.latency {
            let ms = latency.as_secs_f64() * 1000.0;
            let ratio = if max_ms > 0.0 {
                (ms.max(0.001).ln_1p() / max_ms.max(0.001).ln_1p()).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let index = ((ratio * SPARK_LEVELS.len() as f64).ceil() as usize)
                .clamp(1, SPARK_LEVELS.len())
                - 1;
            spans.push(Span::styled(
                SPARK_LEVELS[index].to_string(),
                Style::new().fg(Color::Green),
            ));
        } else {
            spans.push(Span::styled(
                "·".to_string(),
                Style::new().fg(Color::Green),
            ));
        }
    }

    Line::from(spans)
}

fn render_details(frame: &mut Frame, area: Rect, app: &App) {
    let Some(state) = app.selected_state() else {
        let block = Block::bordered()
            .title(
                Line::from(" Выбрано ")
                    .style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            )
            .border_style(Style::new().fg(Color::DarkGray));
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Нажмите a, чтобы добавить первую цель.",
                Style::new().fg(Color::Gray),
            )))
            .block(block),
            area,
        );
        return;
    };

    let title = format!(" Выбрано: {} ", state.target.name);
    let block = Block::bordered()
        .title(Line::from(title).style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)))
        .border_style(Style::new().fg(Color::DarkGray));
    let dim = Style::new().fg(Color::Gray);

    let check_kind = if state.target.port.is_some() {
        "TCP connect"
    } else {
        "ICMP ping"
    };
    let checked_text = match state.last_checked {
        Some(at) => format!("проверено {}", format_ago(at.elapsed())),
        None => "ещё не проверялось".to_string(),
    };
    let first_line = Line::from(vec![
        Span::styled(state.target.address(), Style::new().fg(Color::White)),
        Span::styled(
            format!(
                "  ·  {}  ·  таймаут {}  ·  {}",
                check_kind,
                format_timeout(app.settings.timeout),
                checked_text
            ),
            dim,
        ),
    ]);

    let result_line = match state.last_sample() {
        None => Line::from(Span::styled("Ожидание первой проверки…", dim)),
        Some(sample) if sample.ok => {
            let mut spans = vec![Span::styled(
                "Успешно",
                Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
            )];
            if let Some(latency) = sample.latency {
                spans.push(Span::styled(
                    format!("  ·  {}", format_latency(latency)),
                    Style::new().fg(Color::White),
                ));
            }
            Line::from(spans)
        }
        Some(sample) => {
            let error = sample.error.as_deref().unwrap_or("неизвестная ошибка");
            Line::from(vec![
                Span::styled(
                    "Ошибка: ",
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::styled(error.to_string(), Style::new().fg(Color::Red)),
            ])
        }
    };

    let stats = state.window_stats();
    let latency_text = match (stats.min, stats.avg, stats.max) {
        (Some(min), Some(avg), Some(max)) => format!(
            "{} / {} / {}",
            format_latency(min),
            format_latency(avg),
            format_latency(max)
        ),
        _ => "—".to_string(),
    };
    let uptime_percent = state.uptime_percent();
    let uptime_text = uptime_percent
        .map(format_uptime)
        .unwrap_or_else(|| "—".to_string());
    let uptime_style = match uptime_percent {
        Some(percent) => Style::new().fg(uptime_color(percent)),
        None => dim,
    };
    let stats_line = Line::from(vec![
        Span::styled("Задержка: ", dim),
        Span::raw(latency_text),
        Span::styled("   Uptime: ", dim),
        Span::styled(uptime_text, uptime_style),
        Span::styled(format!("   Потери: {}/{}", stats.fail, stats.total), dim),
    ]);

    let paragraph = Paragraph::new(vec![first_line, result_line, stats_line]).block(block);
    frame.render_widget(paragraph, area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let pause_label = if app.paused { "дальше" } else { "пауза" };
    let keys: [(&str, &str); 7] = [
        ("q", "выход"),
        ("↑↓", "выбор"),
        ("Enter", "детали"),
        ("a", "добавить"),
        ("r", "проверить"),
        ("p", pause_label),
        ("?", "помощь"),
    ];

    let mut spans: Vec<Span<'static>> = Vec::new();
    for (index, (key, label)) in keys.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            (*label).to_string(),
            Style::new().fg(Color::Gray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_help_overlay(frame: &mut Frame, area: Rect) {
    let dim = Style::new().fg(Color::Gray);
    let key_style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);

    let bindings: [(&str, &str); 11] = [
        ("q / Ctrl+C", "выход"),
        ("↑ ↓ / k j", "выбор цели"),
        ("Home / End", "первая / последняя цель"),
        ("Enter", "подробности выбранной цели"),
        ("t", "обновить маршрут в подробностях"),
        ("a", "добавить цель (сохранение в конфиг)"),
        ("r", "проверить выбранную цель сейчас"),
        ("R", "проверить все цели сейчас"),
        ("p / Space", "пауза / продолжить"),
        ("?", "эта справка"),
        ("Esc", "закрыть окно"),
    ];

    let mut lines = vec![
        Line::from(Span::styled(
            "NETWATCH — мониторинг доступности сети",
            Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    for (key, description) in bindings {
        lines.push(Line::from(vec![
            Span::styled(format!("{:<12}", key), key_style),
            Span::raw("  "),
            Span::raw(description),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Без port — ICMP ping, с port — TCP connect.",
        dim,
    )));
    lines.push(Line::from(Span::styled(
        "Конфиг: ~/.config/netwatch/config.toml (XDG_CONFIG_HOME).",
        dim,
    )));
    lines.push(Line::from(Span::styled(
        "Новая цель сразу дописывается в файл настроек.",
        dim,
    )));
    lines.push(Line::from(Span::styled(
        "Маршрут строится в фоне при открытии подробностей.",
        dim,
    )));
    lines.push(Line::from(Span::styled(
        "Горячие клавиши работают в EN и RU (ЙЦУКЕН) раскладках.",
        dim,
    )));

    let height = (lines.len() as u16 + 2).min(area.height.saturating_sub(2));
    let width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(4));
    let popup = centered_rect(area, width, height);

    let block = Block::bordered()
        .title(Line::from(" Справка ").style(key_style))
        .title_bottom(Line::from(" Esc / Enter / q — закрыть ").right_aligned().style(dim))
        .border_style(Style::new().fg(Color::Cyan));
    let inner_height = popup.height.saturating_sub(2) as usize;
    lines.truncate(inner_height);

    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

fn render_details_overlay(frame: &mut Frame, area: Rect, app: &App) {
    let Some(state) = app.selected_state() else {
        return;
    };

    let width = DETAILS_OVERLAY_WIDTH
        .min(area.width.saturating_sub(4))
        .max(40);
    let gap = 1u16;
    let inner_width = width.saturating_sub(2);
    let left_width = inner_width.saturating_sub(gap) / 2;
    let right_width = inner_width.saturating_sub(left_width + gap);

    let left_lines = build_details_left(app, state);
    let right_lines = build_route_lines(app, app.selected, right_width as usize);
    let max_lines = left_lines.len().max(right_lines.len()) as u16;
    let height = (max_lines + 2)
        .min(area.height.saturating_sub(2))
        .max(8);
    let popup = centered_rect(area, width, height);

    let dim = Style::new().fg(Color::Gray);
    let block = Block::bordered()
        .title(
            Line::from(" Детали ")
                .style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        )
        .title_bottom(
            Line::from(" t — обновить маршрут · Esc / Enter — закрыть ")
                .right_aligned()
                .style(dim),
        )
        .border_style(Style::new().fg(Color::Cyan));

    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);

    let inner_area = Rect {
        x: popup.x + 1,
        y: popup.y + 1,
        width: popup.width.saturating_sub(2),
        height: popup.height.saturating_sub(2),
    };
    if inner_area.width == 0 || inner_area.height == 0 {
        return;
    }

    let columns = Layout::horizontal([
        Constraint::Length(left_width),
        Constraint::Length(gap),
        Constraint::Length(right_width),
    ])
    .split(inner_area);

    frame.render_widget(Paragraph::new(left_lines), columns[0]);

    let separators: Vec<Line<'static>> = (0..inner_area.height)
        .map(|_| Line::from(Span::styled("│", Style::new().fg(Color::DarkGray))))
        .collect();
    frame.render_widget(Paragraph::new(separators), columns[1]);
    frame.render_widget(Paragraph::new(right_lines), columns[2]);
}

fn build_details_left(app: &App, state: &TargetState) -> Vec<Line<'static>> {
    let dim = Style::new().fg(Color::Gray);
    let label_style = Style::new().fg(Color::Gray);
    let value_style = Style::new().fg(Color::White);
    let (symbol, symbol_style) = status_symbol_style(state.status());
    let status_label = match state.status() {
        Status::Pending => "ожидание",
        Status::Up => "UP",
        Status::Down => "DOWN",
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("Цель: ", label_style),
        Span::styled(
            state.target.name.clone(),
            Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Адрес: ", label_style),
        Span::styled(state.target.address(), value_style),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Проверка: ", label_style),
        Span::raw(if state.target.port.is_some() {
            "TCP connect"
        } else {
            "ICMP ping"
        }),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Интервал: ", label_style),
        Span::raw(format_duration_short(app.settings.interval)),
        Span::styled(" · Таймаут: ", label_style),
        Span::raw(format_timeout(app.settings.timeout)),
    ]));
    lines.push(Line::from(vec![
        Span::styled("История: ", label_style),
        Span::raw(app.settings.history.to_string()),
        Span::styled(" · Работает: ", label_style),
        Span::raw(format_elapsed(app.started_at.elapsed())),
    ]));
    lines.push(Line::from(""));

    lines.push(Line::from(vec![
        Span::styled("Статус: ", label_style),
        Span::styled(format!("{} {}", symbol, status_label), symbol_style),
    ]));
    let checked = match state.last_checked {
        Some(at) => format_ago(at.elapsed()),
        None => "ещё не проверялось".to_string(),
    };
    lines.push(Line::from(vec![
        Span::styled("Последняя проверка: ", label_style),
        Span::raw(checked),
    ]));

    match state.last_sample() {
        None => lines.push(Line::from(Span::styled("Ожидание первой проверки…", dim))),
        Some(sample) if sample.ok => {
            let mut spans = vec![
                Span::styled("Результат: ", label_style),
                Span::styled(
                    "успешно",
                    Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
            ];
            if let Some(latency) = sample.latency {
                spans.push(Span::raw(format!(" · {}", format_latency(latency))));
            }
            lines.push(Line::from(spans));
        }
        Some(sample) => {
            let error = sample.error.as_deref().unwrap_or("неизвестная ошибка");
            lines.push(Line::from(vec![
                Span::styled("Результат: ", label_style),
                Span::styled(
                    "ошибка",
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" · "),
                Span::styled(error.to_string(), Style::new().fg(Color::Red)),
            ]));
        }
    }

    lines.push(Line::from(""));

    let stats = state.window_stats();
    let latency_text = match (stats.min, stats.avg, stats.max) {
        (Some(min), Some(avg), Some(max)) => format!(
            "{} / {} / {}",
            format_latency(min),
            format_latency(avg),
            format_latency(max)
        ),
        _ => "—".to_string(),
    };
    lines.push(Line::from(vec![
        Span::styled("Задержка: ", label_style),
        Span::raw(latency_text),
    ]));
    lines.push(Line::from(Span::styled("  (мин / сред / макс)", dim)));

    let window_uptime = state.uptime_percent();
    let window_text = window_uptime
        .map(format_uptime)
        .unwrap_or_else(|| "—".to_string());
    let window_style = match window_uptime {
        Some(percent) => Style::new().fg(uptime_color(percent)),
        None => dim,
    };
    let total_text = state
        .total_uptime_percent()
        .map(format_uptime)
        .unwrap_or_else(|| "—".to_string());
    lines.push(Line::from(vec![
        Span::styled("Uptime: ", label_style),
        Span::styled(window_text, window_style),
        Span::styled(" окно · ", dim),
        Span::raw(total_text),
        Span::styled(" всего", dim),
    ]));

    let last_success = match state.last_success {
        Some(at) => format_ago(at.elapsed()),
        None => "—".to_string(),
    };
    lines.push(Line::from(vec![
        Span::styled("Потери: ", label_style),
        Span::raw(format!("{}/{}", stats.fail, stats.total)),
        Span::styled(" · Успех: ", label_style),
        Span::raw(last_success),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Проверок: ", label_style),
        Span::raw(state.total_checks.to_string()),
        Span::styled(" · Успешных: ", label_style),
        Span::raw(state.total_ok.to_string()),
    ]));
    lines.push(Line::from(""));

    let title = if state.history.is_empty() {
        "Последние проверки"
    } else {
        "Последние проверки (новые сверху)"
    };
    lines.push(Line::from(Span::styled(title, label_style)));

    for sample in state.history.iter().rev().take(6) {
        let time = format_sample_time(sample.at);
        let mut spans = vec![
            Span::styled(format!("  {}  ", time), dim),
            if sample.ok {
                Span::styled(
                    "ok    ",
                    Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    "fail  ",
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                )
            },
        ];
        if sample.ok {
            let value = sample
                .latency
                .map(format_latency)
                .unwrap_or_else(|| "—".to_string());
            spans.push(Span::raw(value));
        } else {
            spans.push(Span::styled(
                sample
                    .error
                    .clone()
                    .unwrap_or_else(|| "неизвестная ошибка".into()),
                Style::new().fg(Color::Red),
            ));
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn build_route_lines(app: &App, index: usize, width: usize) -> Vec<Line<'static>> {
    let dim = Style::new().fg(Color::Gray);
    let title_style = Style::new()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let entry = app.routes.get(&index);
    let loading = entry.map(|entry| entry.loading).unwrap_or(false);
    let result = entry.and_then(|entry| entry.result.as_ref());

    let Some(result) = result else {
        let mut lines = vec![Line::from(Span::styled("Маршрут", title_style))];
        if loading {
            lines.push(Line::from(Span::styled("определяется…", dim)));
            lines.push(Line::from(Span::styled(
                "traceroute / tracepath в фоне",
                dim,
            )));
        } else {
            lines.push(Line::from(Span::styled("нет данных (нажмите t)", dim)));
        }
        return lines;
    };

    let destination = result.destination.as_deref().unwrap_or("?");
    let mut lines = vec![Line::from(vec![
        Span::styled("Маршрут до ", title_style),
        Span::styled(
            destination.to_string(),
            Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
    ])];

    let mut subtitle = String::new();
    if let Some(tool) = &result.tool {
        subtitle.push_str(tool);
        subtitle.push_str(&format!(
            " · {} {}",
            result.hops.len(),
            plural_hops(result.hops.len())
        ));
    }
    if loading {
        if !subtitle.is_empty() {
            subtitle.push_str(" · ");
        }
        subtitle.push_str("обновляется…");
    }
    if !subtitle.is_empty() {
        lines.push(Line::from(Span::styled(subtitle, dim)));
    }

    if let Some(error) = &result.error {
        for line in wrap_text(error, width.max(1), 2) {
            lines.push(Line::from(Span::styled(
                line,
                Style::new().fg(Color::Red),
            )));
        }
    }

    if result.hops.is_empty() {
        if result.error.is_none() {
            lines.push(Line::from(Span::styled("переходы не получены", dim)));
        }
        return lines;
    }

    for hop in &result.hops {
        let mut spans = vec![Span::styled(format!("{:>2}  ", hop.ttl), dim)];
        match &hop.ip {
            Some(ip) => {
                let style = if ip == destination {
                    Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(Color::White)
                };
                spans.push(Span::styled(ip.clone(), style));
                if let Some(rtt) = hop.rtt {
                    spans.push(Span::raw("  "));
                    spans.push(Span::styled(format_latency(rtt), dim));
                }
                if let Some(note) = &hop.note {
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(note.clone(), Style::new().fg(Color::Yellow)));
                }
            }
            None => {
                spans.push(Span::styled("*", Style::new().fg(Color::Yellow)));
                spans.push(Span::styled("  нет ответа", dim));
            }
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn render_add_overlay(frame: &mut Frame, area: Rect, app: &App) {
    let Some(form) = app.add_form.as_ref() else {
        return;
    };

    let width = 84u16.min(area.width.saturating_sub(4)).max(40);
    let inner_width = width.saturating_sub(2) as usize;
    // " " + метка (5) + " " + поле ввода + " "
    let input_width = inner_width.saturating_sub(8);

    let labels = ["Имя", "Хост", "Порт"];
    let placeholders = [
        "например, Веб-сервер",
        "example.com или 1.1.1.1",
        "(необязательно)",
    ];
    let fields = [&form.name, &form.host, &form.port];

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut active_cursor_column = 0u16;

    for (index, label) in labels.iter().enumerate() {
        let active = index == form.active;
        let field = fields[index];
        let label_style = if active {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray)
        };

        let (display, cursor_column, value_style) = if field.value.is_empty() && !active {
            let placeholder = fit_text(placeholders[index], input_width);
            let used = display_width(&placeholder);
            let padded = format!(
                "{}{}",
                placeholder,
                " ".repeat(input_width.saturating_sub(used))
            );
            (padded, 0u16, Style::new().fg(Color::Gray))
        } else if active {
            let (display, cursor_column) = visible_field(&field.value, field.cursor, input_width);
            (
                display,
                cursor_column,
                Style::new().fg(Color::White).bg(Color::DarkGray),
            )
        } else {
            let (display, cursor_column) = visible_field(&field.value, field.cursor, input_width);
            (display, cursor_column, Style::new().fg(Color::White))
        };

        if active {
            active_cursor_column = cursor_column;
        }

        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(format!("{:<5}", label), label_style),
            Span::raw(" "),
            Span::styled(display, value_style),
            Span::raw(" "),
        ]));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Без порта — ICMP ping, с портом — TCP connect.",
        Style::new().fg(Color::Gray),
    )));

    match &form.error {
        Some(error) => {
            for line in wrap_text(&format!("Ошибка: {}", error), inner_width, 2) {
                lines.push(Line::from(Span::styled(
                    line,
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                )));
            }
        }
        None => lines.push(Line::from("")),
    }

    lines.push(Line::from(Span::styled(
        "Tab/↑↓ — поле · Enter — сохранить · Esc — отмена",
        Style::new().fg(Color::Gray),
    )));

    let height = (lines.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(5);
    let popup = centered_rect(area, width, height);
    let block = Block::bordered()
        .title(
            Line::from(" Добавить цель ")
                .style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        )
        .title_bottom(
            Line::from(" сохраняется в файл настроек ")
                .right_aligned()
                .style(Style::new().fg(Color::Gray)),
        )
        .border_style(Style::new().fg(Color::Cyan));

    let inner_height = popup.height.saturating_sub(2) as usize;
    lines.truncate(inner_height);

    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);

    if inner_height > form.active {
        let cursor_x = popup.x + 1 + 7 + active_cursor_column;
        let cursor_y = popup.y + 1 + form.active as u16;
        frame.set_cursor_position((cursor_x, cursor_y));
    }
}

fn plural_hops(count: usize) -> &'static str {
    let mod100 = count % 100;
    let mod10 = count % 10;
    if (11..=14).contains(&mod100) {
        "переходов"
    } else if mod10 == 1 {
        "переход"
    } else if (2..=4).contains(&mod10) {
        "перехода"
    } else {
        "переходов"
    }
}

fn display_width(text: &str) -> usize {
    text.chars().map(|ch| ch.width().unwrap_or(0)).sum()
}

fn fit_text(text: &str, width: usize) -> String {
    let mut result = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        result.push(ch);
        used += w;
    }
    result
}

/// Готовит содержимое поля ввода шириной `width` колонок с горизонтальной
/// прокруткой, чтобы курсор всегда оставался видимым. Возвращает также
/// колонку курсора внутри поля.
fn visible_field(value: &str, cursor: usize, width: usize) -> (String, u16) {
    if width == 0 {
        return (String::new(), 0);
    }
    let chars: Vec<char> = value.chars().collect();
    let cursor = cursor.min(chars.len());
    let char_width = |ch: char| ch.width().unwrap_or(0);

    let mut start = 0usize;
    let mut cursor_col: usize = chars[..cursor].iter().map(|&ch| char_width(ch)).sum();
    while cursor_col >= width && start < cursor {
        cursor_col = cursor_col.saturating_sub(char_width(chars[start]));
        start += 1;
    }

    let mut shown = String::new();
    let mut used = 0usize;
    for &ch in &chars[start..] {
        let w = char_width(ch);
        if used + w > width {
            break;
        }
        shown.push(ch);
        used += w;
    }
    if used < width {
        shown.push_str(&" ".repeat(width - used));
    }

    (shown, cursor_col.min(width.saturating_sub(1)) as u16)
}

/// Переносит текст по ширине, не более `max_lines` строк; при обрезке
/// добавляет многоточие в конец последней строки.
fn wrap_text(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    if width == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    let mut truncated = false;

    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let w = ch.width().unwrap_or(0);
        if current_width + w > width {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
            if lines.len() >= max_lines {
                truncated = true;
                break;
            }
        }
        current.push(ch);
        current_width += w;
    }

    if truncated {
        if let Some(last) = lines.last_mut() {
            while !last.is_empty() && display_width(last) + 1 > width {
                last.pop();
            }
            last.push('…');
        }
    } else if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines.truncate(max_lines);
    lines
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

fn status_symbol_style(status: Status) -> (&'static str, Style) {
    match status {
        Status::Pending => ("○", Style::new().fg(Color::Gray)),
        Status::Up => (
            "●",
            Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
        Status::Down => (
            "●",
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
    }
}

fn uptime_color(percent: f64) -> Color {
    if percent >= 99.9 {
        Color::Green
    } else if percent >= 80.0 {
        Color::Yellow
    } else {
        Color::Red
    }
}

fn format_uptime(percent: f64) -> String {
    if percent >= 99.95 {
        "100%".to_string()
    } else {
        format!("{:.1}%", percent)
    }
}

fn format_latency(duration: Duration) -> String {
    let ms = duration.as_secs_f64() * 1000.0;
    if ms < 10.0 {
        format!("{:.2} ms", ms)
    } else if ms < 100.0 {
        format!("{:.1} ms", ms)
    } else {
        format!("{:.0} ms", ms)
    }
}

fn format_duration_short(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{}ms", ms)
    } else if duration.subsec_nanos() == 0 {
        let seconds = duration.as_secs();
        if seconds % 60 == 0 {
            format!("{}m", seconds / 60)
        } else {
            format!("{}s", seconds)
        }
    } else {
        format!("{:.1}s", duration.as_secs_f64())
    }
}

fn format_ago(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    if seconds < 1.0 {
        "только что".to_string()
    } else if seconds < 60.0 {
        format!("{:.0} с назад", seconds)
    } else if seconds < 3600.0 {
        format!("{:.0} мин назад", seconds / 60.0)
    } else {
        format!("{:.0} ч назад", seconds / 3600.0)
    }
}

fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        format!("{} с", seconds)
    } else if seconds < 3600 {
        format!("{} мин", seconds / 60)
    } else {
        format!("{} ч {} мин", seconds / 3600, (seconds % 3600) / 60)
    }
}

fn format_sample_time(time: SystemTime) -> String {
    let datetime: DateTime<Local> = time.into();
    datetime.format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::config::{Config, Settings, Target};
    use crate::probe::ProbeResult;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn test_config() -> Config {
        Config {
            settings: Settings {
                interval: Duration::from_secs(5),
                timeout: Duration::from_secs(2),
                history: 20,
            },
            targets: vec![
                Target {
                    name: "Шлюз".into(),
                    host: "192.168.1.1".into(),
                    port: None,
                },
                Target {
                    name: "Веб".into(),
                    host: "example.com".into(),
                    port: Some(443),
                },
            ],
        }
    }

    fn render_to_string(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut output = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                output.push_str(buffer[(x, y)].symbol());
            }
            output.push('\n');
        }
        output
    }

    #[test]
    fn renders_pending_screen() {
        let mut app = App::new_for_test(test_config());
        let output = render_to_string(&mut app, 100, 20);
        assert!(output.contains("NETWATCH"), "{output}");
        assert!(output.contains("Цели"), "{output}");
        assert!(output.contains("Шлюз"), "{output}");
        assert!(output.contains("example.com:443"), "{output}");
        assert!(output.contains("ICMP"), "{output}");
        assert!(output.contains("TCP"), "{output}");
        assert!(output.contains("ожид."), "{output}");
        assert!(output.contains("Ожидание первой проверки"), "{output}");
        assert!(output.contains("помощь"), "{output}");
    }

    #[test]
    fn renders_empty_targets_state() {
        let config = Config {
            settings: test_config().settings,
            targets: vec![],
        };
        let mut app = App::new_for_test(config);
        let output = render_to_string(&mut app, 100, 20);
        assert!(output.contains("Цели · 0"), "{output}");
        assert!(output.contains("Целей пока нет"), "{output}");
        assert!(output.contains("Нажмите a"), "{output}");
        assert!(output.contains("первую цель"), "{output}");
    }

    #[test]
    fn renders_up_and_down_states() {
        let mut app = App::new_for_test(test_config());
        app.targets[0].apply(ProbeResult::up(Some(Duration::from_millis(12))), 20);
        app.targets[1].apply(
            ProbeResult::down("connection refused"),
            20,
        );
        app.selected = 1;
        let output = render_to_string(&mut app, 100, 20);
        assert!(output.contains("1 up"), "{output}");
        assert!(output.contains("1 down"), "{output}");
        assert!(output.contains("12.0 ms"), "{output}");
        assert!(output.contains("connection refused"), "{output}");
        assert!(output.contains("100%"), "{output}");
        assert!(output.contains("0.0%"), "{output}");
        assert!(output.contains('✕'), "{output}");
        assert!(output.contains('▁') || output.contains('█'), "{output}");
    }

    #[test]
    fn renders_vertical_gap_between_targets() {
        let mut app = App::new_for_test(test_config());
        app.targets[0].apply(ProbeResult::up(Some(Duration::from_millis(5))), 20);
        app.targets[1].apply(ProbeResult::up(Some(Duration::from_millis(10))), 20);

        let output = render_to_string(&mut app, 100, 20);
        let lines: Vec<&str> = output.lines().collect();
        let first = lines
            .iter()
            .position(|line| line.contains("Шлюз"))
            .expect("строка первой цели");
        let second = lines
            .iter()
            .position(|line| line.contains("Веб"))
            .expect("строка второй цели");
        assert_eq!(
            second,
            first + 2,
            "между строками целей должен быть ровно один пустой ряд:\n{output}"
        );
        let between = lines[first + 1].trim_matches(|c| c == '│' || c == ' ');
        assert!(
            between.is_empty(),
            "ряд между целями не пустой: {:?}\n{output}",
            lines[first + 1]
        );
        assert!(lines[first].contains('▁') || lines[first].contains('█'));
        assert!(lines[second].contains('▁') || lines[second].contains('█'));

        let small = render_to_string(&mut app, 76, 12);
        assert!(small.contains("Шлюз"), "{small}");
    }

    #[test]
    fn renders_help_overlay() {
        let mut app = App::new_for_test(test_config());
        app.overlay = Some(Overlay::Help);
        let output = render_to_string(&mut app, 100, 24);
        assert!(output.contains("Справка"), "{output}");
        assert!(output.contains("мониторинг доступности сети"), "{output}");
    }

    #[test]
    fn renders_details_overlay() {
        let mut app = App::new_for_test(test_config());
        app.targets[0].apply(ProbeResult::up(Some(Duration::from_millis(1))), 20);
        app.overlay = Some(Overlay::Details);
        let output = render_to_string(&mut app, 100, 30);
        assert!(output.contains("Детали"), "{output}");
        assert!(output.contains("Последние проверки"), "{output}");
        assert!(output.contains("Маршрут"), "{output}");
    }

    #[test]
    fn renders_details_with_route_hops() {
        use crate::app::RouteEntry;
        use crate::route::{RouteHop, RouteResult};
        use std::time::Instant;

        let mut app = App::new_for_test(test_config());
        app.targets[0].apply(ProbeResult::up(Some(Duration::from_millis(1))), 20);
        app.overlay = Some(Overlay::Details);
        app.routes.insert(
            0,
            RouteEntry {
                loading: false,
                last_attempt: Some(Instant::now()),
                result: Some(RouteResult {
                    destination: Some("93.184.216.34".into()),
                    tool: Some("tracepath".into()),
                    error: None,
                    hops: vec![
                        RouteHop {
                            ttl: 1,
                            ip: Some("192.168.1.1".into()),
                            rtt: Some(Duration::from_millis(1)),
                            note: None,
                        },
                        RouteHop {
                            ttl: 2,
                            ip: None,
                            rtt: None,
                            note: None,
                        },
                        RouteHop {
                            ttl: 3,
                            ip: Some("93.184.216.34".into()),
                            rtt: Some(Duration::from_millis(24)),
                            note: Some("!H".into()),
                        },
                    ],
                }),
            },
        );

        let output = render_to_string(&mut app, 110, 30);
        assert!(output.contains("Маршрут до 93.184.216.34"), "{output}");
        assert!(output.contains("tracepath · 3 перехода"), "{output}");
        assert!(output.contains("192.168.1.1"), "{output}");
        assert!(output.contains("нет ответа"), "{output}");
        assert!(output.contains("!H"), "{output}");
        assert!(output.contains("обновить маршрут"), "{output}");
    }

    #[test]
    fn renders_details_with_route_loading_and_error() {
        use crate::app::RouteEntry;
        use crate::route::RouteResult;
        use std::time::Instant;

        let mut app = App::new_for_test(test_config());
        app.overlay = Some(Overlay::Details);
        app.routes.insert(
            0,
            RouteEntry {
                loading: true,
                last_attempt: Some(Instant::now()),
                result: None,
            },
        );
        let output = render_to_string(&mut app, 100, 24);
        assert!(output.contains("Маршрут"), "{output}");
        assert!(output.contains("определяется…"), "{output}");

        app.routes.insert(
            0,
            RouteEntry {
                loading: false,
                last_attempt: Some(Instant::now()),
                result: Some(RouteResult {
                    destination: Some("10.0.0.1".into()),
                    tool: None,
                    error: Some("tracepath не найден".into()),
                    hops: vec![],
                }),
            },
        );
        let output = render_to_string(&mut app, 100, 24);
        assert!(output.contains("Маршрут до 10.0.0.1"), "{output}");
        assert!(output.contains("tracepath не найден"), "{output}");
    }

    #[test]
    fn handles_too_small_terminal() {
        let mut app = App::new_for_test(test_config());
        let output = render_to_string(&mut app, 40, 8);
        assert!(output.contains("слишком мал"), "{output}");
    }

    #[test]
    fn renders_add_form_overlay() {
        let mut app = App::new_for_test(test_config());
        let mut form = crate::app::AddTargetForm::new();
        form.name.value = "Веб".into();
        form.name.cursor = 3;
        app.add_form = Some(form);

        let output = render_to_string(&mut app, 100, 24);
        assert!(output.contains("Добавить цель"), "{output}");
        assert!(output.contains("Веб"), "{output}");
        assert!(output.contains("example.com или 1.1.1.1"), "{output}");
        assert!(output.contains("(необязательно)"), "{output}");
        assert!(output.contains("Enter — сохранить"), "{output}");
        assert!(output.contains("сохраняется в файл настроек"), "{output}");
    }

    #[test]
    fn wraps_and_truncates_error_text() {
        let lines = wrap_text(
            "Ошибка: не удалось сохранить очень длинный текст ошибки в файл",
            20,
            2,
        );
        assert_eq!(lines.len(), 2);
        assert!(display_width(&lines[0]) <= 20);
        assert!(display_width(&lines[1]) <= 20);
        assert!(lines[1].ends_with('…'), "{lines:?}");
    }

    #[test]
    fn visible_field_scrolls_to_cursor() {
        let (shown, col) = visible_field("abcdefghij", 10, 5);
        assert_eq!(display_width(&shown), 5);
        assert!(col < 5);
        assert!(!shown.contains('a'), "{shown:?}");

        let (shown, col) = visible_field("abc", 1, 10);
        assert_eq!(col, 1);
        assert_eq!(display_width(&shown), 10);
        assert!(shown.starts_with("abc"));
    }

    #[test]
    fn formats_values() {
        assert_eq!(format_latency(Duration::from_millis(1)), "1.00 ms");
        assert_eq!(format_latency(Duration::from_millis(24)), "24.0 ms");
        assert_eq!(format_latency(Duration::from_millis(123)), "123 ms");
        assert_eq!(format_duration_short(Duration::from_millis(500)), "500ms");
        assert_eq!(format_duration_short(Duration::from_secs(5)), "5s");
        assert_eq!(format_duration_short(Duration::from_secs(60)), "1m");
        assert_eq!(format_duration_short(Duration::from_millis(1500)), "1.5s");
        assert_eq!(format_uptime(100.0), "100%");
        assert_eq!(format_uptime(98.25), "98.2%");
        assert_eq!(format_ago(Duration::from_millis(500)), "только что");
        assert_eq!(format_ago(Duration::from_secs(5)), "5 с назад");
        assert_eq!(format_ago(Duration::from_secs(125)), "2 мин назад");
        assert_eq!(plural_hops(1), "переход");
        assert_eq!(plural_hops(3), "перехода");
        assert_eq!(plural_hops(5), "переходов");
        assert_eq!(plural_hops(11), "переходов");
        assert_eq!(plural_hops(21), "переход");
    }
}
