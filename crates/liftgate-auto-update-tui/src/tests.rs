use ratatui::backend::TestBackend;

use super::*;

#[test]
fn renders_auto_update_manager_and_help_modal_without_panicking() {
    let init = AutoUpdateInitialView {
        switches: FleetSwitchSnapshot::default(),
        ledger: AutoUpdateLedger::default(),
        daemon_running: true,
        daemon_pid: Some(4242),
        local_idle: IdleGateEvaluation::Idle,
        lg_version: "0.2.23".to_owned(),
    };
    let mut app = AutoUpdateManagerApp::from_initial(init);
    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).unwrap();

    terminal
        .draw(|frame| draw_auto_update_manager(frame, &app))
        .unwrap();
    app.show_help = true;
    terminal
        .draw(|frame| draw_auto_update_manager(frame, &app))
        .unwrap();
}
