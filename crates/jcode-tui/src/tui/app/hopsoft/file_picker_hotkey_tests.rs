//! HOPSOFT: file picker hotkey routing in remote mode.
use super::*;

fn press(
    rt: &tokio::runtime::Runtime,
    app: &mut App,
    remote: &mut crate::tui::backend::RemoteConnection,
    c: char,
) {
    rt.block_on(app.handle_remote_key(KeyCode::Char(c), KeyModifiers::CONTROL, remote))
        .unwrap();
}

#[test]
fn ctrl_o_toggles_the_file_picker_and_ctrl_t_stays_upstream_queue_mode() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut app = create_test_app();
    let mut remote = crate::tui::backend::RemoteConnection::dummy();

    press(&rt, &mut app, &mut remote, 'o');
    assert!(
        app.file_picker.try_read().unwrap().visible,
        "Ctrl+O must open the file picker"
    );
    press(&rt, &mut app, &mut remote, 'o');
    assert!(
        !app.file_picker.try_read().unwrap().visible,
        "Ctrl+O must close the file picker"
    );

    let queue_before = app.queue_mode;
    press(&rt, &mut app, &mut remote, 't');
    assert!(
        !app.file_picker.try_read().unwrap().visible,
        "Ctrl+T is upstream's queue-mode key and must not open the picker"
    );
    assert_ne!(
        app.queue_mode, queue_before,
        "Ctrl+T must toggle queue mode"
    );
}
