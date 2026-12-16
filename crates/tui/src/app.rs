use crate::{
    form::{FIELDS, Form, Mode, Request},
    station_book, update,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use railopt_core::{Itinerary, Snapshot, Status};
use railopt_data::gtfs::{Timetable, load_installed};
use railopt_journey::{Answer, Goal, demo, search_timetable_with_updates, solve};
use railopt_provider::{Railway, StationName, read_station_cache, save_station_cache};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Form,
    Stations,
    Results,
    Detail,
}

#[derive(Clone, Copy)]
pub enum Sort {
    Overall,
    Fastest,
    Cheapest,
    Comfort,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overall => "综合",
            Self::Fastest => "最快",
            Self::Cheapest => "最低价",
            Self::Comfort => "舒适",
        }
    }

    pub(crate) fn goal(self) -> Goal {
        match self {
            Self::Overall => Goal::Overall,
            Self::Fastest => Goal::Fastest,
            Self::Cheapest => Goal::Cheapest,
            Self::Comfort => Goal::Comfort,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Overall => Self::Fastest,
            Self::Fastest => Self::Cheapest,
            Self::Cheapest => Self::Comfort,
            Self::Comfort => Self::Overall,
        }
    }

    pub(crate) fn compare(self, a: &Itinerary, b: &Itinerary) -> std::cmp::Ordering {
        let status_group = |status| u8::from(status != Status::Verified);
        status_group(a.status)
            .cmp(&status_group(b.status))
            .then_with(|| match self {
                Self::Overall => a.score.total_cmp(&b.score),
                Self::Fastest => a.objectives[0].cmp(&b.objectives[0]),
                Self::Cheapest => a
                    .total_price_fen
                    .unwrap_or(i64::MAX)
                    .cmp(&b.total_price_fen.unwrap_or(i64::MAX)),
                Self::Comfort => a.objectives[4].cmp(&b.objectives[4]),
            })
            .then_with(|| a.score.total_cmp(&b.score))
    }
}

struct Job {
    handle: JoinHandle<Result<Answer, String>>,
    preview: Receiver<Answer>,
    requests_before: usize,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct StationJob {
    handle: JoinHandle<Result<(Vec<StationName>, bool), String>>,
    cancel: Arc<AtomicBool>,
}

pub struct App {
    pub screen: Screen,
    pub mode: Mode,
    live_form: Form,
    demo_form: Form,
    pub demo: Arc<Snapshot>,
    pub answer: Option<Answer>,
    pub order: Vec<(bool, usize)>,
    pub selected: usize,
    pub detail_scroll: u16,
    pub sort: Sort,
    timetable: Arc<OnceLock<Timetable>>,
    update_job: Option<update::Job>,
    update_status: String,
    pub notice: Option<String>,
    pub quit: bool,
    pub station_matches: Vec<usize>,
    pub station_choice: Option<usize>,
    pub station_notice: String,
    station_input_edited: bool,
    catalog_initialized: bool,
    station_job: Option<StationJob>,
    live_stations: Arc<[StationName]>,
    demo_stations: Vec<StationName>,
    job: Option<Job>,
    // Keep the anonymous session and any active cooldown across searches.
    railway: Option<Arc<Railway>>,
}

impl App {
    pub fn new(mode: Mode) -> Self {
        let demo = Arc::new(demo().0);
        let demo_stations = station_book::demo_entries(&demo);
        Self {
            screen: Screen::Form,
            mode,
            live_form: Form::new(Mode::Live),
            demo_form: Form::new(Mode::Demo),
            demo,
            answer: None,
            order: Vec::new(),
            selected: 0,
            detail_scroll: 0,
            sort: Sort::Overall,
            timetable: Arc::new(OnceLock::new()),
            update_job: None,
            update_status: String::new(),
            notice: None,
            quit: false,
            station_matches: Vec::new(),
            station_choice: None,
            station_notice: "内置常用站".into(),
            station_input_edited: false,
            catalog_initialized: false,
            station_job: None,
            live_stations: station_book::fallback().into(),
            demo_stations,
            job: None,
            railway: None,
        }
    }

    pub fn form(&self) -> &Form {
        match self.mode {
            Mode::Live => &self.live_form,
            Mode::Demo => &self.demo_form,
        }
    }

    fn form_mut(&mut self) -> &mut Form {
        match self.mode {
            Mode::Live => &mut self.live_form,
            Mode::Demo => &mut self.demo_form,
        }
    }

