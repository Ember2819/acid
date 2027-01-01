//! The end of a connection at which the programs are. It needs no display, and
//! goes on when the last window leaves.
//!
//! A terminal's output goes from the thread that reads its PTY to the queue of
//! each window. That thread never waits: a window that is too far behind gets
//! no more output and later a new snapshot, so neither a program nor another
//! window has to wait for a slow network.
use super::{
    Answer, Ask, Id, State, Style, ToClient, ToServer, Welcome, age, encode, greet, meet, read,
};
use crate::{
    agents::Provider,
    blueprint::Blueprint,
    control::skill,
    launch,
    layout::Layout,
    session::{Event, Inbox, Restored, Session, Wake},
    settings::Settings,
    terminal::{
        Size,
        mirror::{Facts, Piece, Tap},
    },
    theme::Theme,
};
use anyhow::{Context as _, Result, bail};
use async_channel::{Receiver, Sender};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{self, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// Output that a window has not read yet. This is also how much there still is
/// to show after a key that stops a program, so it must not be too much.
const BEHIND: usize = 2 << 20;
const CAUGHT_UP: usize = BEHIND / 16;
/// Output reaches windows directly. All the rest can be a little late.
const PACE: Duration = Duration::from_millis(20);
const PAUSE: Duration = Duration::from_millis(4);
/// Some facts change with time alone.
const TICK: Duration = Duration::from_secs(1);
const MAX_CLIENTS: usize = 16;
const FAREWELL: Duration = Duration::from_secs(1);

/// Does not depend on a display, because there may be none.
pub fn address(name: &str) -> String {
    format!("{}{name}", launch::server_scope())
}

/// Where the commands of [`crate::control`] find the session.
pub fn control_address(name: &str) -> String {
    format!("control-{}", address(name))
}

#[derive(Default)]
struct Outgoing {
    /// Whether a frame counts as output.
    frames: VecDeque<(Vec<u8>, bool)>,
    output: usize,
    closed: bool,
    /// Everything was sent, or cannot be.
    done: bool,
    /// Terminals that this window lost track of.
    behind: HashSet<Id>,
}

struct Queue {
    number: u64,
    outgoing: Mutex<Outgoing>,
    ready: Condvar,
}

impl Queue {
    fn push(&self, message: &ToClient) {
        self.push_frame(encode(message));
    }

    fn push_frame(&self, frame: Vec<u8>) {
        self.outgoing
            .lock()
            .unwrap()
            .frames
            .push_back((frame, false));
        self.ready.notify_one();
    }

    fn close(&self) {
        self.outgoing.lock().unwrap().closed = true;
        self.ready.notify_one();
    }

    fn write(&self, mut stream: &UnixStream, notes: &Sender<(u64, Note)>) -> io::Result<()> {
        loop {
            let (frame, counts) = {
                let mut outgoing = self.outgoing.lock().unwrap();
                loop {
                    if let Some(frame) = outgoing.frames.pop_front() {
                        break frame;
                    }
                    if outgoing.closed {
                        return Ok(());
                    }
                    outgoing = self.ready.wait(outgoing).unwrap();
                }
            };
            stream.write_all(&frame)?;
            if counts {
                let mut outgoing = self.outgoing.lock().unwrap();
                outgoing.output -= frame.len();
                if outgoing.output <= CAUGHT_UP && !outgoing.behind.is_empty() {
                    let behind = std::mem::take(&mut outgoing.behind);
                    drop(outgoing);
                    let _ = notes.send_blocking((self.number, Note::CaughtUp(behind)));
                }
            }
        }
    }
}

impl Tap for Queue {
    fn send(&self, id: Id, piece: &Piece) -> bool {
        let message = match piece {
            Piece::Snapshot(size, snapshot) => {
                ToClient::Snapshot(id, *size, Box::new((*snapshot).clone()))
            }
            Piece::Output(bytes) => ToClient::Output(id, bytes.to_vec().into()),
            Piece::Flush => ToClient::Flush(id),
            Piece::Resized(size) => ToClient::Resized(id, *size),
        };
        let counts = matches!(piece, Piece::Output(_));
        let frame = encode(&message);
        let mut outgoing = self.outgoing.lock().unwrap();
        if outgoing.closed {
            return false;
        }
        if counts && outgoing.output > BEHIND {
            outgoing.behind.insert(id);
            return false;
        }
        if counts {
            outgoing.output += frame.len();
        }
        outgoing.frames.push_back((frame, counts));
        drop(outgoing);
        self.ready.notify_one();
        true
    }
}

/// What a client's threads tell the session.
enum Note {
    Joined(Arc<Queue>),
    Message(ToServer),
    CaughtUp(HashSet<Id>),
    /// Shells for a layout that it asked for.
    Opened(u64, Result<Restored>),
    Left,
}

struct Client {
    queue: Arc<Queue>,
    /// It has said hello, and gets everything since.
    greeted: bool,
    tapped: HashSet<Id>,
    facts: HashMap<Id, Facts>,
    state: Vec<u8>,
    mail: Vec<u8>,
    echo: u64,
    focused: HashSet<Id>,
    visible: HashSet<Id>,
}

pub struct Server {
    session: Session,
    instance: u128,
    inbox: Inbox,
    clients: HashMap<u64, Client>,
    notes: Receiver<(u64, Note)>,
    note: Sender<(u64, Note)>,
    providers: Vec<Provider>,
    published: Instant,
    /// When to look at the facts again.
    due: Option<Instant>,
    ended: bool,
}

/// Holds the name of the session until it is dropped.
pub fn bind(name: &str) -> Result<launch::Listener> {
    launch::validate_name(name)?;
    match launch::bind_socket(&address(name)) {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            bail!("The session {name} is already running")
        }
        Err(error) => Err(error).context("Could not create the session"),
    }
}

