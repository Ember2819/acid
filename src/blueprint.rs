//! Named layouts, saved as plain TOML in `$XDG_STATE_HOME/multi-term/layouts`.
//!
//! A blueprint records the shape of a workspace: tabs and their names, splits and
//! ratios, working directories, and which tab and panes were active. It never holds
//! commands, output or history. Restoring one opens new shells, and nothing is read
//! or written until asked.
//!
//! Each tab lists its split tree from the outside in. A `columns` or `rows` node is
//! a split with the first child's share of the space, followed by everything in its
//! first child, then everything in its second. `active` counts from zero, over the
//! tabs for the file and over the panes in listed order for a tab. This one has an
//! editor-sized pane beside two stacked ones, the lower of which is active:
//!
//! ```toml
//! schema = 1
//! active = 0
//!
//! [[tabs]]
//! name = "api"
//! active = 2
//! nodes = [
//!     { columns = 0.6 },
//!     { pane = "/srv/api" },
//!     { rows = 0.5 },
//!     { pane = "/srv/api/tests" },
//!     { pane = "/var/log" },
//! ]
//! ```

use crate::{
    layout::{Axis, Id, Layout, Tab, Tree},
    settings::{Revision, WriteOutcome, atomic_write, open_document},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    env, fs,
    io::{ErrorKind, Read},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use unicode_segmentation::UnicodeSegmentation;

const SCHEMA: u32 = 1;
/// As many panes as a session can be launched with.
const MAX_PANES: usize = 128;
/// How many splits may contain one another.
const MAX_DEPTH: usize = 64;
const MAX_NAME: usize = 48;
/// The rename field holds this much.
const MAX_TAB_NAME: usize = 512;
/// Linux's `PATH_MAX`, which includes a terminating NUL.
const MAX_PATH: usize = 4096;
const MAX_FILE: usize = 1 << 20;

/// A valid saved layout. Only [`Self::capture`] and [`Self::load`] create one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blueprint {
    schema: u32,
    active: usize,
    tabs: Vec<SavedTab>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedTab {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    active: usize,
    nodes: Vec<Node>,
}

/// Trees are stored flat, so a hostile file can't nest deeply enough to exhaust the
/// stack before its depth is checked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Node {
    Pane(PathBuf),
    Columns(f32),
    Rows(f32),
}

impl Blueprint {
    /// Record `layout`, asking `directory` where each pane is.
    ///
    /// This fails for an empty layout, one beyond the size limits, or a directory
    /// that is relative or can't be written as text. It doesn't check that
    /// directories exist.
    pub fn capture(layout: &Layout, directory: impl Fn(Id) -> PathBuf) -> Result<Self> {
        let tabs = layout
            .tabs
            .iter()
            .map(|tab| {
                let mut nodes = Vec::new();
                flatten(&tab.tree, &directory, &mut nodes);
                let active = tab.tree.ids().iter().position(|id| *id == tab.active);
                Ok(SavedTab {
                    name: tab.name.clone(),
                    active: active.context("A tab has no active pane")?,
                    nodes,
                })
            })
            .collect::<Result<_>>()?;
        let blueprint = Self {
            schema: SCHEMA,
            active: layout.index,
            tabs,
        };
        blueprint.validate()?;
        Ok(blueprint)
    }

    /// Save only a layout that can be reopened. Replacing an existing snapshot
    /// requires confirmation for the particular revision on disk.
    pub fn save(&self, name: &str, confirmed: Option<Revision>) -> Result<WriteOutcome> {
        self.save_in(&directory()?, name, confirmed)
    }

    pub fn validate_name(name: &str) -> Result<()> {
        if let Some(error) = name_error(name) {
            bail!(error);
        }
        Ok(())
    }

    /// Every saved layout's name, in alphabetical order. The files aren't opened, so
    /// loading one can still fail.
    pub fn names() -> Result<Vec<String>> {
        names_in(&directory()?)
    }

    pub fn load(name: &str) -> Result<Self> {
        Self::load_in(&directory()?, name)
    }

    /// How many panes, and so how many new shells, this layout has.
    pub fn count(&self) -> usize {
        self.tabs.iter().map(|tab| tab.directories().count()).sum()
    }