    pub fn stations(&self) -> &[StationName] {
        match self.mode {
            Mode::Live => &self.live_stations,
            Mode::Demo => &self.demo_stations,
        }
    }

    pub fn timetable(&self) -> Option<&Timetable> {
        self.timetable.get()
    }

    fn live_client(&mut self) -> Result<Arc<Railway>, String> {
        if let Some(client) = &self.railway {
            return Ok(client.clone());
        }
        let client = Arc::new(Railway::new(None).map_err(|e| e.to_string())?);
        self.railway = Some(client.clone());
        Ok(client)
    }

    pub fn init_catalog(&mut self) {
        if self.mode != Mode::Live || self.catalog_initialized {
            return;
        }
        self.catalog_initialized = true;
        self.start_update(false);
        if let Ok(entries) = read_station_cache(&station_book::cache_path()) {
            self.live_stations = entries.into();
            self.station_notice = "本地目录".into();
        } else {
            self.refresh_catalog();
        }
    }

    fn start_update(&mut self, install: bool) {
        if self.update_job.is_none() && self.mode == Mode::Live {
            self.update_status = "检查中…".into();
            self.update_job = Some(update::start(self.timetable.clone(), install));
        }
    }

    pub fn update_line(&self) -> String {
        let version = self.timetable().map_or("—", |t| t.version.as_str());
        let action = if self.update_job.is_none() {
            "F7 更新  "
        } else {
            ""
        };
        format!("GTFS {version}  {action}{}", self.update_status)
    }

    fn collect_update(&mut self) {
        let Some(job) = &self.update_job else { return };
        if let Some(message) = job.progress.try_iter().last() {
            self.update_status = message;
        }
        // Keep active searches and their route maps on the same snapshot.
        if !job.handle.is_finished() || self.job.is_some() || self.screen != Screen::Form {
            return;
        }
        let job = self.update_job.take().unwrap();
        let result = job.handle.join().unwrap_or(Err("更新中断"));
        if let Some(message) = job.progress.try_iter().last() {
            self.update_status = message;
        }
        match result {
            Ok(Some(table)) => self.timetable = Arc::new(OnceLock::from(table)),
            Ok(None) => {}
            Err(error) => self.update_status = error.into(),
        }
    }

    fn refresh_catalog(&mut self) {
        if self.mode != Mode::Live || self.station_job.is_some() {
            return;
        }
        let result = self.live_client().and_then(|client| {
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let path = station_book::cache_path();
            let handle = thread::Builder::new()
                .name("railopt-stations".into())
                .spawn(move || {
                    let entries = client
                        .station_catalog(Instant::now() + Duration::from_secs(11), &flag)
                        .map_err(|err| err.to_string())?;
                    let saved = save_station_cache(&path, &entries).is_ok();
                    Ok((entries, saved))
                })
                .map_err(|err| err.to_string())?;
            Ok(StationJob { handle, cancel })
        });
        match result {
            Ok(job) => {
                self.station_job = Some(job);
                self.station_notice = "正在同步车站目录…".into();
            }
            Err(error) => self.station_notice = format!("目录同步失败：{error}"),
        }
    }

    fn collect_catalog(&mut self) {
        if !self
            .station_job
            .as_ref()
            .is_some_and(|job| job.handle.is_finished())
        {
            return;
        }
        match self.station_job.take().unwrap().handle.join() {
            Ok(Ok((entries, saved))) => {
                self.live_stations = entries.into();
                self.station_notice = if saved {
                    "已保存到本地"
                } else {
                    "仅本次可用，缓存写入失败"
                }
                .into();
                if self.mode == Mode::Live && self.station_input_edited {
                    self.update_matches();
                }
            }
            Ok(Err(error)) => self.station_notice = format!("目录同步失败：{error}"),
            Err(_) => self.station_notice = "车站目录任务意外结束".into(),
        }
    }

    fn update_matches(&mut self) {
        self.station_input_edited = self.form().station_token().is_some();
        self.station_matches = self.form().station_token().map_or_else(Vec::new, |r| {
            station_book::suggest(self.stations(), self.form().value()[r].trim())
        });
        self.station_choice = None;
    }

    fn close_matches(&mut self) {
        self.station_input_edited = false;
        self.station_matches.clear();
        self.station_choice = None;
    }

    fn step_station(&mut self, forward: bool) {
        let end = self.station_matches.len() - 1;
        self.station_choice = Some(match (self.station_choice, forward) {
            (Some(i), true) => (i + 1).min(end),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => end,
        });
    }

