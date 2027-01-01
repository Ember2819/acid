//! Inventory on the session host. Only the display fields below cross the
//! link. Never run config commands, expand variables or connect to a server.
mod codex;
#[cfg(test)]
mod tests;

use crate::{
    agents::Provider,
    control::{join, skill},
    settings,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    Session,
    Project,
    Local,
    User,
    Shared,
    Plugin,
    System,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Project => "Project",
            Self::Local => "Local",
            Self::User => "User",
            Self::Shared => "Shared",
            Self::Plugin => "Plugin",
            Self::System => "Built-in",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Switch {
    Skill(String),
    Server(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Change {
    Refresh,
    InstallSkill,
    Set {
        target: Switch,
        enabled: bool,
        revision: Option<settings::Revision>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub scope: Scope,
    pub source: String,
    pub detail: String,
    pub disabled: bool,
    pub toggle: Option<Switch>,
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Report {
    pub project: String,
    pub skills: Vec<Entry>,
    pub servers: Vec<Entry>,
    pub warnings: Vec<String>,
    pub installed: bool,
    pub revision: Option<settings::Revision>,
}

/// Captured from the terminal by the session, never from a remote path argument.
pub(crate) struct ContextInfo {
    pub provider: Provider,
    pub directory: PathBuf,
    pub joined: bool,
    pub strict_mcp: bool,
}

struct Roots {
    home: PathBuf,
    provider: PathBuf,
    claude: PathBuf,
    opencode_file: Option<PathBuf>,
}

impl Roots {
    fn current(provider: Provider) -> Result<Self> {
        let home = env::home_dir().context("Cannot locate the session user's home directory")?;
        let var = |key: &str| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let claude = var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
        let provider = match provider {
            Provider::Codex => var("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            Provider::Claude => claude.clone(),
            Provider::OpenCode => var("OPENCODE_CONFIG_DIR").unwrap_or_else(|| {
                var("XDG_CONFIG_HOME")
                    .unwrap_or_else(|| home.join(".config"))
                    .join("opencode")
            }),
            Provider::Copilot => var("COPILOT_HOME").unwrap_or_else(|| home.join(".copilot")),
            Provider::Pi => var("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi/agent")),
            Provider::Antigravity => home.join(".gemini/config"),
            Provider::Grok => home.join(".grok"),
            Provider::Droid => home.join(".factory"),
        };
        Ok(Self {
            home,
            provider,
            claude,
            opencode_file: var("OPENCODE_CONFIG"),
        })
    }
}

pub(crate) fn run(context: ContextInfo, change: Change) -> Result<Report> {
    let roots = Roots::current(context.provider)?;
    match change {
        Change::Refresh => {}
        Change::InstallSkill => {
            skill::install()?;
        }
        Change::Set {
            target,
            enabled,
            revision,
        } => {
            ensure!(
                context.provider == Provider::Codex,
                "This setting belongs to Codex"
            );
            let current = scan(&context, &roots);
            let found =
                current.skills.iter().chain(&current.servers).any(|entry| {
                    entry.toggle.as_ref() == Some(&target) && entry.disabled == enabled
                });
            ensure!(
                found && current.revision == revision,
                "Settings changed. Refresh the list and try again."
            );
            codex::set(
                &roots.provider.join("config.toml"),
                &target,
                enabled,
                revision,
            )?;
        }
    }
    let mut report = scan(&context, &roots);
    report.installed = skill::is_installed();
    Ok(report)
}

const MAX_ENTRIES: usize = 1024;
const MAX_CONFIG: usize = 4 << 20;

#[derive(Default)]
struct Scan {
    report: Report,
    seen: HashSet<PathBuf>,
    disabled: HashSet<String>,
    server_off: HashSet<String>,
    plugin_off: HashSet<String>,
    remaining: usize,
    codex: bool,
    writable: bool,
}

fn scan(ctx: &ContextInfo, roots: &Roots) -> Report {
    use Provider::*;
    use Scope::*;
    let root = &roots.provider;
    let home = &roots.home;
    let project = &ctx.directory;
    let mut s = Scan {
        remaining: 8192,
        codex: ctx.provider == Codex,
        writable: true,
        ..Default::default()
    };
    s.report.project = display(project);

    if ctx.joined && ctx.provider != Pi {
        s.report.servers.push(Entry {
            name: join::NAME.into(),
            scope: Session,
            source: String::new(),
            detail: "Local · team messaging and coordination".into(),
            disabled: false,
            toggle: None,
        });
    }

    // Read settings before cataloguing skills so disabled entries remain visible.
    match ctx.provider {
        Codex => {
            let path = root.join("config.toml");
            s.report.revision = settings::revision(&path).unwrap_or_default();
            s.config(path, User, false);
        }
        Claude => {
            let config = root.join(".claude.json");
            let config = if config.exists() {
                config
            } else if root == &home.join(".claude") {
                home.join(".claude.json")
            } else {
                config
            };
            s.claude(&config, project);
        }
        OpenCode => {
            s.opencode(root, User);
            if let Some(file) = &roots.opencode_file {
                s.config(file.clone(), User, false);
            }
        }
        Copilot => s.config(root.join("mcp-config.json"), User, false),
        Pi | Droid => s.config(root.join("mcp.json"), User, false),
        Grok => s.config(root.join("config.toml"), User, false),
        Antigravity => {
            for folder in ["config", "antigravity-cli", "antigravity"] {
                let dir = home.join(".gemini").join(folder);
                s.config(dir.join("mcp_config.json"), User, false);
                s.skills(&dir.join("skills"), User, false, 0);
            }
            s.skills(&home.join(".gemini/skills"), User, false, 0);
            for plugin in s.children(&root.join("plugins")) {
                s.plugin(&plugin, false);
            }
        }
    }
    if ctx.provider == Codex {
        s.skills(&root.join("skills/.system"), System, false, 0);
        s.skills(Path::new("/etc/codex/skills"), System, false, 0);
    }
    s.skills(&root.join("skills"), User, false, 0);
    if ctx.provider != Claude {
        s.skills(&home.join(".agents/skills"), Shared, false, 0);
    }
    if ctx.provider == OpenCode {
        s.skills(&roots.claude.join("skills"), Shared, false, 0);
    }
    if matches!(ctx.provider, Codex | Claude) {
        s.plugins(root, ctx.provider, project);
    }

    // Resolve parents only within the current checkout. A worktree's .git
    // is a file, so checking is_dir would mix two different projects.
    let mut dirs = Vec::new();
    for dir in project.ancestors().take(48) {
        if dir == home || dir.parent().is_none() {
            break;
        }
        dirs.push(dir);
        if dir.join(".git").exists() || dir.join(".jj").exists() {
            break;
        }
    }
    for dir in dirs {
        let folders: &[&str] = match ctx.provider {
            Codex => &[".agents", ".codex"],
            Claude => &[".claude"],
            OpenCode => &[".opencode", ".agents", ".claude"],
            Copilot => &[".github", ".agents", ".claude"],
            Pi => &[".pi", ".agents"],
            Antigravity => &[".agents", ".agent"],
            Grok => &[".grok", ".agents"],
            Droid => &[".factory", ".agents", ".agent"],
        };
        for folder in folders {
            s.skills(&dir.join(folder).join("skills"), Project, false, 0);
        }
        match ctx.provider {
            Codex => s.config(dir.join(".codex/config.toml"), Project, false),
            Claude => {
                s.config(dir.join(".mcp.json"), Project, false);
                for name in [".claude/settings.json", ".claude/settings.local.json"] {
                    if let Some(conf) = s.data(&dir.join(name)) {
                        s.disabled_servers(&conf["disabledMcpjsonServers"]);
                    }
                }
            }
            OpenCode => {
                s.opencode(dir, Project);
                s.opencode(&dir.join(".opencode"), Project);
            }
            Copilot => {
                for file in [".github/mcp.json", ".mcp.json", ".copilot/mcp-config.json"] {
                    s.config(dir.join(file), Project, true);
                }
            }
            Pi => s.config(dir.join(".pi/mcp.json"), Project, false),
            Grok => s.config(dir.join(".grok/config.toml"), Project, false),
            Droid => s.config(dir.join(".factory/mcp.json"), Project, false),
            Antigravity => s.config(dir.join(".agents/mcp_config.json"), Project, false),
        }
    }

    for item in &mut s.report.servers {
        if item.scope != Session && (ctx.strict_mcp || s.server_off.contains(&item.name)) {
            item.disabled = true;
            if ctx.strict_mcp {
                item.detail
                    .push_str(" · Excluded by this read-only Claude session");
            }
        }
    }
    let order = |item: &Entry| (item.scope != Session, item.name.to_lowercase());
    s.report.skills.sort_by_key(order);
    s.report.servers.sort_by_key(order);
    s.report
}

fn display(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(4096)
        .collect()
}

fn clean(value: &str, limit: usize) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

impl Scan {
    fn warn(&mut self, message: &str, path: &Path) {
        if self.report.warnings.len() < 12 {
            self.report
                .warnings
                .push(format!("{message} · {}", display(path)));
        }
    }

    fn children(&mut self, path: &Path) -> Vec<PathBuf> {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    self.warn("Cannot read folder", path);
                }
                return vec![];
            }
        };
        let mut result = Vec::new();
        for entry in entries.flatten() {
            if self.remaining == 0 {
                self.warn("Scan limit reached", path);
                break;
            }
            self.remaining -= 1;
            if !entry.file_name().as_encoded_bytes().starts_with(b".") {
                result.push(entry.path());
            }
        }
        result.sort();
        result
    }

    fn skills(&mut self, dir: &Path, scope: Scope, disabled: bool, depth: usize) {
        if depth > 6 || !dir.is_dir() {
            return;
        }
        let Ok(real) = dir.canonicalize() else { return };
        if !self.seen.insert(real) {
            return;
        }
        let path = dir.join("SKILL.md");
        if path.is_file() {
            self.skill(&path, scope, disabled);
            return;
        }
        for child in self.children(dir) {
            if child.is_dir() {
                self.skills(&child, scope, disabled, depth + 1);
            }
        }
    }

    fn skill(&mut self, path: &Path, scope: Scope, disabled: bool) {
        if self.report.skills.len() >= MAX_ENTRIES {
            self.warn("Skill limit reached", path);
            return;
        }
        let Ok(real) = path.canonicalize() else {
            return;
        };
        if !self.seen.insert(real.clone()) {
            return;
        }
        let Ok(text) = settings::read_bounded(path, 512 << 10) else {
            self.warn("Cannot read skill", path);
            return;
        };
        let (name, detail) = frontmatter(&text).unwrap_or_default();
        let fallback = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or("Unnamed");
        let source = display(path);
        let key = display(&real);
        let disabled = disabled || self.disabled.contains(&source) || self.disabled.contains(&key);
        let toggle = (self.codex
            && self.writable
            && matches!(scope, Scope::User | Scope::Shared)
            && real.to_str() == Some(&key)
            && path.to_str() == Some(&source))
        .then(|| {
            Switch::Skill(if self.disabled.contains(&source) {
                source.clone()
            } else {
                key
            })
        });
        self.report.skills.push(Entry {
            name: clean(
                if name.trim().is_empty() {
                    fallback
                } else {
                    &name
                },
                160,
            ),
            detail: clean(&detail, 1200),
            scope,
            source,
            disabled,
            toggle,
        });
    }
}

fn frontmatter(text: &str) -> Option<(String, String)> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Header {
        name: String,
        description: String,
    }
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (header, _) = text.strip_prefix("---\n")?.split_once("\n---")?;
    if header.len() > 16 * 1024 {
        return None;
    }
    let header: Header = serde_yaml_ng::from_str(header).ok()?;
    Some((header.name, header.description))
}

impl Scan {
    fn data(&mut self, path: &Path) -> Option<Value> {
        let raw = match settings::read_bounded(path, MAX_CONFIG) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Err(_) => {
                self.warn("Cannot read configuration", path);
                return None;
            }
        };
        let text = raw.trim_start_matches('\u{feff}');
        let value: Option<Value> = match path.extension().and_then(|e| e.to_str()) {
            Some("toml") => toml::from_str(text).ok(),
            Some("jsonc") => jsonc_parser::parse_to_serde_value(text, &Default::default()).ok(),
            _ => serde_json::from_str(text).ok(),
        };
        // A parser error can include the exact line containing a credential.
        if !value.as_ref().is_some_and(Value::is_object) {
            self.warn("Invalid configuration", path);
            return None;
        }
        value
    }

    fn config(&mut self, path: PathBuf, scope: Scope, bare: bool) {
        let Ok(real) = path.canonicalize() else {
            if path.symlink_metadata().is_ok() {
                self.warn("Cannot resolve configuration", &path);
            }
            return;
        };
        if !self.seen.insert(real) {
            return;
        }
        let Some(data) = self.data(&path) else {
            if scope == Scope::User && self.codex {
                self.writable = false;
            }
            return;
        };
        if self.codex && scope == Scope::User {
            for entry in data["skills"]["config"].as_array().into_iter().flatten() {
                if entry["enabled"] == false
                    && let Some(path) = entry["path"].as_str()
                {
                    self.disabled.insert(path.into());
                }
            }
            for (key, info) in data["plugins"].as_object().into_iter().flatten() {
                if info["enabled"] == false {
                    self.plugin_off.insert(key.clone());
                }
            }
        }
        let map = data
            .get("mcp_servers")
            .or_else(|| data.get("mcpServers"))
            .or_else(|| {
                // OpenCode supports a flat map and a newer servers table
                // alongside global options such as timeout.
                let mcp = data.get("mcp")?;
                let nested = mcp.get("servers").filter(|servers| {
                    servers
                        .as_object()
                        .is_some_and(|map| map.values().all(Value::is_object))
                });
                Some(nested.unwrap_or(mcp))
            });
        if let Some(servers) = map.or_else(|| bare.then_some(&data)) {
            self.servers(&path, scope, servers, false);
        }
    }

    fn opencode(&mut self, dir: &Path, scope: Scope) {
        for filename in ["opencode.json", "opencode.jsonc"] {
            self.config(dir.join(filename), scope, false);
        }
    }

    fn disabled_servers(&mut self, list: &Value) {
        self.server_off.extend(
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(String::from),
        );
    }

    fn claude(&mut self, path: &Path, project: &Path) {
        let Some(data) = self.data(path) else { return };
        self.servers(path, Scope::User, &data["mcpServers"], false);
        for dir in project.ancestors() {
            if let Some(local) = dir.to_str().and_then(|p| data["projects"].get(p)) {
                self.servers(path, Scope::Local, &local["mcpServers"], false);
                self.disabled_servers(&local["disabledMcpServers"]);
                self.disabled_servers(&local["disabledMcpjsonServers"]);
            }
            if dir.join(".git").exists() {
                break;
            }
        }
    }

    fn servers(&mut self, path: &Path, scope: Scope, servers: &Value, disabled: bool) {
        for (key, config) in servers.as_object().into_iter().flatten() {
            if !config.is_object() || key.starts_with('$') {
                continue;
            }
            if self.report.servers.len() >= MAX_ENTRIES {
                self.warn("Server limit reached", path);
                break;
            }
            // Only a known transport label leaves this function. No executable,
            // arguments, URLs, environment, headers or expanded values.
            let transport = match config["type"].as_str() {
                Some("sse") => "SSE",
                Some("ws" | "websocket") => "WebSocket",
                Some("http" | "remote" | "streamable-http") => "HTTP",
                Some("local" | "stdio") => "Standard I/O",
                _ if config.get("command").is_some() => "Standard I/O",
                _ if config.get("url").is_some() || config.get("serverUrl").is_some() => "HTTP",
                _ => "Unspecified transport",
            };
            let name = clean(key, 160);
            let disabled = disabled || config["enabled"] == false || config["disabled"] == true;
            let toggle = (self.codex && self.writable && scope == Scope::User && &name == key)
                .then(|| Switch::Server(key.clone()));
            self.report.servers.push(Entry {
                name,
                source: display(path),
                scope,
                detail: transport.into(),
                disabled,
                toggle,
            });
        }
    }

    fn plugins(&mut self, root: &Path, provider: Provider, project: &Path) {
        let dir = root.join("plugins");
        if provider == Provider::Claude {
            let Some(manifest) = self.data(&dir.join("installed_plugins.json")) else {
                return;
            };
            let settings = self.data(&root.join("settings.json")).unwrap_or_default();
            for (name, installs) in manifest["plugins"].as_object().into_iter().flatten() {
                for install in installs.as_array().into_iter().flatten() {
                    if let Some(p) = install["projectPath"].as_str()
                        && !project.starts_with(p)
                    {
                        continue;
                    }
                    if let Some(path) = install["installPath"].as_str().map(Path::new)
                        && path.is_absolute()
                    {
                        self.plugin(path, settings["enabledPlugins"][name] == false);
                    }
                }
            }
        } else {
            for market in self.children(&dir.join("cache")) {
                if !market.is_dir() {
                    continue;
                }
                for pkg in self.children(&market) {
                    if !pkg.is_dir() {
                        continue;
                    }
                    let key = format!(
                        "{}@{}",
                        pkg.file_name().unwrap().to_string_lossy(),
                        market.file_name().unwrap().to_string_lossy()
                    );
                    let latest = self
                        .children(&pkg)
                        .into_iter()
                        .filter(|p| p.is_dir())
                        .max_by_key(|p| semver::Version::parse(p.file_name()?.to_str()?).ok());
                    if let Some(version) = latest {
                        self.plugin(&version, self.plugin_off.contains(&key));
                    }
                }
            }
        }
    }

    fn plugin(&mut self, dir: &Path, disabled: bool) {
        self.skills(&dir.join("skills"), Scope::Plugin, disabled, 0);
        for file in [
            ".mcp.json",
            "mcp_config.json",
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
        ] {
            let path = dir.join(file);
            if let Some(data) = self.data(&path) {
                let map = data
                    .get("mcpServers")
                    .or_else(|| (file == ".mcp.json").then_some(&data));
                if let Some(map) = map {
                    self.servers(&path, Scope::Plugin, map, disabled);
                }
            }
        }
    }
}
