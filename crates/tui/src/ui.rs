use crate::{
    app::{App, Screen, focused_help, same_route},
    form::{FIELDS, Mode, SEATS},
    route_map, station_book,
};
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use railopt_core::{Itinerary, Status, Stock, Termination};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Cell, Paragraph, Row, Table, TableState, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const BG: Color = Color::Rgb(0, 0, 0);
pub(crate) const FG: Color = Color::Rgb(235, 238, 243);
pub(crate) const MUTED: Color = Color::Rgb(155, 168, 189);
const RULE: Color = Color::Rgb(52, 62, 76);
const ACTIVE: Color = Color::Rgb(40, 40, 40);
pub(crate) const ACCENT: Color = Color::Rgb(132, 202, 255);
pub(crate) const OK: Color = Color::Rgb(116, 218, 175);
pub(crate) const WARM: Color = Color::Rgb(255, 189, 120);
const RED: Color = Color::Rgb(255, 139, 142);

const LOGO: [&str; 6] = [
    r" ____       _ _  ___        _   _           _",
    r"|  _ \ __ _(_) |/ _ \ _ __ | |_(_)_ __ ___ (_)_______ _ __",
    r"| |_) / _` | | | | | | '_ \| __| | '_ ` _ \| |_  / _ \ '__|",
    r"|  _ < (_| | | | |_| | |_) | |_| | | | | | | |/ /  __/ |",
    r"|_| \_\__,_|_|_|\___/| .__/ \__|_|_| |_| |_|_/___\___|_|",
    r"                     |_|",
];