    /// Add these tabs after the ones in `layout` and focus the pane that was focused
    /// when they were saved.
    ///
    /// `spawn` starts a shell in a directory and returns its new, never used pane ID.
    /// Every directory is checked before the first call: if any is missing or
    /// inaccessible, nothing is spawned. On any error `layout` is unchanged, and the
    /// caller should discard whatever `spawn` has started.
    pub fn append(
        &self,
        layout: &mut Layout,
        mut spawn: impl FnMut(&Path) -> Result<Id>,
    ) -> Result<()> {
        self.check_directories()?;
        let mut used = HashSet::new();
        for tab in &layout.tabs {
            used.insert(tab.id);
            tree_ids(&tab.tree, &mut used);
        }
        self.materialize(layout, |dir| {
            let id = spawn(dir)?;
            ensure!(used.insert(id), "Pane ID {id} is already in use");
            Ok(id)
        })
    }

    /// A private set of pane IDs indexing the returned directory list.
    /// The picker needs only the saved structure, even on an offline mount.
    /// Never probe a working directory or start a shell for a preview.
    pub fn preview(&self) -> Result<(Layout, Vec<PathBuf>)> {
        let mut directories = Vec::with_capacity(self.count());
        let mut layout = Layout::default();
        self.materialize(&mut layout, |path| {
            let id = directories.len() as Id;
            directories.push(path.to_owned());
            Ok(id)
        })?;
        Ok((layout, directories))
    }

    fn materialize(
        &self,
        layout: &mut Layout,
        mut leaf: impl FnMut(&Path) -> Result<Id>,
    ) -> Result<()> {
        let mut tabs = Vec::with_capacity(self.tabs.len());
        for saved in &self.tabs {
            let tree = saved.tree(&mut leaf)?;
            tabs.push(Tab {
                id: first_pane(&tree),
                active: tree.ids()[saved.active],
                tree,
                name: saved.name.clone(),
            });
        }
        layout.index = layout.tabs.len() + self.active;
        layout.tabs.extend(tabs);
        Ok(())
    }

    /// Report all missing directories before opening any terminals.
    fn check_directories(&self) -> Result<()> {
        let mut seen = HashSet::new();
        let mut failed = None;
        let mut others = 0;
        for dir in self.tabs.iter().flat_map(SavedTab::directories) {
            if !seen.insert(dir) {
                continue;
            }
            // Looking up "." takes the same search permission as entering does.
            if let Err(e) = fs::metadata(dir.join(".")) {
                if failed.is_none() {
                    failed = Some((dir, e));
                } else {
                    others += 1;
                }
            }
        }
        match failed {
            None => Ok(()),
            Some((dir, e)) if others == 0 => bail!("Cannot open {} · {e}", dir.display()),
            Some((dir, e)) => bail!("Cannot open {} and {others} more · {e}", dir.display()),
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(!self.tabs.is_empty(), "The layout has no tabs");
        ensure!(
            self.count() <= MAX_PANES,
            "A saved layout can have at most {MAX_PANES} panes"
        );
        ensure!(
            self.active < self.tabs.len(),
            "The active tab does not exist"
        );
        for (i, tab) in self.tabs.iter().enumerate() {
            tab.validate().map_err(|e| anyhow!("Tab {} · {e}", i + 1))?;
        }
        Ok(())
    }

    fn parse(source: &str) -> Result<Self> {
        // Look at the version alone first. Other versions may have other fields.
        #[derive(Deserialize)]
        struct Header {
            schema: u32,
        }
        let invalid = |e: toml::de::Error| anyhow!("{}", e.message());
        let Header { schema } = toml::from_str(source).map_err(invalid)?;
        ensure!(
            schema == SCHEMA,
            "Version {schema} of the format is not supported"
        );
        let blueprint: Self = toml::from_str(source).map_err(invalid)?;
        blueprint.validate()?;
        Ok(blueprint)
    }

    fn save_in(&self, dir: &Path, name: &str, confirmed: Option<Revision>) -> Result<WriteOutcome> {
        let path = file(dir, name)?;
        self.check_directories()
            .map_err(|e| anyhow!("Layout not saved · {e}"))?;
        let data = toml::to_string(self)?;
        ensure!(data.len() <= MAX_FILE, "The layout is too large to save");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| anyhow!("Cannot create {} · {e}", dir.display()))?;
        atomic_write(&path, &data, confirmed)
            .map_err(|e| anyhow!("Cannot save layout {name} · {e}"))
    }