/// Runs a session until its last terminal has closed.
pub fn run(listener: launch::Listener, name: String, directory: PathBuf) -> Result<()> {
    let settings = Settings::load().unwrap_or_default();
    let theme = settings
        .palette()
        .unwrap_or_else(|_| settings.styled(Theme::default()));
    let mut session = Session::new(name.clone(), directory, settings, theme);
    session.listen(control_address(&name));
    if !session.track(true, true)? {
        session.open_tabs(1, &[], Size::default())?;
    }
    let server = Server::new(session);
    server.accept(listener)?;
    smol::block_on(server.run());
    Ok(())
}

/// Lets windows in.
pub struct Door {
    note: Sender<(u64, Note)>,
    next: Arc<AtomicU64>,
}

impl Door {
    pub fn enter(&self, stream: UnixStream) -> Result<()> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        welcome(number, stream, self.note.clone())
    }
}

enum Step {
    Note(u64, Note),
    Wake(Wake),
    Publish,
}

impl Server {
    pub fn new(mut session: Session) -> Self {
        // Nobody looks yet.
        session.detach_ui();
        let (note, notes) = async_channel::bounded(1024);
        Self {
            inbox: session.inbox(),
            instance: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            session,
            clients: HashMap::new(),
            notes,
            note,
            providers: vec![],
            published: Instant::now(),
            due: None,
            ended: false,
        }
    }

    pub fn door(&self) -> Door {
        Door {
            note: self.note.clone(),
            next: Arc::default(),
        }
    }