fn strong(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn line(frame: &mut Frame, area: Rect, y: u16, text: impl Into<Line<'static>>) {
    frame.render_widget(
        Paragraph::new(text.into()),
        Rect::new(area.x, y, area.width, 1),
    );
}

fn header(frame: &mut Frame, area: Rect, app: &App) {
    let stage = match app.screen {
        Screen::Form => "行程查询",
        Screen::Stations => "车站目录",
        Screen::Results => "优化方案",
        Screen::Detail => "分段明细",
    };
    let mode = app.mode.label();
    let mode_color = if app.mode == Mode::Live { OK } else { WARM };
    if area.height >= LOGO.len() as u16 {
        for (i, row) in LOGO.iter().enumerate() {
            line(frame, area, area.y + i as u16, Line::styled(*row, ACCENT));
        }
        let right = Rect::new(area.right() - 10, area.y, 10, area.height);
        line(
            frame,
            right,
            area.y + 2,
            Line::styled(stage, MUTED).right_aligned(),
        );
        line(
            frame,
            right,
            area.y + 3,
            Line::styled(mode, mode_color).right_aligned(),
        );
        return;
    }
    let brand = "RailOptimizer";
    let space =
        usize::from(area.width).saturating_sub(brand.width() + stage.width() + mode.width() + 2);
    line(
        frame,
        area,
        area.y,
        Line::from(vec![
            Span::styled(brand, strong(FG)),
            Span::styled(format!("  {stage}"), MUTED),
            Span::raw(" ".repeat(space)),
            Span::styled(mode, mode_color),
        ]),
    );
}

pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG).fg(FG)), area);
    if area.width < 39 || area.height < 16 {
        frame.render_widget(
            Paragraph::new("RailOptimizer\n请放大至 39 × 16\nCtrl+Q 退出")
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let pad = if area.width >= 76 { 3 } else { 1 };
    let width = (area.width - 2 * pad).min(116);
    let content = Rect::new(
        area.x + (area.width - width) / 2,
        area.y,
        width,
        area.height,
    );
    let tall = content.height >= 22 && width >= 72 && app.screen == Screen::Form;
    let show_update = app.screen == Screen::Form && app.mode == Mode::Live;
    let [top, body, footer] = Layout::vertical([
        Constraint::Length(if tall {
            LOGO.len() as u16
        } else if area.height >= 20 {
            2
        } else {
            1
        }),
        Constraint::Min(6),
        Constraint::Length(if area.height >= 20 || show_update {
            3
        } else {
            2
        }),
    ])
    .areas(content);
    header(frame, top, app);
    let compact = width < 64;
    let mut hint_color = MUTED;
    let (keys, hint) = match app.screen {
        Screen::Form => {
            form(frame, body, app);
            if let Some((seconds, cancelling)) = app.working() {
                (
                    "Esc 取消   Ctrl+Q 退出",
                    if cancelling {
                        "正在取消…".into()
                    } else {
                        format!("正在规划  {seconds}s")
                    },
                )
            } else {
                let keys = match (app.station_matches.is_empty(), compact) {
                    (false, true) => "↑↓ 选站  Tab 补齐  F5 查询  Esc 收起",
                    (false, false) => "↑↓ 选站   Tab 补齐   Enter 确认   F5 查询   Esc 收起",
                    (true, true) => "Enter 查  Tab 移动  F2 模式  F3 车站",
                    (true, false) => "Enter 查询   Tab 移动   F2 模式   F3 车站   Esc 退出",
                };
                if app.notice.is_some() {
                    hint_color = RED;
                }
                (
                    keys,
                    app.notice
                        .clone()
                        .unwrap_or_else(|| focused_help(app).into()),
                )
            }
        }
        Screen::Stations => {
            stations(frame, body, app);
            let keys = if app.mode == Mode::Live {
                "↑↓ 滚动   F4 刷新   Esc 返回"
            } else {
                "↑↓ 滚动   Esc 返回"
            };
            (
                keys,
                if app.mode == Mode::Live {
                    app.station_notice.clone()
                } else {
                    String::new()
                },
            )
        }
        Screen::Results | Screen::Detail => {
            let keys = if app.screen == Screen::Results {
                results(frame, body, app);
                if compact {
                    "↑↓ 选  Enter 明细  1–4 排序  Esc 返"
                } else {
                    "↑↓ 选   Enter 明细  1 综合  2 最快  3 最低价  4 舒适  Esc 返回"
                }
            } else {
                detail(frame, body, app);
                "↑↓ 滚动   Esc 返回方案"
            };
            let mut hint = String::new();
            if let Some(n) = app.verification_progress() {
                hint = format!("核验中  ·  {n} 次请求");
                if app.screen == Screen::Results {
                    hint.push_str("  ·  Esc 取消");
                }
                hint_color = ACCENT;
            } else if let Some(answer) = &app.answer {
                if let Some(report) = &answer.timetable {
                    hint = format!(
                        "{}  ·  {} 区间  ·  {} 请求",
                        termination(answer.result.termination),
                        report.groups,
                        report.requests
                    );
                    if answer.result.stats.cache_hits > 0 {
                        hint.push_str(&format!("  ·  复用 {}", answer.result.stats.cache_hits));
                    }
                    if !compact {
                        hint.push_str(&format!("  ·  GTFS {}", report.version));
                    }
                    if report.failure.is_some() {
                        hint_color = WARM;
                    }
                } else if app.mode == Mode::Demo {
                    hint = "模拟票价与余票".into();
                }
            }
            (keys, hint)
        }
    };
    if show_update {
        line(
            frame,
            footer,
            footer.y,
            Line::styled(app.update_line(), MUTED),
        );
    } else if footer.height >= 3 {
        line(
            frame,
            footer,
            footer.y,
            Line::styled("─".repeat(width.into()), RULE),
        );
    }
    line(
        frame,
        footer,
        footer.bottom() - 2,
        Line::styled(hint, hint_color),
    );
    line(
        frame,
        footer,
        footer.bottom() - 1,
        Line::styled(keys, ACCENT),
    );
}

fn form(frame: &mut Frame, area: Rect, app: &App) {
    let form = app.form();
    let area = if app.station_matches.is_empty() || app.working().is_some() {
        area
    } else {
        let popup_height = (app.station_matches.len() as u16 + 1).min((area.height / 2).max(3));
        let [fields, options] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(popup_height)]).areas(area);
        suggestions(frame, options, app);
        fields
    };
    let double = area.width >= 68;
    let count = if double { 6 } else { 12 };
    let gap = if double { 4 } else { 0 };
    let width = if double {
        (area.width - gap) / 2
    } else {
        area.width
    };
    let spacing = if area.height > 2 * count { 2 } else { 1 };
    let start_y = area.y + (area.height.saturating_sub(count * spacing + 1) / 2).min(2);
    let visible = usize::from((area.bottom() - start_y - 1).div_ceil(spacing));
    let scroll = (form.focused % usize::from(count) + 1).saturating_sub(visible);
    let title = if double {
        "行程".to_string()
    } else {
        format!("行程   F6 {}", app.sort.label())
    };
    line(frame, area, start_y, Line::styled(title, strong(ACCENT)));
    if double {
        let rhs = Rect::new(area.x + width + gap, start_y, width, 1);
        line(
            frame,
            rhs,
            start_y,
            Line::from(vec![
                Span::styled("偏好", strong(ACCENT)),
                Span::styled(format!("   F6 {}优先", app.sort.label()), MUTED),
            ]),
        );
    }
    for (i, field) in FIELDS.iter().enumerate() {
        let index = i % usize::from(count);
        if index < scroll || index >= scroll + visible {
            continue;
        }
        let y = start_y + 1 + (index - scroll) as u16 * spacing;
        let x = area.x + (i / count as usize) as u16 * (width + gap);
        let focused = i == form.focused;
        let style = if focused {
            Style::default().bg(ACTIVE).fg(FG)
        } else {
            Style::default().fg(FG)
        };
        let row = Rect::new(x, y, width, 1);
        frame.render_widget(Block::default().style(style), row);
        let label_width = 13;
        let value_width = width - label_width;
        let value = &form.values[i];
        let (start, cursor_column) = if focused {
            visible_input(value, form.cursor, usize::from(value_width))
        } else {
            (0, 0)
        };
        let placeholder = match i {
            3 => "可选",
            5 => "不限",
            10 => "当天 23:59",
            11 => "所有有座席别",
            _ => "",
        };
        let label = format!("{}{}", if focused { "> " } else { "  " }, field.label);
        let pad = usize::from(label_width).saturating_sub(label.width());
        let mut spans = vec![
            Span::styled(
                label,
                if focused {
                    strong(ACCENT)
                } else {
                    Style::default().fg(MUTED)
                },
            ),
            Span::raw(" ".repeat(pad)),
            if value.is_empty() {
                Span::styled(placeholder, MUTED)
            } else {
                Span::raw(value[start..].to_owned())
            },
        ];
        if i < 2
            && value.len() == 3
            && let Some(s) = station_book::canonical_matches(app.stations(), value).next()
        {
            spans.push(Span::styled(format!("  {}", s.name), MUTED));
        }
        line(frame, row, y, Line::from(spans));
        if focused && app.working().is_none() {
            frame.set_cursor_position((x + label_width + cursor_column as u16, y));
        }
    }
}