    // An explicit code/name can be submitted as before. An unfinished token can be
    // accepted with Enter or Tab. A homonym needs an explicit candidate selection.
    fn accept_station(&mut self) -> bool {
        let [first, ..] = self.station_matches.as_slice() else {
            return false;
        };
        let index = if let Some(i) = self.station_choice {
            self.station_matches[i]
        } else {
            let form = self.form();
            let text = form.value()[form.station_token().unwrap()].trim();
            match station_book::canonical_matches(self.stations(), text)
                .take(2)
                .count()
            {
                1 => return false,
                2 => {
                    self.notice = Some("站名有重名，请用方向键选择电报码。".into());
                    return true;
                }
                _ => {}
            }
            *first
        };
        let station = &self.stations()[index];
        let value = format!("{} [{}]", station.name, station.code);
        self.form_mut().complete_station(&value);
        self.notice = None;
        self.close_matches();
        true
    }

    pub fn working(&self) -> Option<(u64, bool)> {
        self.job.as_ref().map(|job| {
            (
                job.started.elapsed().as_secs(),
                job.cancel.load(Ordering::Relaxed),
            )
        })
    }

    pub fn verification_progress(&self) -> Option<usize> {
        let job = self.job.as_ref()?;
        let railway = self.railway.as_ref()?;
        Some(railway.requests_sent().saturating_sub(job.requests_before))
    }

    pub fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let req = self
            .form()
            .request(self.mode, &self.demo, self.stations())?;
        let railway = (req.mode == Mode::Live)
            .then(|| self.live_client().ok())
            .flatten();
        self.close_matches();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let demo = self.demo.clone();
        let timetable = self.timetable.clone();
        let goal = self.sort.goal();
        let requests_before = railway.as_ref().map_or(0, |r| r.requests_sent());
        let (sender, preview) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("railopt-search".into())
            .spawn(move || {
                perform(
                    req,
                    railway.as_deref(),
                    &demo,
                    &timetable,
                    goal,
                    &flag,
                    Some(sender),
                )
            })
            .map_err(|err| format!("无法启动查询：{err}"))?;
        self.notice = None;
        self.answer = None;
        self.job = Some(Job {
            handle,
            preview,
            requests_before,
            cancel,
            started: Instant::now(),
        });
        Ok(())
    }

