use super::*;

fn record(action: Action, source: &str) -> Recorder {
    let bindings = Bindings::parse(source).unwrap();
    let command = shortcut_commands()
        .into_iter()
        .find(|c| c.action == action)
        .unwrap();
    Recorder::new(Menu::Shortcuts, 1, &command, &bindings).unwrap()
}

#[test]
fn confirm_the_actual_owner_and_no_other() {
    let keys = Bindings::default();
    let mut rec = record(Action::New, "");
    rec.capture(&Keystroke::parse("ctrl-shift-o").unwrap(), &keys);
    assert!(rec.conflict && rec.detail.contains("Show all terminals"));
    let change = rec.change.unwrap();
    assert!(
        change
            .apply("ctrl-shift-o = 'paste'", rec.target, &rec.before)
            .is_err()
    );
    assert!(
        change
            .apply("ctrl-shift-n = 'new-tab'", rec.target, &rec.before)
            .is_err()
    );
    let after = change
        .apply("ctrl-m = 'copy'", rec.target, &rec.before)
        .unwrap();
    let keys = Bindings::parse(&after).unwrap();
    assert_eq!(keys.label(Action::Copy), "Ctrl M");
    assert_eq!(keys.label(Action::New), "Ctrl Shift O");
    assert_eq!(keys.label(Action::Overview), "");
}

#[test]
fn typing_keys_cancel_the_previous_draft() {
    let mut rec = record(Action::New, "");
    let keys = Bindings::default();
    rec.capture(&Keystroke::parse("f8").unwrap(), &keys);
    assert!(rec.change.is_some());
    rec.capture(&Keystroke::parse("t").unwrap(), &keys);
    assert!(rec.change.is_none());
}

#[test]
fn resetting_does_not_take_another_actions_key() {
    let source = "ctrl-shift-t = 'copy'\nf7 = 'new-tab'";
    let mut rec = record(Action::New, source);
    rec.clear_or_restore(true, &Bindings::parse(source).unwrap());
    assert_eq!(rec.display, "No shortcut");
    let after = rec
        .change
        .unwrap()
        .apply(source, rec.target, &rec.before)
        .unwrap();
    let keys = Bindings::parse(&after).unwrap();
    assert_eq!(keys.label(Action::New), "");
    assert_eq!(keys.label(Action::Copy), "Ctrl Shift T");
}