fn visible_input(text: &str, cursor: usize, width: usize) -> (usize, usize) {
    let mut column = text[..cursor].width();
    let mut start = 0;
    for (i, ch) in text[..cursor].char_indices() {
        if column < width {
            break;
        }
        column = column.saturating_sub(ch.width().unwrap_or(0));
        start = i + ch.len_utf8();
    }
    (start, column.min(width.saturating_sub(1)))
}

fn suggestions(frame: &mut Frame, area: Rect, app: &App) {
    let rows = area.height.saturating_sub(1) as usize;
    let visible = app
        .station_choice
        .map_or(0, |i| (i + 1).saturating_sub(rows));
    let lines: Vec<_> = app
        .station_matches
        .iter()
        .enumerate()
        .skip(visible)
        .take(rows)
        .map(|(i, &index)| {
            let station = &app.stations()[index];
            let active = app.station_choice == Some(i);
            Line::from(vec![
                Span::styled(
                    if active { " > " } else { "   " },
                    Style::default().fg(ACCENT),
                ),
                Span::styled(
                    format!("{}  {}", station.name, station.code),
                    Style::default().fg(if active { ACCENT } else { FG }),
                ),
                Span::styled(format!("  {}", station.pinyin), Style::default().fg(MUTED)),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(Block::default().title(Line::styled("车站联想", MUTED))),
        area,
    );
}

fn stations(frame: &mut Frame, area: Rect, app: &App) {
    let stations = app.stations();
    let columns = usize::from((area.width - 2) / 23).max(1);
    let rows = area.height.saturating_sub(1) as usize;
    let offset =
        usize::from(app.detail_scroll).min(stations.len().div_ceil(columns).saturating_sub(rows));
    let lines: Vec<_> = stations
        .chunks(columns)
        .skip(offset)
        .take(rows)
        .map(|entries| {
            Line::from(
                entries
                    .iter()
                    .map(|entry| {
                        let text = format!("{}  {}", entry.code, entry.name);
                        let pad = 23_usize.saturating_sub(text.width());
                        Span::raw(format!("{text}{}", " ".repeat(pad)))
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().title(Line::styled(format!("{} 站", stations.len()), ACCENT))),
        area,
    );
}

fn results(frame: &mut Frame, area: Rect, app: &App) {
    let Some(answer) = &app.answer else { return };
    let route = format!("{} → {}", answer.from_name, answer.to_name);
    let index = if app.order.is_empty() {
        0
    } else {
        app.selected + 1
    };
    let rank = format!("{}  {index}/{}", app.sort.label(), app.order.len());
    let gap = usize::from(area.width).saturating_sub(route.width() + rank.width());
    line(
        frame,
        area,
        area.y,
        Line::from(vec![
            Span::styled(route, strong(FG)),
            Span::raw(" ".repeat(gap)),
            Span::styled(rank, ACCENT),
        ]),
    );
    let mut y = area.y + 1;
    if !answer.required.is_empty() {
        line(
            frame,
            area,
            y,
            Line::styled(format!("经  {}", answer.required.join(" → ")), MUTED),
        );
        y += 1;
    }
    if let Some(reason) = answer.timetable.as_ref().and_then(|t| t.failure.as_ref()) {
        line(frame, area, y, Line::styled(reason.clone(), WARM));
        y += 1;
    }
    if app.order.is_empty() {
        line(
            frame,
            area,
            y + 1,
            Line::styled("当前范围内无符合条件的方案", MUTED),
        );
        return;
    }
    if area.height >= 16 {
        y += 1;
    }
    let body = Rect::new(area.x, y, area.width, area.bottom() - y);
    let wide = body.width >= 72;
    let route_width = if body.width >= 110 { 34 } else { 0 };
    let body = if route_width > 0 {
        let [list, _, map] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(route_width),
        ])
        .areas(body);
        if let Some(path) = app.path(app.selected) {
            draw_map(frame, map, app, path);
        }
        list
    } else {
        body
    };
    let legs = body.width >= 52;
    let seats = body.width >= 60;
    let rows_visible = body.height.saturating_sub(1) as usize;
    let offset = (app.selected + 1).saturating_sub(rows_visible);
    let rows = (offset..app.order.len())
        .take(rows_visible)
        .filter_map(|i| {
            let path = app.path(i)?;
            let first = path.legs.first()?;
            let last = path.legs.last()?;
            let state = path_status(path, app.mode);
            // Keep every fare selectable. Repeat the route on the focused and first visible rows.
            let repeat = wide
                && i > offset
                && i != app.selected
                && app.path(i - 1).is_some_and(|prev| same_route(prev, path));
            let mut cells = vec![if repeat {
                Cell::from("  │").style(Style::default().fg(RULE))
            } else {
                Cell::from(format_journey_time(&first.depart, &last.arrive))
            }];
            if wide {
                cells.push(if repeat {
                    Cell::from("")
                } else {
                    Cell::from(train_chain(path))
                });
            }
            cells.push(if repeat {
                Cell::from("")
            } else {
                Cell::from(duration(path.objectives[0]))
            });
            if seats {
                cells.push(Cell::from(seat_chain(path)).style(Style::default().fg(MUTED)));
            }
            cells.push(Cell::from(price(path.total_price_fen)));
            if legs {
                cells.push(if repeat {
                    Cell::from("")
                } else {
                    Cell::from(format!("{}/{}", path.objectives[2], path.legs.len()))
                });
            }
            cells.push(Cell::from(status(state)).style(status_style(state)));
            Some(Row::new(cells))
        });
    let mut header = vec!["出发  到达"];
    let mut widths = vec![Constraint::Length(13)];
    if wide {
        header.push("车次");
        widths.push(Constraint::Min(14));
    }
    header.push("用时");
    widths.push(Constraint::Length(6));
    if seats {
        header.push("席别");
        widths.push(Constraint::Length(9));
    }
    header.push("总价 ¥");
    widths.push(Constraint::Length(if legs { 9 } else { 8 }));
    if legs {
        header.push("换/段");
        widths.push(Constraint::Length(5));
    }
    header.push("状态");
    widths.push(Constraint::Length(6));
    let table = Table::new(rows, widths)
        .highlight_symbol(if legs { "> " } else { ">" })
        .column_spacing(1)
        .header(Row::new(header).style(Style::default().fg(MUTED)))
        .row_highlight_style(Style::default().bg(ACTIVE).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(
        table,
        body,
        &mut TableState::default().with_selected(app.selected - offset),
    );
}

fn draw_map(frame: &mut Frame, area: Rect, app: &App, path: &Itinerary) {
    let height = usize::from(area.height.saturating_sub(1).min(17));
    let map = route_map::lines(app, path, area.width.into(), height);
    frame.render_widget(Paragraph::new(map), area);
}

fn detail(frame: &mut Frame, area: Rect, app: &App) {
    let (Some(path), Some(answer)) = (app.path(app.selected), &app.answer) else {
        return;
    };
    let side = area.width >= 70;
    let body = if side {
        let [body, _, map] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(2),
            Constraint::Length((area.width * 2 / 5).min(43)),
        ])
        .areas(area);
        draw_map(frame, map, app, path);
        body
    } else {
        area
    };
    let mut lines = detail_lines(app, path, answer);
    if !side {
        lines.push(Line::default());
        lines.extend(route_map::lines(app, path, area.width.into(), 9));
    }
    let rows: usize = lines
        .iter()
        .map(|l| l.width().max(1).div_ceil(body.width.into()))
        .sum();
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let offset = app
        .detail_scroll
        .min(rows.saturating_sub(body.height.into()) as u16);
    frame.render_widget(paragraph.scroll((offset, 0)), body);
}

fn detail_lines(
    app: &App,
    path: &Itinerary,
    answer: &railopt_journey::Answer,
) -> Vec<Line<'static>> {
    let state = path_status(path, app.mode);
    let fare = path.total_price_fen.map_or_else(String::new, |_| {
        format!("   ¥{}", price(path.total_price_fen))
    });
    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!(
                "{}  ·  换车 {} 次{fare}",
                duration(path.objectives[0]),
                path.objectives[2]
            ),
            strong(FG),
        ),
        Span::styled(format!("   {}", status(state)), status_style(state)),
    ])];
    if !answer.required.is_empty() {
        lines.push(Line::styled(
            format!("经  {}", answer.required.join(" → ")),
            MUTED,
        ));
    }
    if let Some(failure) = answer.timetable.as_ref().and_then(|r| r.failure.as_ref()) {
        lines.push(Line::styled(failure.clone(), RED));
    }
    let observed = |seconds: i64| {
        DateTime::from_timestamp(seconds, 0).map(|t| {
            t.with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap())
                .format("%m-%d %H:%M")
                .to_string()
        })
    };
    let shared_time = path
        .legs
        .first()
        .and_then(|l| l.observed_at)
        .filter(|time| {
            app.mode == Mode::Live
                && path
                    .legs
                    .iter()
                    .all(|l| l.observed_at.is_some_and(|stamp| stamp / 60 == time / 60))
        });
    if let Some(time) = shared_time.and_then(observed) {
        lines.push(Line::styled(format!("查于 {time}"), MUTED));
    }
    let mut day = None;
    for (i, leg) in path.legs.iter().enumerate() {
        let departure = date_part(&leg.depart);
        if let Some(spare) = leg.transfer_buffer
            && i > 0
        {
            let wait = DateTime::parse_from_rfc3339(&leg.depart)
                .ok()
                .zip(DateTime::parse_from_rfc3339(&path.legs[i - 1].arrive).ok())
                .map(|(next, prev)| format!(" {} 分钟", (next - prev).num_minutes()))
                .unwrap_or_default();
            lines.push(Line::styled(
                format!("   换乘{wait} · 余量 {spare} 分钟"),
                MUTED,
            ));
        } else if leg.possible_seat_change {
            lines.push(Line::styled("   同车分票 · 可能换座", WARM));
        }
        if departure != day {
            day = departure;
            lines.push(Line::default());
            if let Some(date) = day {
                lines.push(Line::styled(date.to_string(), strong(ACCENT)));
            }
        }
        let plus = date_part(&leg.arrive)
            .zip(day)
            .map_or(0, |(b, a)| (b - a).num_days());
        let mut times = vec![
            Span::styled(format_clock(&leg.depart).to_owned(), strong(FG)),
            Span::raw(" → "),
            Span::styled(format_clock(&leg.arrive).to_owned(), strong(FG)),
        ];
        if plus > 0 {
            times.push(Span::styled(format!(" +{plus}"), WARM));
        }
        times.push(Span::styled(format!("   {}", leg.train_no), ACCENT));
        lines.push(Line::from(times));
        lines.push(Line::from(format!("{} → {}", leg.from_name, leg.to_name)));
        if app.mode == Mode::Live && day.is_some_and(|d| d > railopt_journey::last_bookable_day()) {
            lines.push(Line::styled("超出预售期", WARM));
        }
        if leg.key.seat_class == "unverified" {
            continue;
        }
        let seat = seat_name(&leg.key.seat_class);
        let stock = match leg.stock {
            Stock::Available(n) => format!("余 {n} 张"),
            Stock::AtLeast(n) => format!("至少 {n} 张"),
            Stock::Unknown => "余票未知".into(),
            Stock::Unavailable => "不可售".into(),
        };
        let leg_state = effective_status(leg.status, leg.expires_at, app.mode);
        let ticket = if leg_state == Status::Expired {
            "已过期".into()
        } else {
            stock
        };
        let cost = if leg.price_fen.is_some() {
            format!("¥{}", price(leg.price_fen))
        } else {
            "票价未知".into()
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{seat}  {} 人  {cost}  ", leg.people), MUTED),
            Span::styled(ticket, status_style(leg_state)),
        ]));
        if app.mode == Mode::Live {
            let mut info = Vec::new();
            if shared_time.is_none()
                && let Some(time) = leg.observed_at.and_then(observed)
            {
                info.push(format!("查于 {time}"));
            }
            if day != Some(leg.key.service_date) {
                info.push(format!("运营日 {}", leg.key.service_date));
            }
            if !info.is_empty() {
                lines.push(Line::styled(info.join("  "), MUTED));
            }
        }
    }
    lines
}