    fn load_in(dir: &Path, name: &str) -> Result<Self> {
        let path = file(dir, name)?;
        let read = || -> Result<String> {
            // Opening a pipe would block.
            let mut source = String::new();
            open_document(&path)?
                .take(MAX_FILE as u64 + 1)
                .read_to_string(&mut source)?;
            ensure!(source.len() <= MAX_FILE, "The file is too large");
            Ok(source)
        };
        read().and_then(|source| Self::parse(&source)).map_err(|e| {
            match e.downcast_ref::<std::io::Error>() {
                Some(e) if e.kind() == ErrorKind::NotFound => {
                    anyhow!("There is no saved layout named {name}")
                }
                _ => anyhow!("Cannot load layout {name} · {e}"),
            }
        })
    }
}

impl SavedTab {
    fn directories(&self) -> impl Iterator<Item = &Path> {
        self.nodes.iter().filter_map(|node| match node {
            Node::Pane(dir) => Some(dir.as_path()),
            _ => None,
        })
    }

    /// Rebuild the split tree, asking `leaf` for each pane's ID in order.
    fn tree(&self, leaf: &mut impl FnMut(&Path) -> Result<Id>) -> Result<Tree> {
        let mut nodes = self.nodes.iter();
        let tree = build(&mut nodes, 0, leaf)?;
        ensure!(nodes.next().is_none(), "There are panes outside its splits");
        Ok(tree)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.name.len() <= MAX_TAB_NAME && !self.name.chars().any(char::is_control),
            "Its name must be at most {MAX_TAB_NAME} bytes without control characters"
        );
        let mut panes = 0;
        self.tree(&mut |dir| {
            let text = dir
                .to_str()
                .with_context(|| format!("{} is not valid UTF-8", dir.display()))?;
            ensure!(dir.is_absolute(), "{text:?} is not an absolute path");
            ensure!(
                text.len() < MAX_PATH && !text.contains('\0'),
                "A directory's path is too long or contains a NUL"
            );
            panes += 1;
            Ok(panes)
        })?;
        ensure!(
            (self.active as u64) < panes,
            "Its active pane does not exist"
        );
        Ok(())
    }
}

fn flatten(tree: &Tree, directory: &impl Fn(Id) -> PathBuf, nodes: &mut Vec<Node>) {
    match tree {
        Tree::Leaf(id) => nodes.push(Node::Pane(directory(*id))),
        Tree::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } => {
            nodes.push(match axis {
                Axis::Columns => Node::Columns(*ratio),
                Axis::Rows => Node::Rows(*ratio),
            });
            flatten(first, directory, nodes);
            flatten(second, directory, nodes);
        }
    }
}

fn build<'a>(
    nodes: &mut impl Iterator<Item = &'a Node>,
    depth: usize,
    leaf: &mut impl FnMut(&Path) -> Result<Id>,
) -> Result<Tree> {
    let (axis, ratio) = match nodes.next().context("A split is missing a pane")? {
        Node::Pane(dir) => return Ok(Tree::Leaf(leaf(dir)?)),
        Node::Columns(ratio) => (Axis::Columns, *ratio),
        Node::Rows(ratio) => (Axis::Rows, *ratio),
    };
    ensure!(
        depth < MAX_DEPTH,
        "Splits can be nested at most {MAX_DEPTH} deep"
    );
    ensure!(
        (0. ..=1.).contains(&ratio),
        "A split's ratio must be between 0 and 1"
    );
    let first = Box::new(build(nodes, depth + 1, leaf)?);
    let second = Box::new(build(nodes, depth + 1, leaf)?);
    Ok(Tree::Split {
        // As in a live split, name the divider after a pane. Each pane comes first in
        // the second half of at most one split, so no two dividers share an ID.
        id: first_pane(&second),
        axis,
        ratio,
        first,
        second,
    })
}

fn first_pane(mut tree: &Tree) -> Id {
    loop {
        match tree {
            Tree::Leaf(id) => return *id,
            Tree::Split { first, .. } => tree = first,
        }
    }
}

/// Collect the IDs of both panes and dividers.
fn tree_ids(tree: &Tree, ids: &mut HashSet<Id>) {
    match tree {
        Tree::Leaf(id) => {
            ids.insert(*id);
        }
        Tree::Split {
            id, first, second, ..
        } => {
            ids.insert(*id);
            tree_ids(first, ids);
            tree_ids(second, ids);
        }
    }
}