    pub fn shutdown(&self) {
        self.cancel();
        if let Some(job) = &self.station_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn collect(&mut self) {
        self.collect_update();
        self.collect_catalog();
        let Some(job) = self.job.as_ref() else {
            return;
        };
        if !job.handle.is_finished() {
            if !job.cancel.load(Ordering::Relaxed)
                && let Some(answer) = job.preview.try_iter().last()
            {
                self.show_answer(answer);
            }
            return;
        }
        let job = self.job.take().unwrap();
        let done = job.handle.join();
        if job.cancel.load(Ordering::Relaxed) {
            self.notice = Some("查询已取消。".into());
            return;
        }
        match done {
            Ok(Ok(answer)) => self.show_answer(answer),
            Ok(Err(err)) => {
                self.notice = Some(err);
                self.screen = Screen::Form;
            }
            Err(_) => {
                self.notice = Some("查询任务意外结束。".into());
                self.screen = Screen::Form;
            }
        }
    }

    fn show_answer(&mut self, answer: Answer) {
        let previous = self.answer.take();
        let preserve = self.selected > 0 || self.screen == Screen::Detail;
        let selected = previous
            .as_ref()
            .zip(self.order.get(self.selected).filter(|_| preserve))
            .map(|(answer, &index)| itinerary(answer, index));
        self.answer = Some(answer);
        self.reorder(self.sort);
        let matching_row = selected.and_then(|old| {
            (0..self.order.len()).find(|&row| {
                let new = self.path(row).unwrap();
                same_route(old, new)
                    && old.legs.iter().zip(&new.legs).all(|(a, b)| {
                        a.key.seat_class == "unverified" || a.key.seat_class == b.key.seat_class
                    })
            })
        });
        self.selected = matching_row.unwrap_or(0);
        if self.screen != Screen::Detail || matching_row.is_none() {
            self.screen = Screen::Results;
        }
    }

    fn reorder(&mut self, sort: Sort) {
        self.sort = sort;
        self.selected = 0;
        let Some(answer) = &self.answer else { return };
        let result = &answer.result;
        self.order = (0..result.itineraries.len())
            .map(|i| (false, i))
            .chain((0..result.pending.len()).map(|i| (true, i)))
            .collect();
        self.order
            .sort_by(|&a, &b| sort.compare(itinerary(answer, a), itinerary(answer, b)));
    }

    pub fn path(&self, row: usize) -> Option<&Itinerary> {
        Some(itinerary(self.answer.as_ref()?, *self.order.get(row)?))
    }

    pub fn paste(&mut self, text: &str) {
        if self.screen == Screen::Form && self.job.is_none() {
            self.notice = None;
            self.form_mut().insert(text.chars());
            self.update_matches();
        }
    }

    pub fn key(&mut self, event: KeyEvent) {
        if event.kind == KeyEventKind::Release {
            return;
        }
        let control = event.modifiers.contains(KeyModifiers::CONTROL);
        if control && matches!(event.code, KeyCode::Char('c' | 'q')) {
            self.cancel();
            self.quit = true;
            return;
        }
        if self.job.is_some()
            && matches!(self.screen, Screen::Form | Screen::Results)
            && event.code == KeyCode::Esc
        {
            self.cancel();
            self.screen = Screen::Form;
            return;
        }
        if self.job.is_some() && self.screen == Screen::Form {
            return;
        }
        match self.screen {
            Screen::Form => self.edit(event.code, control),
            Screen::Stations => match event.code {
                KeyCode::Esc | KeyCode::F(3) => self.screen = Screen::Form,
                KeyCode::Down => self.detail_scroll = self.detail_scroll.saturating_add(1),
                KeyCode::Up => self.detail_scroll = self.detail_scroll.saturating_sub(1),
                KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(8),
                KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(8),
                KeyCode::Home => self.detail_scroll = 0,
                KeyCode::F(4) => self.refresh_catalog(),
                _ => {}
            },
            Screen::Results => self.result_key(event.code),
            Screen::Detail => match event.code {
                KeyCode::Esc => self.screen = Screen::Results,
                KeyCode::Down => self.detail_scroll = self.detail_scroll.saturating_add(1),
                KeyCode::Up => self.detail_scroll = self.detail_scroll.saturating_sub(1),
                KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(8),
                KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(8),
                KeyCode::Home => self.detail_scroll = 0,
                _ => {}
            },
        }
    }

    fn edit(&mut self, key: KeyCode, control: bool) {
        if matches!(key, KeyCode::Enter | KeyCode::Tab) && self.accept_station() {
            return;
        }
        if matches!(key, KeyCode::Up | KeyCode::Down) && !self.station_matches.is_empty() {
            self.step_station(key == KeyCode::Down);
            return;
        }
        if key == KeyCode::Enter || key == KeyCode::F(5) {
            if let Err(err) = self.start() {
                self.notice = Some(err);
            }
            return;
        }
        if key == KeyCode::F(2) {
            self.mode = if self.mode == Mode::Live {
                Mode::Demo
            } else {
                Mode::Live
            };
            self.notice = None;
            self.close_matches();
            self.init_catalog();
            return;
        }
        if key == KeyCode::F(7) {
            self.start_update(true);
            return;
        }
        if key == KeyCode::F(6) {
            self.sort = self.sort.next();
            return;
        }
        if key == KeyCode::F(4) {
            self.refresh_catalog();
            return;
        }
        if key == KeyCode::F(3) {
            self.close_matches();
            self.detail_scroll = 0;
            self.screen = Screen::Stations;
            return;
        }
        if key == KeyCode::Esc {
            if self.station_matches.is_empty() {
                self.quit = true;
            }
            self.close_matches();
            return;
        }
        self.notice = None;
        let form = self.form_mut();
        match key {
            KeyCode::Tab | KeyCode::Down => {
                form.focus(1);
                self.close_matches();
                return;
            }
            KeyCode::BackTab | KeyCode::Up => {
                form.focus(-1);
                self.close_matches();
                return;
            }
            KeyCode::Home => form.cursor = 0,
            KeyCode::End => form.cursor = form.value().len(),
            KeyCode::Left => form.left(),
            KeyCode::Right => form.right(),
            KeyCode::Backspace if form.cursor > 0 => {
                form.left();
                form.delete();
            }
            KeyCode::Delete => form.delete(),
            KeyCode::Char('u' | 'a') if control => form.clear(),
            KeyCode::Char(ch) if !control => form.insert(std::iter::once(ch)),
            _ => return,
        }
        self.update_matches();
    }

    fn result_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Esc => self.screen = Screen::Form,
            KeyCode::Down if self.selected + 1 < self.order.len() => self.selected += 1,
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.order.len().saturating_sub(1),
            KeyCode::PageDown => {
                self.selected = (self.selected + 8).min(self.order.len().saturating_sub(1))
            }
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(8),
            KeyCode::Enter if !self.order.is_empty() => {
                self.detail_scroll = 0;
                self.screen = Screen::Detail;
            }
            KeyCode::Char('1') => self.reorder(Sort::Overall),
            KeyCode::Char('2') => self.reorder(Sort::Fastest),
            KeyCode::Char('3') => self.reorder(Sort::Cheapest),
            KeyCode::Char('4') => self.reorder(Sort::Comfort),
            _ => {}
        }
    }
}

