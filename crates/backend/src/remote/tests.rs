//! A server and its windows in one process, connected by sockets.
use super::{link::Connected, serve::Server, *};
use crate::{
    layout::Edge,
    session::{Event, Session},
    settings::Settings,
};
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
};

const WAIT: Duration = Duration::from_secs(8);

struct Far {
    server: Arc<Mutex<Option<serve::Door>>>,
    thread: Option<JoinHandle<()>>,
}

impl Far {
    /// `script` runs in the first terminal.
    fn start(script: &str) -> Self {
        let directory = std::env::temp_dir();
        let mut session = Session::new(
            "far".into(),
            directory,
            Settings::default(),
            Theme::default(),
        );
        let command = ["sh", "-c", script].map(String::from);
        session.open_tabs(1, &command, Size::default()).unwrap();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let server = Server::new(session);
            tx.send(server.door()).unwrap();
            smol::block_on(server.run());
        });
        Self {
            server: Arc::new(Mutex::new(Some(rx.recv().unwrap()))),
            thread: Some(thread),
        }
    }

    fn window(&self) -> Session {
        self.window_that(|stream| stream)
    }

    fn window_that(&self, watch: impl Fn(UnixStream) -> UnixStream + Send + 'static) -> Session {
        let door = self.server.clone();
        let connected = Connected::over(move |_| {
            let (near, far) = UnixStream::pair()?;
            let door = door.lock().unwrap();
            door.as_ref().context("closed")?.enter(far)?;
            Ok(watch(near))
        });
        Session::remote(connected.unwrap(), Settings::default(), Theme::default()).unwrap()
    }

    fn ended(mut self) {
        self.thread.take().unwrap().join().unwrap();
    }
}

/// Handles what arrives until `done`. Returns the events since.
fn until(session: &mut Session, what: &str, done: impl Fn(&mut Session) -> bool) -> Vec<Event> {
    let end = Instant::now() + WAIT;
    let mut events = vec![];
    while !done(session) {
        assert!(Instant::now() < end, "No {what}");
        let inbox = session.inbox();
        let due = Instant::now() + Duration::from_millis(20);
        let due = session.due().map_or(due, |own| own.min(due));
        if let Some(wake) = smol::block_on(inbox.wait(Some(due))) {
            session.next(wake);
        }
        session.sync();
        events.extend(session.take_events());
    }
    events
}

fn shows(id: Id, text: &str) -> impl Fn(&mut Session) -> bool {
    move |session| session.terms[&id].text(None).contains(text)
}

fn type_line(session: &mut Session, id: Id, line: &str) {
    let term = session.terms.get_mut(&id).unwrap();
    term.input(format!("{line}\r").into_bytes());
}

#[test]
fn a_window_shows_and_changes_a_session_in_another_process() {
    let far = Far::start("printf 'first\\n'; exec cat");
    let mut near = far.window();
    let id = near.layout.focused();
    assert_eq!((near.name.as_str(), near.terms.len()), ("local · far", 1));
    until(&mut near, "output", shows(id, "first"));
    type_line(&mut near, id, "echoed");
    until(&mut near, "echo", |s| {
        s.terms[&id].text(None).matches("echoed").count() == 2
    });

    // A second window sees the same, and a pane that the first one opens.
    let mut other = far.window();
    until(&mut other, "history", shows(id, "echoed"));
    let pane = near.add(Some(Axis::Columns), Size::default()).unwrap();
    assert_eq!(near.layout.focused(), pane);
    assert_eq!(near.layout.tabs.len(), 1);
    until(&mut other, "pane", |s| s.layout.all() == [id, pane]);

    // Layout changes go both ways, and the last one wins.
    near.layout.break_out(pane);
    near.layout.tabs[1].name = "moved".into();
    near.sync();
    until(&mut other, "tab", |s| {
        s.layout.tabs.len() == 2 && s.layout.tabs[1].name == "moved"
    });
    assert!(other.layout.move_pane(pane, id, Edge::Left));
    other.layout.focus(id);
    other.sync();
    until(&mut near, "split", |s| {
        s.layout.all() == [pane, id] && s.layout.focused() == id
    });
    assert_eq!(near.layout, other.layout);

    // The size belongs to the program, so everyone shows the same one.
    let size = Size {
        columns: 61,
        rows: 17,
        ..Size::default()
    };
    near.terms.get_mut(&id).unwrap().resize(size);
    until(&mut other, "size", |s| {
        s.terms.get_mut(&id).unwrap().screen().size == size
    });
    type_line(&mut other, id, "from the other");
    until(&mut near, "input of the other", shows(id, "from the other"));

    near.close(pane);
    let events = until(&mut near, "close", |s| !s.terms.contains_key(&pane));
    assert!(events.contains(&Event::Closed(pane)));
    until(&mut other, "close", |s| s.layout.all() == [id]);
    other.end();
    until_ended(&mut near);
    far.ended();
}