fn directory() -> Result<PathBuf> {
    let absolute = |path: &PathBuf| path.is_absolute();
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(absolute)
        .or_else(|| {
            let home = env::home_dir().filter(absolute)?;
            Some(home.join(".local/state"))
        })
        .context("Saved layouts need a home directory")?;
    Ok(state.join("multi-term/layouts"))
}

fn name_error(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Give the layout a name.")
    } else if name.starts_with('.') {
        Some("Choose a name that doesn’t start with a period.")
    } else if name.trim() != name {
        Some("Remove the spaces around the name.")
    } else if name.contains('/') {
        Some("Remove the slash from the name.")
    } else if name.contains(char::is_control) {
        Some("Remove control characters from the name.")
    } else if name.len() > 200 || name.graphemes(true).count() > MAX_NAME {
        // Leave room for the temporary filename on a 255-byte filesystem.
        Some("Shorten the name to 48 characters or fewer.")
    } else {
        None
    }
}

fn file(dir: &Path, name: &str) -> Result<PathBuf> {
    Blueprint::validate_name(name)?;
    Ok(dir.join(format!("{name}.toml")))
}

fn names_in(dir: &Path) -> Result<Vec<String>> {
    let read = || -> std::io::Result<Vec<String>> {
        let entries = match fs::read_dir(dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            entries => entries?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str()
                && let Some(name) = name.strip_suffix(".toml")
                && name_error(name).is_none()
                && entry.path().is_file()
            {
                names.push(name.to_owned());
            }
        }
        names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
        Ok(names)
    };
    read().map_err(|e| anyhow!("Cannot list saved layouts · {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Edge;
    use std::{
        ffi::OsStr,
        os::unix::{
            ffi::OsStrExt,
            fs::{PermissionsExt, symlink},
        },
        sync::atomic::{AtomicU32, Ordering},
    };

    /// A scratch directory, removed even when a test fails.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("multi-term-layouts-{}-{n}", std::process::id());
            let dir = env::temp_dir().join(name);
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Tab "api" holds `1 | (2 / (3 | 4))` with 3 active, then come a lone pane 5 and
    /// `7 / 6`, whose divider was minted by a move. The first tab is selected.
    fn sample() -> Layout {
        let mut l = Layout::default();
        l.new_tab(1);
        l.tabs[0].name = "api".into();
        l.split(2, Axis::Columns);
        l.split(3, Axis::Rows);
        l.split(4, Axis::Columns);
        l.tabs[0].tree.set_ratio(2, 0.1);
        l.tabs[0].tree.set_ratio(4, 0.73);
        l.new_tab(5);
        l.new_tab(6);
        l.new_tab(7);
        assert!(l.move_pane(7, 6, Edge::Top));
        l.focus(3);
        l
    }

    fn capture(l: &Layout) -> Blueprint {
        Blueprint::capture(l, |_| "/".into()).unwrap()
    }

    fn one_tab(nodes: Vec<Node>) -> Blueprint {
        Blueprint {
            schema: SCHEMA,
            active: 0,
            tabs: vec![SavedTab {
                name: String::new(),
                active: 0,
                nodes,
            }],
        }
    }

    fn chain(splits: usize) -> Vec<Node> {
        let pane = || Node::Pane("/".into());
        let mut nodes = Vec::new();
        for _ in 0..splits {
            nodes.extend([Node::Columns(0.5), pane()]);
        }
        nodes.push(pane());
        nodes
    }

    fn dividers(tree: &Tree, ids: &mut Vec<Id>) {
        if let Tree::Split {
            id, first, second, ..
        } = tree
        {
            ids.push(*id);
            dividers(first, ids);
            dividers(second, ids);
        }
    }

    #[test]
    fn diagrams_keep_order_focus_and_ratios_without_visiting_the_folders() {
        let original = sample();
        let saved = Blueprint::capture(&original, |id| format!("/offline/{id}").into()).unwrap();
        let (preview, paths) = saved.preview().unwrap();
        assert_eq!(paths.len(), 7);
        assert_eq!(preview.all(), (0..7).collect::<Vec<_>>());
        assert_eq!(paths[preview.focused() as usize], Path::new("/offline/3"));
        let round_trip = Blueprint::capture(&preview, |id| paths[id as usize].clone()).unwrap();
        assert_eq!(round_trip, saved);
    }

    #[test]
    fn a_saved_layout_restores_beside_existing_tabs() {
        let scratch = Scratch::new();
        let place = |id: Id| scratch.0.join(format!("pane \"{id}\"\n é"));
        for id in 1..=7 {
            fs::create_dir(place(id)).unwrap();
        }
        let store = scratch.0.join("state/layouts");
        let saved = Blueprint::capture(&sample(), place).unwrap();
        assert_eq!(saved.count(), 7);
        saved.save_in(&store, "Work", None).unwrap();
        let loaded = Blueprint::load_in(&store, "Work").unwrap();
        assert_eq!(loaded, saved);

        let mut l = sample();
        let before = format!("{:?}", l.tabs);
        let mut next = 7;
        let mut opened = vec![];
        loaded
            .append(&mut l, |dir| {
                next += 1;
                opened.push(dir.to_owned());
                Ok(next)
            })
            .unwrap();
        assert_eq!(opened, [1, 2, 3, 4, 5, 7, 6].map(place));
        assert_eq!(format!("{:?}", &l.tabs[..3]), before);
        assert_eq!((l.index, l.focused()), (3, 10));
        assert_eq!(l.current().name, "api");
        assert_eq!(l.all().len(), 14);

        // Capturing the restored tabs gives back the same shape, ratios and names.
        let mut restored = Layout::default();
        restored.tabs = l.tabs.split_off(3);
        let again = Blueprint::capture(&restored, |id| opened[id as usize - 8].clone());
        assert_eq!(again.unwrap(), saved);
    }

    #[test]
    fn restored_ids_are_unique_and_editable() {
        let mut l = sample();
        let mut next = 7;
        let saved = capture(&l);
        for _ in 0..2 {
            saved
                .append(&mut l, |_| {
                    next += 1;
                    Ok(next)
                })
                .unwrap();
        }
        let mut splits = vec![];
        for tab in &l.tabs {
            assert!(tab.tree.contains(tab.active));
            dividers(&tab.tree, &mut splits);
        }
        for mut ids in [l.all(), splits, l.tabs.iter().map(|tab| tab.id).collect()] {
            let count = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), count);
        }
        assert!(l.move_pane(8, 1, Edge::Left));
        assert!(l.break_out(9));
        l.remove(10);
        assert_eq!(l.all().len(), 20);
    }

    #[test]
    fn an_empty_layout_can_be_filled_but_not_saved() {
        let mut l = Layout::default();
        assert!(Blueprint::capture(&l, |_| "/".into()).is_err());
        let mut next = 0;
        capture(&sample())
            .append(&mut l, |_| {
                next += 1;
                Ok(next)
            })
            .unwrap();
        assert_eq!((l.tabs.len(), l.focused()), (3, 3));
    }

    #[test]
    fn a_failed_restore_leaves_the_layout_alone() {
        let mut l = sample();
        let before = format!("{l:?}");
        let saved = capture(&l);
        let mut next = 7;
        let error = saved.append(&mut l, |_| {
            next += 1;
            ensure!(next < 13, "out of terminals");
            Ok(next)
        });
        assert_eq!(error.unwrap_err().to_string(), "out of terminals");
        assert_eq!(format!("{l:?}"), before);
        // IDs that are already taken, by a pane and by one restored just before.
        for id in [4, 100] {
            assert!(saved.append(&mut l, |_| Ok(id)).is_err());
            assert_eq!(format!("{l:?}"), before);
        }
    }

    #[test]
    fn unusable_directories_stop_a_restore_before_it_spawns() {
        let scratch = Scratch::new();
        let file = scratch.0.join("file");
        fs::write(&file, "").unwrap();
        let locked = scratch.0.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
        let gone = scratch.0.join("gone");
        let mut bad = vec![file, gone.clone()];
        // Root can enter anything.
        if fs::metadata(locked.join(".")).is_err() {
            bad.push(locked);
        }
        let mut l = sample();
        let before = format!("{l:?}");
        let mut attempt = |place: &dyn Fn(Id) -> PathBuf| {
            Blueprint::capture(&sample(), place)
                .unwrap()
                .append(&mut l, |_| panic!("spawned a shell"))
                .unwrap_err()
                .to_string()
        };
        for dir in bad {
            // Two panes share the bad directory, which is reported once.
            let error = attempt(&|id| if id > 5 { dir.clone() } else { "/".into() });
            let expected = format!("Cannot open {} · ", dir.display());
            assert!(error.starts_with(&expected), "{error}");
        }
        let error = attempt(&|id| gone.join(id.to_string()));
        assert!(error.contains("gone/1 and 6 more · "), "{error}");
        assert_eq!(format!("{l:?}"), before);
    }

    #[test]
    fn capture_rejects_what_could_not_be_loaded() {
        let l = sample();
        let long = format!("/{}", "x".repeat(MAX_PATH));
        for dir in [b"".as_slice(), b"srv", b"/a\0b", b"/\xff", long.as_bytes()] {
            let dir = Path::new(OsStr::from_bytes(dir));
            assert!(Blueprint::capture(&l, |_| dir.into()).is_err(), "{dir:?}");
        }
        for ratio in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
            let mut l = sample();
            l.tabs[0].tree.set_ratio(3, ratio);
            assert!(Blueprint::capture(&l, |_| "/".into()).is_err(), "{ratio}");
        }
        for name in ["a\nb".to_owned(), "x".repeat(MAX_TAB_NAME + 1)] {
            let mut l = sample();
            l.tabs[0].name = name;
            assert!(Blueprint::capture(&l, |_| "/".into()).is_err());
        }
        let mut l = Layout::default();
        for id in 1..=MAX_PANES as Id {
            l.new_tab(id);
        }
        assert_eq!(capture(&l).count(), MAX_PANES);
        l.new_tab(1000);
        assert!(Blueprint::capture(&l, |_| "/".into()).is_err());
    }

    #[test]
    fn nesting_is_limited() {
        let deepest = one_tab(chain(MAX_DEPTH));
        let text = toml::to_string(&deepest).unwrap();
        assert_eq!(Blueprint::parse(&text).unwrap(), deepest);
        let text = toml::to_string(&one_tab(chain(MAX_DEPTH + 1))).unwrap();
        let error = Blueprint::parse(&text).unwrap_err().to_string();
        assert!(error.contains("nested"), "{error}");
        // Splits alone are cheap to write. They must not exhaust the stack.
        let endless = one_tab(vec![Node::Rows(0.5); 20_000]);
        assert!(Blueprint::parse(&toml::to_string(&endless).unwrap()).is_err());
    }

    #[test]
    fn the_documented_example_works_and_bad_files_do_not() {
        let example = include_str!("blueprint.rs")
            .split("//! ```")
            .nth(1)
            .unwrap()
            .trim_start_matches("toml")
            .replace("//!", "");
        let parsed = Blueprint::parse(&example).unwrap();
        assert_eq!(parsed.count(), 3);
        for (good, bad) in [
            ("schema = 1", ""),
            ("schema = 1", "schema = 2\nfuture = true"),
            ("schema = 1", "schema = 1\ncommand = \"ls\""),
            ("schema = 1\n active = 0", "schema = 1\nactive = 1"),
            ("schema = 1\n active = 0", "schema = 1\nactive = -1"),
            ("active = 2", "active = 3"),
            ("active = 2", "active = 2\ncommand = \"ls\""),
            ("[[tabs]]", "[[tabs]]\nactive = 0\nnodes = []\n[[tabs]]"),
            ("columns = 0.6", "columns = nan"),
            ("columns = 0.6", "columns = 1e99"),
            ("columns = 0.6", "columns = -0.5"),
            ("columns = 0.6", "columns = \"half\""),
            ("columns = 0.6", "columns = 0.6, rows = 0.5"),
            ("{ columns = 0.6 },", ""),
            ("{ pane = \"/var/log\" },", ""),
            ("pane = \"/var/log\"", "command = \"ls\""),
            ("pane = \"/var/log\"", "pane = \"var/log\""),
            ("pane = \"/var/log\"", "pane = \"~/log\""),
            ("pane = \"/var/log\"", "pane = \"/var\\u0000\""),
            ("\"api\"", "\"a\\npi\""),
            ("nodes = [", "nodes = "),
        ] {
            let text = example.replacen(good, bad, 1);
            assert_ne!(text, example, "{good}");
            assert!(Blueprint::parse(&text).is_err(), "{bad}");
        }
        assert!(Blueprint::parse("schema = 1\nactive = 0\ntabs = []").is_err());
        let newer = Blueprint::parse("schema = 2\nfuture = true").unwrap_err();
        assert!(newer.to_string().contains("Version 2"), "{newer}");
    }

    #[test]
    fn files_are_private_replaced_atomically_and_listed() {
        let scratch = Scratch::new();
        let dir = scratch.0.join("multi-term/layouts");
        assert!(names_in(&dir).unwrap().is_empty());
        assert!(!dir.exists(), "listing must not create anything");
        let saved = capture(&sample());
        for name in ["beta", "Alpha", "données 1", "a.b"] {
            saved.save_in(&dir, name, None).unwrap();
        }
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let beta = dir.join("beta.toml");
        assert_eq!((mode(&dir), mode(&beta)), (0o700, 0o600));

        // Replacing a file, even one opened up by hand, makes it private again.
        fs::set_permissions(&beta, fs::Permissions::from_mode(0o644)).unwrap();
        let small = one_tab(chain(1));
        let WriteOutcome::Confirm(revision) = small.save_in(&dir, "beta", None).unwrap() else {
            panic!("a new save must not replace an existing layout without confirmation");
        };
        assert_eq!(Blueprint::load_in(&dir, "beta").unwrap(), saved);
        assert_eq!(
            small.save_in(&dir, "beta", Some(revision)).unwrap(),
            WriteOutcome::Saved
        );
        assert_eq!(mode(&beta), 0o600);
        assert_eq!(Blueprint::load_in(&dir, "beta").unwrap(), small);

        fs::create_dir(dir.join("folder.toml")).unwrap();
        fs::write(dir.join(".hidden.toml"), "").unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();
        symlink("nowhere", dir.join("dangling.toml")).unwrap();
        symlink("beta.toml", dir.join("link.toml")).unwrap();
        let names = names_in(&dir).unwrap();
        assert_eq!(names, ["a.b", "Alpha", "beta", "données 1", "link"]);
        assert!(names_in(&beta).is_err());
    }

    #[test]
    fn a_layout_that_could_not_be_opened_does_not_replace_one_that_can() {
        let scratch = Scratch::new();
        let dir = scratch.0.join("layouts");
        let gone = scratch.0.join("gone (deleted)");
        let bad = one_tab(vec![Node::Pane(gone.clone())]);
        let error = bad.save_in(&dir, "work", None).unwrap_err().to_string();
        let expected = format!("Layout not saved · Cannot open {} · ", gone.display());
        assert!(error.starts_with(&expected), "{error}");
        assert!(!dir.exists(), "a failed save must not create anything");

        let good = capture(&sample());
        good.save_in(&dir, "work", None).unwrap();
        assert!(bad.save_in(&dir, "work", None).is_err());
        assert_eq!(Blueprint::load_in(&dir, "work").unwrap(), good);
    }

    #[test]
    fn unsafe_names_and_unreadable_files_are_errors() {
        let scratch = Scratch::new();
        let dir = scratch.0.join("layouts");
        let saved = capture(&sample());
        let long = "x".repeat(MAX_NAME + 1);
        for name in [
            "", " ", " a", "a ", ".", "..", ".a", "../a", "/a", "a/b", "a\0", "a\n", &long,
        ] {
            assert!(saved.save_in(&dir, name, None).is_err(), "{name:?}");
            assert!(Blueprint::load_in(&dir, name).is_err(), "{name:?}");
        }
        assert!(!dir.exists(), "a bad name must not create anything");
        for name in [
            &long[1..],
            &"作".repeat(MAX_NAME),
            &"e\u{301}".repeat(MAX_NAME),
        ] {
            assert_eq!(
                saved.save_in(&dir, name, None).unwrap(),
                WriteOutcome::Saved
            );
            assert_eq!(Blueprint::load_in(&dir, name).unwrap(), saved);
        }
        assert!(file(&dir, &"👩‍💻".repeat(MAX_NAME)).is_err());

        let error = |name: &str| Blueprint::load_in(&dir, name).unwrap_err().to_string();
        assert_eq!(error("absent"), "There is no saved layout named absent");
        fs::write(dir.join("binary.toml"), b"\xff\xfe").unwrap();
        fs::write(dir.join("huge.toml"), "#".repeat(MAX_FILE + 1)).unwrap();
        fs::create_dir(dir.join("folder.toml")).unwrap();
        for name in ["binary", "huge", "folder"] {
            let error = error(name);
            let expected = format!("Cannot load layout {name} · ");
            assert!(error.starts_with(&expected), "{error}");
        }
        assert!(saved.save_in(&dir, "folder", None).is_err());
        let left = fs::read_dir(&dir).unwrap().filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".tmp")
        });
        assert_eq!(left.count(), 0, "temporary files were left behind");
    }
}