pub fn perform(
    req: Request,
    railway: Option<&Railway>,
    demo: &Snapshot,
    timetable: &OnceLock<Timetable>,
    goal: Goal,
    cancel: &AtomicBool,
    preview: Option<Sender<Answer>>,
) -> Result<Answer, String> {
    match req.mode {
        Mode::Demo => solve(demo.clone(), &req.query, &req.via, None, cancel),
        Mode::Live => {
            if timetable.get().is_none() {
                let _ = timetable.set(load_installed()?);
            }
            search_timetable_with_updates(
                timetable.get().unwrap(),
                railway,
                &req.query,
                &req.via,
                goal,
                cancel,
                move |answer| {
                    if let Some(sender) = &preview {
                        let _ = sender.send(answer);
                    }
                },
            )
        }
    }
}

pub fn same_route(a: &Itinerary, b: &Itinerary) -> bool {
    a.legs.len() == b.legs.len()
        && a.legs.iter().zip(&b.legs).all(|(l, r)| {
            l.key.trip_id == r.key.trip_id
                && l.key.service_date == r.key.service_date
                && l.from == r.from
                && l.to == r.to
                && l.depart == r.depart
                && l.arrive == r.arrive
        })
}

fn itinerary(answer: &Answer, (pending, index): (bool, usize)) -> &Itinerary {
    if pending {
        &answer.result.pending[index]
    } else {
        &answer.result.itineraries[index]
    }
}