fn until_ended(session: &mut Session) {
    let end = Instant::now() + WAIT;
    while !session.take_events().contains(&Event::Ended) {
        assert!(Instant::now() < end, "It goes on");
        let due = Some(Instant::now() + Duration::from_millis(20));
        if let Some(wake) = smol::block_on(session.inbox().wait(due)) {
            session.next(wake);
        }
    }
}

#[test]
fn a_lost_connection_comes_back_with_everything_that_happened() {
    let far = Far::start("while read -r line; do echo \"got $line\"; done");
    let streams = Arc::new(Mutex::new(vec![]));
    let watched = streams.clone();
    let mut near = far.window_that(move |stream| {
        watched.lock().unwrap().push(stream.try_clone().unwrap());
        stream
    });
    let id = near.layout.focused();
    type_line(&mut near, id, "one");
    until(&mut near, "answer", shows(id, "got one"));

    // While this window is away, another one goes on.
    let door = far.server.lock().unwrap().take();
    let cut = |streams: &Mutex<Vec<UnixStream>>| {
        let stream = streams.lock().unwrap().pop().unwrap();
        stream.shutdown(std::net::Shutdown::Both).unwrap();
    };
    cut(&streams);
    until(&mut near, "loss", |s| {
        s.alert.as_deref().is_some_and(|a| a.contains("was lost"))
    });
    assert!(!near.terms.get_mut(&id).unwrap().accepts_paste());
    type_line(&mut near, id, "nowhere");
    assert!(near.add(None, Size::default()).is_err());
    *far.server.lock().unwrap() = door;
    let mut other = far.window();
    type_line(&mut other, id, "two");
    until(&mut other, "answer", shows(id, "got two"));

    until(&mut near, "return", |s| {
        s.alert.is_none() && s.terms[&id].text(None).contains("got two")
    });
    let text = near.terms[&id].text(None);
    assert!(
        text.contains("got one") && !text.contains("nowhere"),
        "{text}"
    );
    type_line(&mut near, id, "three");
    until(&mut other, "answer", shows(id, "got three"));
    let pane = near.add(None, Size::default()).unwrap();
    assert!(near.terms.contains_key(&pane));
    near.end();
    far.ended();
}

