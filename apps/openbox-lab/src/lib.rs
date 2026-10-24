//! Inception workbench. These are scripted fixtures, not the production engine.

use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    widgets::{Block, Paragraph, Wrap},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Passive,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Running,
    AwaitingApproval,
    Completed,
    Denied,
}

/// A disposable, in-memory scenario driver. It executes no external effects.
pub struct App {
    mode: Mode,
    status: Status,
    cursor: usize,
    effects: usize,
    trace: Vec<String>,
}

impl App {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            status: Status::Ready,
            cursor: 0,
            effects: 0,
            trace: Vec::new(),
        }
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn status(&self) -> Status {
        self.status
    }
    /// Number of simulated writes, not real tool executions.
    pub fn effects(&self) -> usize {
        self.effects
    }
    pub fn trace(&self) -> &[String] {
        &self.trace
    }

    pub fn on_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Char('1') => *self = Self::new(Mode::Passive),
            KeyCode::Char('2') => *self = Self::new(Mode::Active),
            KeyCode::Char('r') => *self = Self::new(self.mode),
            KeyCode::Char(' ') | KeyCode::Enter => self.step(),
            KeyCode::Char('y') if self.status == Status::AwaitingApproval => {
                self.trace.push("approval.accepted call=lab-write-1".into());
                self.status = Status::Running;
            }
            KeyCode::Char('n') if self.status == Status::AwaitingApproval => {
                self.trace
                    .push("approval.denied call=lab-write-1; no simulated write".into());
                self.status = Status::Denied;
            }
            _ => {}
        }
        false
    }

    fn step(&mut self) {
        if matches!(
            self.status,
            Status::AwaitingApproval | Status::Completed | Status::Denied
        ) {
            return;
        }
        self.status = Status::Running;
        let event = match self.cursor {
            0 => match self.mode {
                Mode::Passive => "agent.tool_call call=caller-tool-1 source=scripted-agent",
                Mode::Active => "observer.phase before_model source=scripted-runtime-hook",
            },
            1 => "capability.activated id=lab-run-1; shared scenario driver",
            2 => "model.scripted; no network request",
            3 => "evidence.observed source=lab-source-1 evidence=E42",
            4 => {
                self.status = Status::AwaitingApproval;
                "tool.proposed call=lab-write-1; awaiting y/n"
            }
            5 => {
                self.effects += 1;
                "tool.result call=lab-write-1 evidence=E42; simulated receipt"
            }
            _ => {
                self.status = Status::Completed;
                match self.mode {
                    Mode::Passive => "tool.return call=caller-tool-1 evidence=E42",
                    Mode::Active => "observer.completed; original evidence=E42 remains visible",
                }
            }
        };
        self.trace.push(event.into());
        self.cursor += 1;
    }
}

pub fn draw(frame: &mut Frame, app: &App) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(7),
        Constraint::Length(5),
    ])
    .areas(frame.area());
    let mode = format!("{:?}", app.mode).to_uppercase();
    let status = format!("{:?}", app.status).to_uppercase();
    frame.render_widget(
        Paragraph::new(format!(
            "{mode} / {status} / simulated writes: {}\nCallable / Observer: one local workbench.",
            app.effects
        ))
        .block(Block::bordered().title(" OpenBox Lab - Scripted fixture ")),
        header,
    );
    let [timeline, scope] =
        Layout::horizontal([Constraint::Percentage(68), Constraint::Percentage(32)]).areas(body);
    let text = if app.trace.is_empty() {
        "Press Space to start.".into()
    } else {
        app.trace.join("\n\n")
    };
    frame.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(" Event timeline / original evidence ")),
        timeline,
    );
    frame.render_widget(Paragraph::new(
        "READY\nLocal TUI + headless tests\n\nSCRIPTED\nAgent tool call / Hook\nModel / tool receipts\n\nPLANNED\nProduction kernel\nReal providers + watchers\nDurable resume + Python bridge"
    ).wrap(Wrap { trim: false }).block(Block::bordered().title(" Migration scope ")), scope);
    frame.render_widget(Paragraph::new(
        "1 Agent Tool call | 2 Observer Hook | Space step | y/n approval | r reset | q quit\nNo live model, external write, durable checkpoint or Python parity is claimed."
    ).wrap(Wrap { trim: false }).block(Block::bordered().title(" Controls ")), footer);
}
