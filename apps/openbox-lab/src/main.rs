use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use openbox_lab::{App, Mode, Status, draw};
use ratatui::{Terminal, backend::TestBackend};
use std::io;

fn main() -> io::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "openbox-lab [--active] [--headless] [--deny]\nScripted local workbench; no model requests or external effects."
        );
        return Ok(());
    }
    if args
        .iter()
        .any(|arg| !["--active", "--headless", "--deny"].contains(&arg.as_str()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unknown argument; see --help",
        ));
    }
    let mut app = App::new(if args.iter().any(|a| a == "--active") {
        Mode::Active
    } else {
        Mode::Passive
    });
    if args.iter().any(|a| a == "--headless") {
        for _ in 0..10 {
            app.on_key(KeyCode::Char(' '));
        }
        app.on_key(KeyCode::Char(if args.iter().any(|a| a == "--deny") {
            'n'
        } else {
            'y'
        }));
        for _ in 0..10 {
            app.on_key(KeyCode::Char(' '));
        }
        let mut terminal =
            Terminal::new(TestBackend::new(120, 32)).expect("infallible test backend");
        terminal
            .draw(|frame| draw(frame, &app))
            .expect("infallible test backend");
        for line in terminal.backend().buffer().content().chunks(120) {
            println!(
                "{}",
                line.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
            );
        }
        assert!(matches!(app.status(), Status::Completed | Status::Denied));
        return Ok(());
    }
    let mut terminal = ratatui::init();
    let result = (|| -> io::Result<()> {
        loop {
            terminal.draw(|frame| draw(frame, &app))?;
            if let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && app.on_key(key.code)
            {
                return Ok(());
            }
        }
    })();
    ratatui::restore();
    result
}