#[test]
fn a_flood_neither_stops_the_program_nor_piles_up() {
    let lines = 400_000;
    let far = Far::start(&format!(
        "read -r go; seq 1 {lines}; echo finished; exec cat"
    ));
    let near = far.window();
    let id = near.layout.focused();
    // This one stops reading for a while.
    let blocked = Arc::new(Mutex::new(()));
    let gate = blocked.clone();
    let mut slow = far.window_that(move |stream| {
        let (near, far) = UnixStream::pair().unwrap();
        let gate = gate.clone();
        let (from, to) = (stream.try_clone().unwrap(), far.try_clone().unwrap());
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = (&from).read(&mut buffer) {
                let _gate = gate.lock().unwrap();
                if (&to).write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || io::copy(&mut &far, &mut &stream));
        near
    });
    let gate = blocked.lock().unwrap();
    let mut near = near;
    type_line(&mut near, id, "go");
    until(&mut near, "end", shows(id, "finished"));
    assert!(!slow.terms[&id].text(None).contains("finished"));
    drop(gate);
    until(&mut slow, "end", shows(id, "finished"));
    let numbers = |s: &Session| -> Vec<usize> {
        let text = s.terms[&id].text(Some(5000));
        text.lines().filter_map(|l| l.trim().parse().ok()).collect()
    };
    // Nothing is missing in the middle of what each one still has.
    for session in [&near, &slow] {
        let numbers = numbers(session);
        assert_eq!(numbers.last(), Some(&lines));
        assert!(numbers.len() > 1000, "{}", numbers.len());
        assert!(numbers.windows(2).all(|pair| pair[0] + 1 == pair[1]));
    }
    near.end();
    far.ended();
}

#[test]
fn a_stranger_is_told_why_nothing_happens() {
    let talk = |bytes: &'static [u8]| {
        let connected = Connected::over(move |_| {
            let (near, far) = UnixStream::pair()?;
            (&far).write_all(bytes)?;
            Ok(near)
        });
        connected.err().unwrap().to_string()
    };
    assert!(talk(b"Welcome to Debian, today is Monday").contains("Welcome to D"));
    assert!(talk(b"mt-link\n\xff\0\0\0").contains("same version"));
    assert!(talk(b"").contains("closed"));
    // A length that nobody would send, and a message that is none.
    let mut hostile: &[u8] = &[255; 64];
    assert!(read::<ToClient>(&mut hostile).is_err());
    let mut garbage: &[u8] = &[3, 0, 0, 0, 200, 1, 1];
    assert!(read::<ToServer>(&mut garbage).is_err());
    let mut short: &[u8] = &[9, 0, 0, 0, 1];
    assert!(read::<ToServer>(&mut short).unwrap().is_none());
}

#[test]
fn a_lost_paste_does_not_run_the_rest_of_the_command() {
    let far = Far::start("while read -r line; do echo \"got $line\"; done");
    let mut near = far.window();
    let id = near.layout.focused();
    let link = near.far().unwrap().link.clone();
    // A late transfer for a paste that the server no longer knows about.
    link.send(&ToServer::Paste(id, 42, "wrong".into()));
    type_line(&mut near, id, "must not run");
    until(&mut near, "dropped paste", |s| {
        s.terms[&id].paste_error.is_some()
    });
    near.terms.get_mut(&id).unwrap().paste_error = None;
    type_line(&mut near, id, "ok");
    until(&mut near, "new input", shows(id, "got ok"));
    let text = near.terms[&id].text(None);
    assert!(!text.contains("wrong") && !text.contains("must not run"));
    near.end();
    far.ended();
}

#[test]
fn working_directories_round_trip_even_with_non_unicode_names() {
    use std::os::unix::ffi::OsStrExt;
    let folder = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/\xff"));
    let frame = encode(&Answer::Directory(folder.clone()));
    let Some(Answer::Directory(received)) = read(&mut &frame[..]).unwrap() else {
        panic!("missing directory");
    };
    assert_eq!(received, folder);
}

#[test]
fn times_survive_the_way_to_another_clock() {
    #[derive(Serialize, Deserialize)]
    struct Times(
        #[serde(with = "moment")] Instant,
        #[serde(with = "moment_or_none")] Option<Instant>,
    );
    let _ = epoch();
    let now = Instant::now();
    let before = now - Duration::from_secs(40);
    let bytes = postcard::to_stdvec(&Times(before, Some(now))).unwrap();
    let back: Times = postcard::from_bytes(&bytes).unwrap();
    let close = |a: Instant, b: Instant| a.max(b) - a.min(b) < Duration::from_millis(50);
    assert!(close(back.0, before) && close(back.1.unwrap(), now));
}
