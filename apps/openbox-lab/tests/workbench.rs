use crossterm::event::KeyCode;
use openbox_lab::{App, Mode, Status, draw};
use ratatui::{Terminal, backend::TestBackend};

#[test]
fn passive_fixture_is_an_agent_tool_call_with_a_correlated_return() {
    let mut app = App::new(Mode::Passive);
    app.on_key(KeyCode::Char(' '));
    assert!(app.trace()[0].contains("agent.tool_call call=caller-tool-1"));
    assert!(!app.trace()[0].contains("sdk"));
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    app.on_key(KeyCode::Char('y'));
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    assert_eq!(app.status(), Status::Completed);
    assert!(
        app.trace()
            .last()
            .unwrap()
            .contains("tool.return call=caller-tool-1")
    );
}

#[test]
fn both_entry_modes_reach_the_same_approval_gate_and_keep_evidence() {
    for mode in [Mode::Passive, Mode::Active] {
        let mut app = App::new(mode);
        for _ in 0..10 {
            app.on_key(KeyCode::Char(' '));
        }
        assert_eq!(app.status(), Status::AwaitingApproval);
        assert_eq!(app.effects(), 0);
        assert!(app.trace().iter().any(|e| e.contains("evidence=E42")));
        app.on_key(KeyCode::Char('y'));
        for _ in 0..10 {
            app.on_key(KeyCode::Char(' '));
        }
        assert_eq!(app.status(), Status::Completed);
        assert_eq!(app.effects(), 1);
        assert!(app.trace().iter().any(|e| e.contains("call=lab-write-1")));
    }
}

#[test]
fn denied_approval_never_records_a_write_and_cannot_be_later_overridden() {
    let mut app = App::new(Mode::Active);
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    app.on_key(KeyCode::Char('n'));
    app.on_key(KeyCode::Char('y'));
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    assert_eq!(app.status(), Status::Denied);
    assert_eq!(app.effects(), 0);
    assert!(!app.trace().iter().any(|e| e.contains("tool.result")));
}

#[test]
fn premature_approval_has_no_authority_and_mode_change_resets_the_run() {
    let mut app = App::new(Mode::Passive);
    app.on_key(KeyCode::Char('y'));
    assert_eq!(app.status(), Status::Ready);
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    assert_eq!(app.status(), Status::AwaitingApproval);
    app.on_key(KeyCode::Char('2'));
    assert_eq!(app.mode(), Mode::Active);
    assert_eq!(app.status(), Status::Ready);
    assert_eq!(app.effects(), 0);
}

#[test]
fn key_driven_state_changes_are_visible_through_the_terminal_backend() {
    let mut app = App::new(Mode::Passive);
    app.on_key(KeyCode::Char('2'));
    for _ in 0..10 {
        app.on_key(KeyCode::Char(' '));
    }
    app.on_key(KeyCode::Char('n'));
    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
    terminal.draw(|frame| draw(frame, &app)).unwrap();
    let screen = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(screen.contains("ACTIVE"));
    assert!(screen.contains("DENIED"));
    assert!(screen.contains("E42"));
    assert!(screen.contains("Scripted"));
}
