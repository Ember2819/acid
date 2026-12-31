use gpui::Modifiers;

use super::*;

const NEW: Binding = Binding::Action(Action::New);
const OVERVIEW: Binding = Binding::Action(Action::Overview);
const COPY: Binding = Binding::Action(Action::Copy);
const COMMANDS: Binding = Binding::Action(Action::Commands);
const DOCK: Binding = Binding::Action(Action::Dock);
const POP_OUT: Binding = Binding::Action(Action::PopOut);

/// Comments, alignment, quoting, spelling and order that edits must not disturb.
const FILE: &str = "\
# My keys

  ctrl-T   =  'overview'   # was: new tab
\"ctrl-,\" = \"passthrough\" # the editor needs this
# Two ways to copy
ctrl-y = 'copy'
super-c = 'copy'\t# like a Mac

alt-1 = 'find'
shift-insert = 'paste'
f1 = 'passthrough'
# end
";

fn key(spec: &str) -> Shortcut {
    Shortcut(keystroke(spec).unwrap())
}

fn keys(source: &str, target: Binding) -> Vec<String> {
    let bindings = Bindings::parse(source).unwrap();
    let keys = bindings.shortcuts(target);
    keys.iter().map(ToString::to_string).collect()
}

fn owner(source: &str, spec: &str) -> Owner {
    Bindings::parse(source).unwrap().owner(&key(spec))
}

fn targets() -> Vec<Binding> {
    let actions = ACTIONS.iter().map(|(_, action)| Binding::Action(*action));
    actions.chain((1..=9).map(Binding::Tab)).collect()
}

