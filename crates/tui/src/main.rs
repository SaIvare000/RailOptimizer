mod app;
mod cli;
mod form;
mod route_map;
mod station_book;
mod ui;
mod update;

use app::App;
use crossterm::event::{self, Event};
use form::Mode;
use railopt_data::gtfs::{Timetable, cache_path, load_installed};
use std::path::Path;
use std::{io, time::Duration};

fn main() -> std::process::ExitCode {
    match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [arg] if matches!(arg.as_str(), "-h" | "--help") => {
            println!(
                "RailOptimizer {} · 12306 只读行程优化\n用法：RailOptimizer [--demo | --timetable-info | --import-gtfs 文件.zip]\n默认进入 12306 实时模式。\n非交互 JSON 查询：RailOptimizer search --help",
                env!("CARGO_PKG_VERSION")
            );
        }
        [] => return run(Mode::Live),
        [command, args @ ..] if command == "search" => return cli::run(args),
        [arg] if arg == "--demo" => return run(Mode::Demo),
        [arg] if arg == "--timetable-info" => return timetable_command(load_installed()),
        [arg, path] if arg == "--import-gtfs" => {
            return timetable_command(Timetable::import(Path::new(path)).and_then(|table| {
                table.save(&cache_path())?;
                Ok(table)
            }));
        }
        _ => {
            eprintln!("用法：RailOptimizer [--demo | --timetable-info | --import-gtfs 文件.zip]");
            return std::process::ExitCode::FAILURE;
        }
    }
    std::process::ExitCode::SUCCESS
}

fn timetable_command(result: Result<Timetable, String>) -> std::process::ExitCode {
    match result {
        Ok(table) => {
            println!(
                "GTFS {} · {} 站 · {} 个车次模板 · 跳过 {} 个无效模板 · {} 至 {}\n{}",
                table.version,
                table.stations.len(),
                table.train_count(),
                table.skipped,
                table.first_day,
                table.last_day,
                cache_path().display()
            );
            std::process::ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(mode: Mode) -> std::process::ExitCode {
    let mut app = App::new(mode);
    let result = run_terminal(&mut app);
    app.shutdown();
    if let Err(err) = result {
        eprintln!("无法运行 RailOptimizer 终端界面：{err}");
        #[cfg(windows)]
        {
            use std::io::IsTerminal;
            if io::stdin().is_terminal() {
                eprintln!("按 Enter 退出。");
                let _ = io::stdin().read_line(&mut String::new());
            }
        }
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn run_terminal(app: &mut App) -> io::Result<()> {
    let result = (|| {
        let mut terminal = ratatui::try_init()?;
        #[cfg(unix)]
        crossterm::execute!(io::stdout(), event::EnableBracketedPaste)?;
        app.init_catalog();
        while !app.quit {
            app.collect();
            terminal.draw(|frame| ui::render(frame, app))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(key) => app.key(key),
                    Event::Paste(text) => app.paste(&text),
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    #[cfg(unix)]
    let _ = crossterm::execute!(io::stdout(), event::DisableBracketedPaste);
    result.and(ratatui::try_restore())
}
