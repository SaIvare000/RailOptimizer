//! Small north-up sketch of the selected journey. Never used during routing.
use crate::{
    app::App,
    form::Mode,
    ui::{ACCENT, FG, MUTED, OK, WARM},
};
use railopt_core::Itinerary;
use ratatui::{
    style::Color,
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

type Point = (f64, f64);

// The offline fixture has invented station IDs. Positions from GTFS 20261124.
fn demo_point(id: &str) -> Option<Point> {
    Some(match id {
        "GZS" => (22.991414, 113.264038),
        "GZB" => (23.379447, 113.198433),
        "HNY" => (26.899696, 112.704490),
        "CSS" => (28.150078, 113.059881),
        "CSZ" => (28.197153, 113.008843),
        "WUH" => (30.609850, 114.418943),
        "HKO" => (30.621651, 114.249414),
        "YYE" => (29.368960, 113.202320),
        "SZZ" => (22.612036, 114.023947),
        _ => return None,
    })
}

struct Pin<'a> {
    index: usize,
    name: &'a str,
    icon: &'static str,
    color: Color,
}

pub fn lines<'a>(
    app: &'a App,
    path: &'a Itinerary,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let mut points = Vec::new();
    let mut pins = Vec::new();
    let table = app.timetable();
    let locate = |id: &str| match app.mode {
        Mode::Live => table?.coordinates.get(id).copied(),
        Mode::Demo => demo_point(id),
    };
    let missing = |name: &str| vec![Line::styled(format!("{name} · 缺少坐标"), MUTED)];
    let Some(first) = path.legs.first() else {
        return vec![];
    };
    let Some(start) = locate(&first.from) else {
        return missing(&first.from_name);
    };
    pins.push(Pin {
        index: 0,
        name: &first.from_name,
        icon: "●",
        color: OK,
    });
    points.push(start);
    for (i, leg) in path.legs.iter().enumerate() {
        let mut add_stop = |id: &str, name: &'a str| {
            if let Some(point) = locate(id) {
                if app
                    .answer
                    .as_ref()
                    .is_some_and(|a| a.required.iter().any(|n| n == name))
                {
                    pins.push(Pin {
                        index: points.len(),
                        name,
                        icon: "·",
                        color: FG,
                    });
                }
                points.push(point);
            }
        };
        match app.mode {
            Mode::Live => {
                if let Some(table) = table {
                    for code in table.intermediate_stops(leg) {
                        add_stop(code, &table.stations[code]);
                    }
                }
            }
            Mode::Demo => {
                if let Some(trip) = app.demo.trips.iter().find(|t| t.trip_id == leg.key.trip_id) {
                    for stop in &trip.stops[leg.key.board_seq + 1..leg.key.alight_seq] {
                        if let Some(station) =
                            app.demo.stations.iter().find(|s| s.id == stop.station_id)
                        {
                            add_stop(&station.id, &station.name);
                        }
                    }
                }
            }
        }
        let Some(end) = locate(&leg.to) else {
            return missing(&leg.to_name);
        };
        let (icon, color) = if i + 1 == path.legs.len() {
            ("■", WARM)
        } else if path.legs[i + 1].possible_seat_change {
            ("○", FG)
        } else {
            ("◆", ACCENT)
        };
        pins.push(Pin {
            index: points.len(),
            name: &leg.to_name,
            icon,
            color,
        });
        points.push(end);
    }
    sketch(&points, pins, width, height)
}

fn sketch(points: &[Point], pins: Vec<Pin<'_>>, width: usize, height: usize) -> Vec<Line<'static>> {
    let bounds = |axis: fn(&Point) -> f64| {
        points
            .iter()
            .map(axis)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
                (lo.min(x), hi.max(x))
            })
    };
    let (south, north) = bounds(|p| p.0);
    let (west, east) = bounds(|p| p.1);
    let cos = ((south + north) * 0.5).to_radians().cos();
    // Braille cells are two dots wide by four high. Keep the same distance scale on both axes.
    let scale = ((width - 4) as f64 * 2. / ((east - west) * cos).max(1e-9))
        .min((height - 2) as f64 * 4. / (north - south).max(1e-9));
    let dots: Vec<_> = points
        .iter()
        .map(|&(lat, lon)| {
            let x = width as f64 + (lon - (east + west) * 0.5) * cos * scale;
            let y = (height * 2) as f64 + ((north + south) * 0.5 - lat) * scale;
            (x.round() as i32, y.round() as i32)
        })
        .collect();
    let mut grid = vec![vec![0u8; width]; height];
    for pair in dots.windows(2) {
        let (x, y) = pair[0];
        let (dx, dy) = (pair[1].0 - x, pair[1].1 - y);
        let steps = dx.abs().max(dy.abs()).max(1);
        for step in 0..=steps {
            let col = (x + dx * step / steps) as usize;
            let row = (y + dy * step / steps) as usize;
            grid[row / 4][col / 2] |= [[1, 8], [2, 16], [4, 32], [64, 128]][row % 4][col % 2];
        }
    }
    let mut labels = vec![vec![]; height];
    let mut taken = vec![vec![false; width]; height];
    for pin in &pins {
        let (x, y) = dots[pin.index];
        taken[y as usize / 4][x as usize / 2] = true;
    }
    for pin in pins {
        let (x, y) = dots[pin.index];
        let (x, y) = (x as usize / 2, y as usize / 4);
        labels[y].push((x, pin.icon.to_owned(), pin.color));
        let len = pin.name.width();
        for row in [y, y.saturating_sub(1), y + 1, y.saturating_sub(2), y + 2] {
            if row >= height {
                continue;
            }
            let starts = [Some(x + 2), x.checked_sub(len + 1)];
            if let Some(col) = starts.into_iter().flatten().find(|&c| {
                c + len <= width
                    && !taken[row][c..c + len].iter().any(|&v| v)
                    && grid[row][c..c + len].iter().all(|&v| v == 0)
            }) {
                labels[row].push((col, pin.name.to_owned(), pin.color));
                taken[row][col..col + len].fill(true);
                break;
            }
        }
    }
    let mut lines = vec![Line::from(vec![
        Span::styled("线路示意", FG),
        Span::styled("   ↑ 北", MUTED),
    ])];
    for (row, mut items) in grid.into_iter().zip(labels) {
        items.sort_by_key(|item| item.0);
        let mut spans = Vec::new();
        let mut cursor = 0;
        let trace = |slice: &[u8]| {
            Span::styled(
                slice
                    .iter()
                    .map(|&mask| {
                        if mask == 0 {
                            ' '
                        } else {
                            char::from_u32(0x2800 + u32::from(mask)).unwrap()
                        }
                    })
                    .collect::<String>(),
                ACCENT,
            )
        };
        for (col, text, color) in items {
            if col < cursor {
                continue;
            }
            spans.push(trace(&row[cursor..col]));
            cursor = col + text.width();
            spans.push(Span::styled(text, color));
        }
        spans.push(trace(&row[cursor..]));
        lines.push(Line::from(spans));
    }
    lines
}