    fn accept(&self, listener: launch::Listener) -> Result<()> {
        let door = self.door();
        thread::Builder::new()
            .name("clients".into())
            .spawn(move || {
                loop {
                    let stream = match listener.accept() {
                        Ok((stream, _)) if launch::same_user(&stream) => stream,
                        Ok(_) => continue,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        // Usually too many open files. The shortage can end.
                        Err(_) => {
                            thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    };
                    if door.note.is_closed() {
                        return;
                    }
                    let _ = door.enter(stream);
                }
            })?;
        Ok(())
    }

    pub async fn run(mut self) {
        // The next wake of the session can wait for a moment, so that a fast
        // writer does not keep it busy. Whatever a user does cannot.
        let mut rest = Instant::now();
        while !self.ended {
            let step = {
                let note = async {
                    let (client, note) = self.notes.recv().await.ok()?;
                    Some(Step::Note(client, note))
                };
                let wake = async {
                    smol::Timer::at(rest).await;
                    self.inbox.wait(self.session.due()).await.map(Step::Wake)
                };
                let publish = async {
                    match self.due {
                        Some(due) => smol::Timer::at(due).await,
                        None => std::future::pending().await,
                    };
                    Some(Step::Publish)
                };
                smol::future::or(note, smol::future::or(publish, wake)).await
            };
            match step {
                Some(Step::Note(client, note)) => self.note(client, note),
                Some(Step::Wake(wake)) => {
                    self.session.next(wake);
                    rest = Instant::now() + PAUSE;
                }
                Some(Step::Publish) => {
                    self.publish();
                    continue;
                }
                None => break,
            }
            self.follow();
            if !self.clients.is_empty() {
                let soon = self.published + PACE;
                self.due = Some(self.due.map_or(soon, |due| due.min(soon)));
            }
        }
        for client in self.clients.values() {
            client.queue.push(&ToClient::Ended);
            client.queue.close();
        }
        self.session.shutdown().await;
        let end = Instant::now() + FAREWELL;
        let unsent = |client: &Client| !client.queue.outgoing.lock().unwrap().done;
        while self.clients.values().any(unsent) && Instant::now() < end {
            smol::Timer::after(PAUSE).await;
        }
    }

    fn follow(&mut self) {
        for event in self.session.take_events() {
            match event {
                Event::Exited(..) => {}
                Event::Closed(id) => {
                    let interrupted = std::mem::take(&mut self.session.interrupted);
                    for client in self.clients.values_mut() {
                        client.tapped.remove(&id);
                        client.facts.remove(&id);
                        let focused = client.focused.remove(&id);
                        client.visible.remove(&id);
                        client
                            .queue
                            .push(&ToClient::Closed(id, focused && interrupted));
                    }
                }
                Event::Ended => self.ended = true,
                // A mirror reads the same bytes, and finds these itself.
                Event::Clipboard(..) | Event::Primary(..) => {}
                Event::Changed | Event::Output(_) | Event::Title(_) | Event::Refreshed(_) => {}
            }
        }
    }

    /// Everyone gets whatever is new to them.
    fn publish(&mut self) {
        self.published = Instant::now();
        self.due = None;
        let session = &self.session;
        let ids = session.layout.all();
        if self.clients.is_empty() || ids.is_empty() {
            return;
        }
        let facts: Vec<(Id, Facts)> = ids
            .iter()
            .map(|&id| (id, session.terms[&id].facts()))
            .collect();
        let mail = encode(&ToClient::Mail(session.control.mail.shown()));
        let mut unsettled = false;
        for client in self.clients.values_mut().filter(|client| client.greeted) {
            for (id, facts) in &facts {
                if client.facts.get(id) != Some(facts) {
                    client
                        .queue
                        .push(&ToClient::Facts(*id, Box::new(facts.clone())));
                    client.facts.insert(*id, facts.clone());
                }
                // Its snapshot needs the facts.
                if client.tapped.insert(*id) {
                    session.terms[id].tap(client.queue.clone());
                }
                unsettled |= session.terms[id].hurry_taps();
            }
            let state = encode(&ToClient::State(Box::new(State {
                echo: client.echo,
                layout: session.layout.clone(),
                teams: session
                    .teams
                    .iter()
                    .map(crate::agents::Team::shown)
                    .collect(),
                parents: {
                    let parents = session.agent_parents.iter();
                    let mut parents: Vec<_> = parents.map(|(a, b)| (*a, *b)).collect();
                    parents.sort();
                    parents
                },
                alert: session.alert.clone(),
            })));
            if client.state != state {
                client.queue.push_frame(state.clone());
                client.state = state;
            }
            if client.mail != mail {
                client.queue.push_frame(mail.clone());
                client.mail.clone_from(&mail);
            }
        }
        if unsettled {
            self.due = Some(self.published + PACE);
        } else if facts.iter().any(|(_, facts)| facts.cli.is_some()) {
            self.due = Some(self.published + TICK);
        }
    }

    fn note(&mut self, number: u64, note: Note) {
        match note {
            Note::Joined(queue) => {
                if self.clients.len() >= MAX_CLIENTS {
                    return queue.close();
                }
                // Others can be installed while the session runs.
                self.providers = Provider::installed();
                queue.push(&ToClient::Welcome(Welcome {
                    name: self.session.name.clone(),
                    instance: self.instance,
                    directory: self.session.directory.clone(),
                    host: host(),
                    providers: self.providers.clone(),
                    skill: skill::is_installed(),
                    age: age(),
                }));
                self.clients.insert(
                    number,
                    Client {
                        queue,
                        greeted: false,
                        tapped: HashSet::new(),
                        facts: HashMap::new(),
                        state: vec![],
                        mail: vec![],
                        echo: 0,
                        focused: HashSet::new(),
                        visible: HashSet::new(),
                    },
                );
            }
            Note::Message(message) => self.message(number, message),
            Note::CaughtUp(ids) => {
                if let Some(client) = self.clients.get(&number) {
                    for id in ids {
                        if let Some(term) = self.session.terms.get(&id) {
                            term.tap(client.queue.clone());
                        }
                    }
                }
            }
            Note::Opened(ask, restored) => {
                let answer = restored.map(|r| Answer::Count(self.session.append_layout(r)));
                self.answer(number, ask, answer);
            }
            Note::Left => {
                let Some(client) = self.clients.remove(&number) else {
                    return;
                };
                client.queue.close();
                for id in client.focused {
                    if !self
                        .clients
                        .values()
                        .any(|other| other.focused.contains(&id))
                        && let Some(term) = self.session.terms.get_mut(&id)
                    {
                        term.focus(false);
                    }
                }
                self.look();
                if self.clients.is_empty() {
                    self.session.detach_ui();
                }
            }
        }
    }

    fn look(&mut self) {
        let clients = self.clients.values();
        self.session.visible = clients.flat_map(|c| c.visible.iter().copied()).collect();
    }

    fn message(&mut self, number: u64, message: ToServer) {
        let Some(client) = self.clients.get_mut(&number) else {
            return;
        };
        let session = &mut self.session;
        match message {
            ToServer::Hello(style) => {
                client.greeted = true;
                restyle(session, style);
                session.attach_ui();
                for term in session.terms.values_mut() {
                    term.refresh_process();
                }
                self.due = Some(Instant::now());
            }
            ToServer::Style(style) => restyle(session, style),
            ToServer::Dismiss => session.alert = None,
            ToServer::Visible(ids) => {
                client.visible = ids.into_iter().collect();
                self.look();
            }
            ToServer::Layout(echo, layout) => {
                client.echo = echo;
                if let Some(layout) = reconcile(layout, session.layout.all()) {
                    session.layout = layout;
                }
            }
            ToServer::Close(id) => {
                if session.terms.contains_key(&id) {
                    session.close(id);
                }
            }
            ToServer::Ask(ask, question) => self.ask(number, ask, question),
            ToServer::Focus(id, focused) => {
                match focused {
                    true => client.focused.insert(id),
                    false => client.focused.remove(&id),
                };
                let focused = focused
                    || self
                        .clients
                        .values()
                        .any(|other| other.focused.contains(&id));
                if let Some(term) = session.terms.get_mut(&id) {
                    term.focus(focused);
                }
            }
            ToServer::Typed(id, ..)
            | ToServer::Report(id, _)
            | ToServer::PasteBegins(id, _)
            | ToServer::Paste(id, ..)
            | ToServer::Resize(id, _)
            | ToServer::Seen(id)
            | ToServer::Reset(id) => {
                let Some(term) = session.terms.get_mut(&id) else {
                    return;
                };
                match message {
                    ToServer::Typed(_, bytes, dropped) => term.typed_after_paste(bytes.0, dropped),
                    ToServer::Report(_, bytes) => term.write(bytes.0),
                    // Two windows count their pastes alike.
                    ToServer::PasteBegins(_, ticket) => term.mark_paste((number, ticket)),
                    ToServer::Paste(_, ticket, text) => term.paste_marked((number, ticket), text),
                    ToServer::Resize(_, size) => term.resize(sane(size)),
                    ToServer::Seen(_) => term.acknowledge(),
                    _ => term.reset_input(),
                }
            }
        }
    }

    fn ask(&mut self, number: u64, ask: u64, question: Ask) {
        let session = &mut self.session;
        let answer = match question {
            Ask::Reopen(size) => session.reopen(sane(size)).map(Answer::Id),
            Ask::Add(split, size) => session.add(split, sane(size)).map(Answer::Id),
            Ask::Start(start, parent, directory, size) => session
                .start_agent(start, parent, directory, sane(size))
                .map(Answer::Id),
            Ask::AddWorker(manager, provider) => {
                session.add_worker(manager, provider).map(Answer::Id)
            }
            Ask::Tell(id, text) => session.tell(id, &text).map(|()| Answer::Done),
            Ask::Interrupt(id) => Ok(Answer::Flag(session.interrupt_agent(id))),
            Ask::Brief(id, text) => session.run_batch(id, &text).map(Answer::Brief),
            Ask::StopTeam(id) => {
                session.stop_team(id);
                Ok(Answer::Done)
            }
            Ask::Busy(mut ids) => {
                ids.retain(|id| session.terms.contains_key(id) && session.busy(*id));
                Ok(Answer::Ids(ids))
            }
            Ask::Directory => Ok(Answer::Directory(session.new_directory())),
            Ask::End => {
                session.forget_checkpoint();
                self.ended = true;
                Ok(Answer::Done)
            }
            // The rest reads files, which can take a while.
            Ask::Sessions => {
                return self.work(number, ask, || {
                    Ok(Answer::Names(launch::server_sessions()?))
                });
            }
            Ask::Layouts => {
                return self.work(number, ask, || Blueprint::names().map(Answer::Names));
            }
            Ask::LoadLayout(name) => {
                return self.work(number, ask, move || {
                    let layout = Blueprint::load(&name)?;
                    Ok(Answer::Layout(serde_json::to_string(&layout)?))
                });
            }
            Ask::SaveLayout(name, confirmed) => {
                let write = session.layout_writer(name, confirmed);
                return self.work(number, ask, move || write().map(Answer::Saved));
            }
            Ask::Review(id, approved) => {
                let tree = session.member(id).and_then(|m| m.checkout.clone());
                return self.work(number, ask, move || {
                    tree.context("Worker has no checkout")?
                        .review(approved)
                        .map(Answer::Diff)
                });
            }
            Ask::Usage => {
                return self.work(number, ask, || {
                    let report = crate::usage::scan(&Default::default())?;
                    Ok(Answer::Usage(Box::new(report)))
                });
            }
            Ask::Inventory(id, provider, change) => {
                let scan = session.inventory_task(id, provider, change);
                return self.work(number, ask, move || {
                    scan().map(|report| Answer::Inventory(Box::new(report)))
                });
            }
            Ask::InstallSkill => {
                return self.work(number, ask, || skill::install().map(|_| Answer::Done));
            }
            Ask::OpenLayout(saved, sizes) => match Blueprint::from_json(&saved) {
                Ok(saved) => {
                    let open = session.stage_layout(saved, sizes, Default::default());
                    let note = self.note.clone();
                    smol::spawn(async move {
                        let opened = smol::unblock(open).await;
                        let _ = note.send((number, Note::Opened(ask, opened))).await;
                    })
                    .detach();
                    return;
                }
                Err(error) => Err(error),
            },
        };
        self.answer(number, ask, answer);
    }

    /// Whoever asked already sees what changed when the answer arrives.
    fn answer(&mut self, number: u64, ask: u64, answer: Result<Answer>) {
        self.follow();
        self.publish();
        if let Some(client) = self.clients.get(&number) {
            let answer = answer.map_err(|error| format!("{error:#}"));
            client.queue.push(&ToClient::Answer(ask, answer));
        }
    }

    fn work(&self, number: u64, ask: u64, work: impl FnOnce() -> Result<Answer> + Send + 'static) {
        let Some(queue) = self.clients.get(&number).map(|c| c.queue.clone()) else {
            return;
        };
        smol::spawn(async move {
            let answer = smol::unblock(work).await;
            let answer = answer.map_err(|error| format!("{error:#}"));
            queue.push(&ToClient::Answer(ask, answer));
        })
        .detach();
    }
}

/// Starts the threads of a client.
fn welcome(number: u64, stream: UnixStream, notes: Sender<(u64, Note)>) -> Result<()> {
    let queue = Arc::new(Queue {
        number,
        outgoing: Mutex::default(),
        ready: Condvar::new(),
    });
    let writer = (stream.try_clone()?, queue.clone(), notes.clone());
    thread::Builder::new()
        .name("client".into())
        .spawn(move || {
            let _ = greet(&mut &stream);
            let mut from = BufReader::with_capacity(1 << 16, &stream);
            if meet(&mut from).is_err() {
                return queue.close();
            }
            if notes.send_blocking((number, Note::Joined(queue))).is_ok() {
                while let Ok(Some(message)) = read(&mut from) {
                    if notes
                        .send_blocking((number, Note::Message(message)))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            let _ = notes.send_blocking((number, Note::Left));
        })?;
    thread::Builder::new()
        .name("client writer".into())
        .spawn(move || {
            let (stream, queue, notes) = writer;
            let _ = queue.write(&stream, &notes);
            queue.outgoing.lock().unwrap().done = true;
            // Wakes the reader too, if the client is still there.
            let _ = stream.shutdown(std::net::Shutdown::Both);
        })?;
    Ok(())
}

fn restyle(session: &mut Session, style: Style) {
    let mut settings = session.settings.clone();
    settings.cursor = style.cursor;
    settings.scrollback = style.scrollback;
    settings.inherit_directory = style.inherit_directory;
    session.restyle(settings, style.theme);
}

/// A window with a mistake must not take the session down.
fn sane(size: Size) -> Size {
    Size {
        columns: size.columns.clamp(2, 4096),
        rows: size.rows.clamp(1, 4096),
        ..size
    }
}

/// The window may not know about a new terminal yet, or about one that has
/// closed. `None` if its layout makes no sense.
fn reconcile(mut layout: Layout, ids: Vec<Id>) -> Option<Layout> {
    let mut seen = HashSet::new();
    let whole = layout.tabs.iter().all(|tab| {
        let panes = tab.tree.ids();
        panes.contains(&tab.active) && panes.iter().all(|id| seen.insert(*id))
    });
    if !whole || layout.index >= layout.tabs.len() {
        return None;
    }
    let known: HashSet<Id> = ids.iter().copied().collect();
    for gone in seen.difference(&known) {
        layout.remove(*gone);
    }
    let index = layout.index;
    let empty = layout.tabs.is_empty();
    for id in ids {
        if !seen.contains(&id) {
            layout.new_tab(id);
        }
    }
    if !empty {
        layout.index = index;
    }
    Some(layout)
}

fn host() -> String {
    let mut name = [0u8; 256];
    // SAFETY: the output buffer is writable for its advertised size.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
        return String::new();
    }
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).trim().to_owned()
}