fn price(fen: Option<i64>) -> String {
    fen.map(|n| format!("{}.{:02}", n / 100, n % 100))
        .unwrap_or_else(|| "—".into())
}

fn duration(minutes: i64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

fn format_clock(time: &str) -> &str {
    time.get(11..16).unwrap_or(time)
}

fn date_part(time: &str) -> Option<NaiveDate> {
    let (day, _) = time.split_once('T')?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

fn format_journey_time(depart: &str, arrive: &str) -> String {
    let days = date_part(depart)
        .zip(date_part(arrive))
        .map_or(0, |(start, end)| (end - start).num_days());
    let (dep, arr) = (format_clock(depart), format_clock(arrive));
    if days > 0 {
        format!("{dep} {arr}+{days}")
    } else {
        format!("{dep} {arr}")
    }
}

fn seat_name(key: &str) -> &str {
    SEATS
        .iter()
        .find(|(id, _)| *id == key)
        .map_or(key, |(_, name)| *name)
}

fn seat_chain(path: &Itinerary) -> String {
    let mut names = path.legs.iter().map(|leg| seat_name(&leg.key.seat_class));
    let Some(first) = names.next() else {
        return String::new();
    };
    if first == "unverified" {
        return "—".into();
    }
    if names.all(|seat| seat == first) {
        return first.into();
    }
    let seats = path
        .legs
        .iter()
        .map(|leg| match leg.key.seat_class.as_str() {
            "first" => "一",
            "second" => "二",
            "business" => "商",
            "special" => "特",
            "standing" => "无",
            key => seat_name(key),
        })
        .collect::<Vec<_>>()
        .join("/");
    if seats.width() > 9 {
        "混合席别".into()
    } else {
        seats
    }
}

fn train_chain(path: &Itinerary) -> String {
    path.legs
        .iter()
        .filter(|leg| !leg.possible_seat_change)
        .map(|leg| leg.train_no.as_str())
        .collect::<Vec<_>>()
        .join("→")
}

fn effective_status(status: Status, expires_at: Option<i64>, mode: Mode) -> Status {
    if mode == Mode::Live
        && status == Status::Verified
        && expires_at.is_some_and(|end| end <= Utc::now().timestamp())
    {
        Status::Expired
    } else {
        status
    }
}

fn path_status(path: &Itinerary, mode: Mode) -> Status {
    if path.status == Status::Verified
        && path
            .legs
            .iter()
            .any(|leg| effective_status(leg.status, leg.expires_at, mode) == Status::Expired)
    {
        Status::Expired
    } else {
        path.status
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Verified => "已核实",
        Status::Unknown => "待核实",
        Status::Expired => "已过期",
        Status::Unavailable => "不可售",
    }
}

fn status_style(status: Status) -> Style {
    Style::default().fg(if status == Status::Verified { OK } else { WARM })
}

fn termination(reason: Termination) -> &'static str {
    match reason {
        Termination::Complete => "完成",
        Termination::Timeout => "超时，覆盖不全",
        Termination::Cancelled => "已取消",
        Termination::FastLimit => "达到搜索上限",
        Termination::RequestBudget => "达到请求上限",
        Termination::SourceUnavailable => "上游暂不可用",
        Termination::SnapshotIncomplete => "有限覆盖",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::perform;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn renders_black_background_and_full_brand_at_supported_sizes() {
        for (w, h) in [(80, 24), (60, 22), (41, 16), (39, 16)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| render(f, &App::new(Mode::Live))).unwrap();
            let screen = terminal.backend().to_string();
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(0, 0)].bg, Color::Rgb(0, 0, 0));
            for row in buffer.content.chunks(w.into()) {
                let mut col = 0;
                while col < row.len() {
                    let cell = &row[col];
                    assert!(matches!(cell.bg, BG | ACTIVE), "{cell:?}");
                    // Ratatui resets the hidden second cell of a wide glyph.
                    col += cell.symbol().width().max(1);
                }
            }
            if w == 80 {
                for row in LOGO {
                    assert!(row.is_ascii() && screen.contains(row), "{screen}");
                }
            } else {
                assert!(screen.contains("RailOptimizer"));
            }
            for text in ["行程查询", "12306 实时", "VNP", "Enter", "GTFS", "F7 更新"] {
                assert!(screen.contains(text), "missing {text} in {screen}");
            }
        }
    }

    #[test]
    fn demo_with_two_waypoints_excludes_direct_bypass() {
        let app = App::new(Mode::Demo);
        let req = app
            .form()
            .request(app.mode, &app.demo, app.stations())
            .unwrap();
        let answer = perform(
            req,
            None,
            &app.demo,
            &std::sync::OnceLock::new(),
            railopt_journey::Goal::Overall,
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        assert_eq!(answer.required, ["衡阳东", "长沙南"]);
        assert!(!answer.result.itineraries.is_empty());
        assert!(
            answer
                .result
                .itineraries
                .iter()
                .flat_map(|p| &p.legs)
                .all(|leg| leg.train_no != "G901")
        );
    }
}