#[test]
fn the_editor_exposes_every_configurable_action_once() {
    let listed = crate::commands::shortcut_commands()
        .iter()
        .map(|command| target(command.action).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(listed.len(), targets().len());
    for target in targets() {
        assert_eq!(
            listed.iter().filter(|&&item| item == target).count(),
            1,
            "{target:?}"
        );
    }
}

#[test]
fn captures_what_gpui_reports() {
    let mut names: Vec<String> = (b'!'..=b'~')
        .map(char::from)
        .filter(|c| !c.is_ascii_uppercase())
        .map(String::from)
        .collect();
    names.extend(
        [
            "enter", "tab", "space", "escape", "pageup", "left", "f35", "add", "copy",
        ]
        .map(String::from),
    );
    for name in names {
        for bits in 0..16 {
            let modifiers = Modifiers {
                control: bits & 1 != 0,
                alt: bits & 2 != 0,
                platform: bits & 4 != 0,
                shift: bits & 8 != 0,
                function: false,
            };
            if modifiers.shift && name.len() == 1 && !name.as_bytes()[0].is_ascii_lowercase() {
                continue; // Linux never reports these.
            }
            let pressed = Keystroke {
                modifiers,
                key: name.clone(),
                key_char: Some("x".into()),
            };
            let Ok(shortcut) = Shortcut::capture(&pressed) else {
                assert!(!(modifiers.control || modifiers.alt || modifiers.platform));
                continue;
            };
            // What is written to the file must match the same key press later.
            let source = format!("{} = 'find'", quoted(&shortcut));
            let bindings = Bindings::parse(&source).unwrap();
            assert_eq!(
                bindings.resolve(&pressed),
                Binding::Action(Action::Find),
                "{source}"
            );
        }
    }
}

#[test]
fn refuses_keys_that_cannot_be_shortcuts() {
    for (pressed, reason) in [
        ("a", "needed for typing"),
        ("shift-a", "needed for typing"),
        ("escape", "needed for typing"),
        ("left", "needed by terminal programs"),
        ("shift", "needs a key"),
        ("ctrl-shift", "needs a key"),
        ("ctrl-ö", "unknown key"),
        ("fn-f5", "uses fn"),
    ] {
        let error = Shortcut::capture(&Keystroke::parse(pressed).unwrap()).unwrap_err();
        assert!(error.to_string().contains(reason), "{pressed}: {error}");
    }
}

#[test]
fn lists_primary_then_aliases() {
    assert_eq!(keys("", COMMANDS), ["ctrl-shift-p", "ctrl-?", "f1"]);
    assert_eq!(keys("", Binding::Tab(3)), ["alt-3"]);
    assert_eq!(
        keys("ctrl-g = 'commands'\nf1 = 'find'", COMMANDS),
        ["ctrl-g", "ctrl-shift-p", "ctrl-?"]
    );
    assert_eq!(keys(FILE, COPY), ["ctrl-y", "super-c", "ctrl-shift-c"]);
    assert_eq!(keys(FILE, NEW), [""; 0]);
    assert_eq!(keys("f9 = 'dock'", DOCK), ["f9", "ctrl-alt-enter"]);
    assert_eq!(keys("", Binding::Action(Action::Session(0))), [""; 0]);

    let bindings = Bindings::parse(FILE).unwrap();
    for target in targets() {
        let shown = match target {
            Binding::Action(action) => bindings.label(action),
            Binding::Tab(n) => bindings.tab_label(n),
            _ => unreachable!(),
        };
        let first = bindings.shortcuts(target).first().map(Shortcut::label);
        assert_eq!(first.unwrap_or_default(), shown, "{target:?}");
    }
}

#[test]
fn finds_owners() {
    use Owner::*;
    for (spec, expected) in [
        ("ctrl-g", Free),
        ("ctrl-c", Free),
        ("ctrl-shift-o", Standard(OVERVIEW)),
        ("ctrl-shift-t", User(OVERVIEW)),
        ("ctrl-,", User(Binding::Pass)),
        ("alt-1", User(Binding::Action(Action::Find))),
        ("alt-9", Standard(Binding::Tab(9))),
        ("alt-0", Free),
        ("ctrl-alt-1", Free),
        ("shift-insert", User(Binding::Action(Action::Paste))),
        ("alt-left", Free),
        (
            "ctrl-shift-up",
            Standard(Binding::Action(Action::PreviousPrompt)),
        ),
        ("ctrl-shift-home", Free),
    ] {
        assert_eq!(owner(FILE, spec), expected, "{spec}");
    }
    for spec in [
        "ctrl-alt-left",
        "ctrl-alt-shift-down",
        "ctrl-alt-super-up",
        "shift-pageup",
        "shift-pagedown",
        "shift-home",
        "shift-end",
        "shift-insert",
    ] {
        assert!(matches!(owner("", spec), Fixed(_)), "{spec}");
    }
}

#[test]
fn assigning_replaces_the_primary_only() {
    // The line keeps its place, spacing and comment. ctrl-shift-t does not go back to New.
    assert_eq!(
        assign(FILE, OVERVIEW, &key("ctrl-g"), Owner::Free).unwrap(),
        FILE.replace("ctrl-T ", "ctrl-g ") + "ctrl-shift-t = \"passthrough\"\n"
    );
    assert_eq!(
        assign(FILE, COPY, &key("ctrl-\""), Owner::Free).unwrap(),
        FILE.replace("ctrl-y", "'ctrl-\"'")
    );
    // Standard shortcuts are turned off one at a time.
    let source = assign("", COMMANDS, &key("ctrl-g"), Owner::Free).unwrap();
    assert_eq!(
        source,
        "ctrl-g = \"commands\"\nctrl-shift-p = \"passthrough\"\n"
    );
    assert_eq!(keys(&source, COMMANDS), ["ctrl-g", "ctrl-?", "f1"]);
    // Nothing to do, whether or not the file mentions it.
    for (target, spec) in [
        (COPY, "ctrl-y"),
        (OVERVIEW, "ctrl-shift-t"),
        (POP_OUT, "ctrl-alt-enter"),
    ] {
        assert_eq!(assign(FILE, target, &key(spec), Owner::Free).unwrap(), FILE);
    }
}

#[test]
fn promotes_aliases() {
    let source = assign(FILE, COPY, &key("super-c"), Owner::Free).unwrap();
    assert_eq!(
        source,
        FILE.replace("super-c = 'copy'\t", "")
            .replace("ctrl-y", "super-c")
    );
    assert_eq!(keys(&source, COPY), ["super-c", "ctrl-shift-c"]);

    let source = assign("", COMMANDS, &key("f1"), Owner::Free).unwrap();
    assert_eq!(keys(&source, COMMANDS), ["f1", "ctrl-?"]);
}

#[test]
fn conflicts_need_the_right_agreement() {
    for (spec, wrong) in [
        ("ctrl-shift-t", Owner::Standard(NEW)), // The file gave it to Overview since.
        ("ctrl-,", Owner::Free),
        ("alt-2", Owner::Free),
        ("ctrl-alt-left", Owner::Free),
        ("ctrl-shift-a", Owner::User(Binding::Pass)),
    ] {
        let error = assign(FILE, COPY, &key(spec), wrong)
            .unwrap_err()
            .to_string();
        assert!(error.contains("already in use"), "{error}");

        let source = assign(FILE, COPY, &key(spec), owner(FILE, spec)).unwrap();
        assert_eq!(keys(&source, COPY), [spec, "super-c", "ctrl-shift-c"]);
    }
    // Nothing is lost if the key has become free since.
    assert!(assign(FILE, COPY, &key("f8"), Owner::User(OVERVIEW)).is_ok());
    // The line a key is taken from goes, but its comment does not.
    let source = assign(FILE, COPY, &key("ctrl-,"), Owner::User(Binding::Pass)).unwrap();
    assert_eq!(
        source,
        FILE.replace("\"ctrl-,\" = \"passthrough\" ", "")
            .replace("ctrl-y", "\"ctrl-,\"")
    );
    // Without a line of its own, the action takes over the existing one.
    let source = assign(
        "f1 = 'find' # help",
        NEW,
        &key("f1"),
        owner("f1 = 'find'", "f1"),
    );
    assert_eq!(
        source.unwrap(),
        "f1 = \"new-tab\" # help\nctrl-shift-t = \"passthrough\"\n"
    );
}

#[test]
fn clears() {
    assert_eq!(
        clear(FILE, COPY).unwrap(),
        FILE.replace("ctrl-y = 'copy'\n", "")
            .replace("super-c = 'copy'\t", "")
            + "ctrl-shift-c = \"passthrough\"\n"
    );
    assert_eq!(
        clear(FILE, OVERVIEW).unwrap(),
        FILE.replace("'overview'", "\"passthrough\"") + "ctrl-shift-o = \"passthrough\"\n"
    );
    // Dock borrows the pop-out shortcut, which is not its own to clear.
    assert_eq!(clear("f9 = 'dock'\n", DOCK).unwrap(), "");
    assert_eq!(keys("", DOCK), ["ctrl-alt-enter"]);
    // Indentation goes with the line.
    let source = "f9 = 'dock'\n \tf8 = 'dock'\n  f7 = 'dock' # c\n";
    assert_eq!(clear(source, DOCK).unwrap(), "# c\n");
    // A built-in behavior comes back.
    let source = clear("shift-insert = 'paste'", Binding::Action(Action::Paste)).unwrap();
    assert!(matches!(owner(&source, "shift-insert"), Owner::Fixed(_)));
}

#[test]
fn resets() {
    assert_eq!(
        reset(FILE, COPY).unwrap(),
        FILE.replace("ctrl-y = 'copy'\n", "")
            .replace("super-c = 'copy'\t", "")
    );
    assert_eq!(
        reset(FILE, COMMANDS).unwrap(),
        FILE.replace("f1 = 'passthrough'\n", "")
    );
    // Another action has the standard shortcut, and keeps it.
    assert_eq!(reset(FILE, NEW).unwrap(), FILE);
    assert_eq!(reset(FILE, Binding::Tab(1)).unwrap(), FILE);
    // Once that action is reset, the shortcut is off until New is reset too.
    let source = reset(FILE, OVERVIEW).unwrap();
    assert_eq!(owner(&source, "ctrl-shift-t"), Owner::User(Binding::Pass));
    assert_eq!(keys(&reset(&source, NEW).unwrap(), NEW), ["ctrl-shift-t"]);
    // Clearing can be undone.
    for target in targets() {
        assert_eq!(reset(&clear("", target).unwrap(), target).unwrap(), "");
    }
}

#[test]
fn keeps_line_endings_and_odd_files() {
    let source = "\u{feff}# keys\r\n'ctrl-g' = 'copy' # c\r\nf9 = \"\"\"find\"\"\"";
    let after = assign(source, COPY, &key("f8"), Owner::Free).unwrap();
    assert_eq!(after, source.replace("'ctrl-g'", "f8"));
    let after = clear(source, COPY).unwrap();
    assert_eq!(
        after,
        source.replace("'ctrl-g' = 'copy' ", "") + "\r\nctrl-shift-c = \"passthrough\"\r\n"
    );
    let after = reset("\u{feff}ctrl-g = 'copy'", COPY).unwrap();
    assert_eq!(after, "\u{feff}");
    assert_eq!(
        assign("# x", COPY, &key("f8"), Owner::Free)
            .unwrap()
            .lines()
            .next(),
        Some("# x")
    );
}

#[test]
fn refuses_broken_files_and_unknown_targets() {
    let copy = Bindings::parse("ctrl-g = 'nope'").unwrap_err().to_string();
    for error in [
        assign("ctrl-g = 'nope'", COPY, &key("f8"), Owner::Free),
        clear("ctrl-g = 'nope'", COPY),
        reset("ctrl-g = 'nope'", COPY),
    ] {
        assert_eq!(error.unwrap_err().to_string(), copy);
    }
    for target in [
        Binding::Default,
        Binding::Pass,
        Binding::Tab(0),
        Binding::Tab(10),
        Binding::Action(Action::Session(1)),
    ] {
        assert!(assign("", target, &key("f8"), Owner::Free).is_err());
        assert!(clear("", target).is_err());
        assert!(reset("", target).is_err());
    }
}

/// The promise in the module documentation, for every action and tab.
#[test]
fn edits_leave_everything_else_alone() {
    let crowded = "ctrl-shift-t='copy'\nalt-2='new-tab' # a\nalt-3='tab-2'\nctrl-shift-c='tab-3'\n\
                   ctrl-shift-p='commands'\nf1='commands' # b\nf9='pop-out'\nctrl-alt-left='dock'\n";
    let specs = [
        "ctrl-g",
        "ctrl-shift-t",
        "alt-2",
        "alt-3",
        "f1",
        "ctrl-,",
        "ctrl-shift-c",
        "super-c",
        "ctrl-alt-left",
        "shift-insert",
    ];
    for source in ["", FILE, crowded] {
        let before = Bindings::parse(source).unwrap();
        let check = |after: &str, target: Binding, moved: Option<&Shortcut>| {
            let context = format!("{target:?} {moved:?}\n{source}\n->\n{after}");
            let bindings = Bindings::parse(after).unwrap();
            for other in targets().into_iter().filter(|other| *other != target) {
                let mut expected = before.own(other);
                expected.retain(|key| Some(key) != moved);
                assert_eq!(bindings.own(other), expected, "{other:?} after {context}");
            }
            for comment in source
                .lines()
                .filter_map(|line| line.find('#').map(|at| &line[at..]))
            {
                assert!(after.contains(comment), "{comment} after {context}");
            }
            bindings.own(target)
        };
        for target in targets() {
            let old = before.own(target);
            for key in specs.map(key) {
                let after = assign(source, target, &key, before.owner(&key)).unwrap();
                let mut expected = old.clone();
                expected.retain(|k| *k != key);
                if old.first() != Some(&key) && !old.is_empty() {
                    expected.remove(0);
                }
                expected.insert(0, key.clone());
                assert_eq!(check(&after, target, Some(&key)), expected);
                assert_eq!(assign(&after, target, &key, Owner::Free).unwrap(), after);
            }
            let after = clear(source, target).unwrap();
            assert_eq!(check(&after, target, None), []);
            assert_eq!(clear(&after, target).unwrap(), after);

            let after = reset(source, target).unwrap();
            let mut expected = standard_keys(target);
            expected.retain(|key| match before.resolve(&key.0) {
                Binding::Default | Binding::Pass => true,
                binding => binding == target,
            });
            assert_eq!(check(&after, target, None), expected);
            assert_eq!(reset(&after, target).unwrap(), after);
        }
    }
}