pub fn focused_help(app: &App) -> &'static str {
    FIELDS[app.form().focused].help
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Duration;

    fn screen(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|frame| crate::ui::render(frame, app))
            .unwrap();
        terminal.backend().to_string()
    }

    fn demo_answer(app: &App) -> Answer {
        let req = app
            .form()
            .request(app.mode, &app.demo, app.stations())
            .unwrap();
        perform(
            req,
            None,
            &app.demo,
            &app.timetable,
            Goal::Overall,
            &AtomicBool::new(false),
            None,
        )
        .unwrap()
    }

    #[test]
    fn navigate_and_refresh_while_reading_detail() {
        let mut app = App::new(Mode::Demo);
        let form = screen(&app, 80, 24);
        assert!(form.contains("行程查询") && form.contains("最多购票段"));
        app.show_answer(demo_answer(&app));
        let results = screen(&app, 80, 24);
        assert!(results.contains("G905") && results.contains("已核实"));
        assert!(screen(&app, 120, 30).contains("线路示意"));
        app.key(KeyCode::Char('3').into());
        app.key(KeyCode::Enter.into());
        app.show_answer(demo_answer(&app));
        assert!(app.screen == Screen::Detail && matches!(app.sort, Sort::Cheapest));
        let detail = screen(&app, 80, 24);
        for text in [
            "线路示意",
            "广州南",
            "衡阳东",
            "长沙南",
            "武汉站",
            "G905",
            "Esc 返回",
        ] {
            assert!(detail.contains(text), "missing {text}: {detail}");
        }
        assert!(!detail.contains("+08:00"));
        app.key(KeyCode::PageDown.into());
        app.key(KeyCode::PageDown.into());
        let narrow = screen(&app, 39, 16);
        assert!(narrow.contains("线路示意") && narrow.contains("广州南"));
        app.key(KeyCode::Esc.into());
        let small_results = screen(&app, 39, 16);
        assert!(small_results.contains("已核实"));
        app.key(KeyCode::Esc.into());
        assert!(app.screen == Screen::Form);
    }

    #[test]
    fn alternative_fares_keep_the_selected_seats_on_refresh() {
        let mut app = App::new(Mode::Demo);
        app.show_answer(demo_answer(&app));
        let second = app.path(1).unwrap().clone();
        assert!(same_route(app.path(0).unwrap(), &second));
        assert_ne!(app.path(0).unwrap().total_price_fen, second.total_price_fen);
        let view = screen(&app, 120, 26);
        let col = |text: &str| {
            use unicode_width::UnicodeWidthStr;
            view.lines()
                .find_map(|row| row.split_once(text).map(|(left, _)| left.width()))
                .unwrap()
        };
        assert_eq!(
            col("395.00"),
            col("380.00"),
            "grouped fares must share the price column"
        );
        assert_eq!(col("席别"), col("二等座"));
        app.key(KeyCode::Down.into());
        let view = screen(&app, 80, 24);
        assert!(view.contains("席别") && view.contains("> 09:05 12:56"));
        app.key(KeyCode::Enter.into());
        app.show_answer(demo_answer(&app));
        assert_eq!(
            app.path(app.selected).unwrap().total_price_fen,
            second.total_price_fen
        );
        assert!(app.screen == Screen::Detail);
    }

    #[test]
    fn clock_is_shared_only_for_the_same_observation_minute() {
        let mut app = App::new(Mode::Demo);
        let mut answer = demo_answer(&app);
        let path = &mut answer.result.itineraries[0];
        assert_eq!(path.legs.len(), 2);
        for (leg, stamp) in path.legs.iter_mut().zip([120, 135]) {
            leg.observed_at = Some(stamp);
        }
        app.show_answer(answer);
        app.mode = Mode::Live;
        app.key(KeyCode::Enter.into());
        assert_eq!(screen(&app, 96, 32).matches("查于").count(), 1);
        app.answer.as_mut().unwrap().result.itineraries[0].legs[1].observed_at = Some(180);
        let detail = screen(&app, 96, 32);
        assert_eq!(detail.matches("查于").count(), 2);
        assert!(detail.contains("缺少坐标"));
    }

    #[test]
    fn compact_detail_groups_boarding_days_and_marks_arrival_offsets() {
        let mut app = App::new(Mode::Demo);
        let mut answer = demo_answer(&app);
        let path = &mut answer.result.itineraries[0];
        let base = path.legs[0].clone();
        path.legs = [
            ("10T11:00", "10T13:15"),
            ("10T22:10", "11T05:35"),
            ("11T08:00", "13T10:10"),
        ]
        .into_iter()
        .map(|(dep, arr)| railopt_core::Leg {
            depart: format!("2026-12-{dep}:00+08:00"),
            arrive: format!("2026-12-{arr}:00+08:00"),
            ..base.clone()
        })
        .collect();
        answer.result.itineraries.truncate(1);
        app.show_answer(answer);
        app.key(KeyCode::Enter.into());
        let text = screen(&app, 100, 35);
        assert_eq!(text.matches("2026-12-10").count(), 1);
        assert_eq!(text.matches("2026-12-11").count(), 1);
        assert!(text.contains("05:35 +1") && text.contains("10:10 +2"));
        assert!(!text.contains("+08:00") && !text.contains("11:00:00"));
    }

    #[test]
    #[ignore = "manual 12306 timing, uses the installed timetable and real network"]
    fn time_live_verification() {
        let mut app = App::new(Mode::Live);
        app.live_form.values[0] = "IOQ".into();
        app.live_form.values[1] = "FBZ".into();
        app.sort = Sort::Fastest;
        println!("IOQ → FBZ {}", app.live_form.values[2]);
        for pass in 1..=2 {
            let start = Instant::now();
            app.start().unwrap();
            let mut preview = None;
            let mut verified = None;
            while app.working().is_some() {
                app.collect();
                if !app.order.is_empty() && app.answer.is_some() {
                    preview.get_or_insert_with(|| start.elapsed());
                    if app.path(0).is_some_and(|it| it.status == Status::Verified) {
                        verified.get_or_insert_with(|| start.elapsed());
                    }
                }
                if app.working().is_some() {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            let answer = app.answer.as_ref().expect("query failed");
            let stats = &answer.result.stats;
            let report = answer.timetable.as_ref().unwrap();
            let first = app
                .path(0)
                .map(|it| it.legs.iter().map(|l| &l.train_no).collect::<Vec<_>>());
            println!(
                "pass={pass} preview={preview:.2?} first_verified={verified:.2?} complete={:.2?} groups={} requests={} hits={} verified={} first={first:?} error={:?}",
                start.elapsed(),
                report.groups,
                report.requests,
                stats.cache_hits,
                answer.result.itineraries.len(),
                report.failure
            );
            if report.failure.is_some() || stats.cache_misses == 0 {
                break;
            }
            app.screen = Screen::Form;
        }
    }
}
