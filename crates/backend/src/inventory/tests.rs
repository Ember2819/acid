use super::*;
use std::os::unix::fs::symlink;

struct Fixture {
    _tmp: tempfile::TempDir,
    roots: Roots,
    ctx: ContextInfo,
}
impl Fixture {
    fn new(provider: Provider) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_owned();
        let directory = home.join("work/project/sub");
        fs::create_dir_all(&directory).unwrap();
        fs::write(home.join("work/project/.git"), "gitdir: ../linked").unwrap();
        let roots = Roots {
            provider: home.join(format!(".{}", provider.command())),
            claude: home.join(".claude"),
            home,
            opencode_file: None,
        };
        Self {
            _tmp: tmp,
            roots,
            ctx: ContextInfo {
                provider,
                directory,
                joined: false,
                strict_mcp: false,
            },
        }
    }
    fn put(&self, file: &str, text: &str) -> PathBuf {
        let path = self.roots.home.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
    fn report(&self) -> Report {
        scan(&self.ctx, &self.roots)
    }
}

#[test]
fn symlinked_skills_are_unique_and_scoped_to_the_checkout() {
    let t = Fixture::new(Provider::Codex);
    let path = t.put(
        ".codex/skills/first/SKILL.md",
        "---\r\nname: 'example'\r\ndescription: >-\r\n  first line\r\n  second line\r\n---\r\nPrivate body",
    );
    let shared = t.roots.home.join(".agents/skills");
    fs::create_dir_all(&shared).unwrap();
    symlink(path.parent().unwrap(), shared.join("alias")).unwrap();
    symlink(&shared, shared.join("loop")).unwrap();
    t.put(
        "work/project/.agents/skills/notes/SKILL.md",
        "---\nname: notes\ndescription: Sample\n---",
    );
    t.put("work/.agents/skills/outside/SKILL.md", "nothing");
    t.put(".codex/skills/.system/cli/SKILL.md", "system");
    t.put(
        ".codex/plugins/cache/store/tools/1.2.0/skills/no/SKILL.md",
        "old",
    );
    t.put(
        ".codex/plugins/cache/store/tools/1.10.0/skills/latest/SKILL.md",
        "new",
    );
    t.put(
        ".codex/config.toml",
        &format!(
            "[[skills.config]]\npath = '{}'\nenabled=false\n",
            path.display()
        ),
    );
    let r = t.report();
    let names: Vec<_> = r
        .skills
        .iter()
        .map(|s| (s.name.as_str(), s.scope))
        .collect();
    assert_eq!(
        names,
        vec![
            ("cli", Scope::System),
            ("example", Scope::User),
            ("latest", Scope::Plugin),
            ("notes", Scope::Project)
        ]
    );
    assert_eq!(r.skills[1].detail, "first line second line");
    assert!(r.skills[1].disabled && r.skills[1].toggle.is_some());
    assert!(r.skills[3].toggle.is_none());
    assert!(!serde_json::to_string(&r).unwrap().contains("Private body"));
}

#[test]
fn mcp_only_exports_metadata_and_preserves_other_settings() {
    let mut t = Fixture::new(Provider::Codex);
    let config = t.put(
        ".codex/config.toml",
        r#"# user comment
model = "test"
[mcp_servers."has.dots"]
enabled=false  # on this host
command="/private/secret"
args=["secret"]
env = { PASSWORD="secret" }
[mcp_servers.remote]
url="https://secret@example.invalid/s?token=secret"
http_headers={Authorization="secret"}
"#,
    );
    t.put(
        "work/project/.codex/config.toml",
        "[mcp_servers.from_repo]\ncommand='secret'\n",
    );
    t.ctx.joined = true;
    let r = t.report();
    assert_eq!(r.servers.len(), 4);
    assert_eq!(r.servers[0].scope, Scope::Session);
    assert_eq!(r.servers[1].scope, Scope::Project);
    assert!(r.servers[1].toggle.is_none());
    assert_eq!(r.servers[2].detail, "Standard I/O");
    assert_eq!(r.servers[3].detail, "HTTP");
    assert!(!serde_json::to_string(&r).unwrap().contains("secret"));
    let switch = r.servers[2].toggle.as_ref().unwrap();
    codex::set(&config, switch, true, r.revision).unwrap();
    assert!(!t.report().servers[2].disabled);
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("enabled=true  # on this host"));
    assert!(text.contains("# user comment") && text.contains("PASSWORD=\"secret\""));
    assert!(codex::set(&config, switch, false, r.revision).is_err());
    assert_eq!(fs::read_to_string(config).unwrap(), text);
}

#[test]
fn codex_skill_toggle_keeps_the_original_file() {
    let t = Fixture::new(Provider::Codex);
    let path = t.put(".agents/skills/demo/SKILL.md", "unchanged");
    let config = t.roots.provider.join("config.toml");
    for enabled in [false, true, false] {
        let r = t.report();
        let toggle = r.skills[0].toggle.as_ref().unwrap();
        codex::set(&config, toggle, enabled, r.revision).unwrap();
        assert_eq!(t.report().skills[0].disabled, !enabled);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "unchanged");
    assert_eq!(
        fs::read_to_string(config)
            .unwrap()
            .matches("[[skills.config]]")
            .count(),
        1
    );
}

#[test]
fn claude_project_specific_servers_and_disabled_entries() {
    let mut t = Fixture::new(Provider::Claude);
    t.put(
        ".claude.json",
        &serde_json::json!({
            "mcpServers":{"user":{"command":"private"}},
            "projects":{
                t.ctx.directory.parent().unwrap().to_str().unwrap():{
                    "mcpServers":{"local":{"type":"sse","url":"private"}},
                    "disabledMcpServers":["user"]
                },
                "/another":{"mcpServers":{"wrong":{"command":"private"}}}
            }
        })
        .to_string(),
    );
    t.put(
        "work/project/.mcp.json",
        r#"{"mcpServers":{"repo":{"type":"http","url":"private"}}}"#,
    );
    t.put(".claude/skills/one/SKILL.md", "---\nname: claude-only\n---");
    let r = t.report();
    assert_eq!(r.skills[0].name, "claude-only");
    assert_eq!(r.servers.len(), 3);
    assert_eq!(r.servers[0].scope, Scope::Local);
    assert_eq!(r.servers[0].detail, "SSE");
    assert!(r.servers[2].disabled);
    assert!(!serde_json::to_string(&r).unwrap().contains("private"));
    t.ctx.joined = true;
    t.ctx.strict_mcp = true;
    let r = t.report();
    assert_eq!(r.servers.iter().filter(|e| !e.disabled).count(), 1);
}

#[test]
fn opencode_lists_nested_servers_without_global_options() {
    let t = Fixture::new(Provider::OpenCode);
    t.put(
        ".opencode/opencode.json",
        r#"{"mcp":{"timeout":{"startup":1},"servers":{"docs":{"type":"remote","url":"private"}}}}"#,
    );
    let r = t.report();
    assert_eq!(r.servers.len(), 1);
    assert_eq!(r.servers[0].name, "docs");
    assert_eq!(r.servers[0].detail, "HTTP");
}

#[test]
fn json_configs_cover_other_providers_and_bad_files_are_isolated() {
    for (provider, path, config) in [
        (
            Provider::OpenCode,
            ".opencode/opencode.jsonc",
            "{ // config\n \"mcp\":{\"demo\":{\"type\":\"local\",\"enabled\":false,},},}",
        ),
        (
            Provider::Copilot,
            "work/project/.github/mcp.json",
            r#"{"demo":{"command":"tool","disabled":true}}"#,
        ),
        (
            Provider::Pi,
            ".pi/mcp.json",
            r#"{"mcpServers":{"demo":{"disabled":true}}}"#,
        ),
        (
            Provider::Antigravity,
            "work/project/.agents/mcp_config.json",
            r#"{"mcpServers":{"demo":{"disabled":true}}}"#,
        ),
    ] {
        let t = Fixture::new(provider);
        t.put(path, config);
        t.put(".agents/skills/check/SKILL.md", "---\nname: test\n---");
        let r = t.report();
        assert_eq!(r.skills.len(), 1);
        assert_eq!(r.servers.len(), 1, "{provider:?} {:?}", r.warnings);
        assert!(r.servers[0].disabled);
        assert!(r.servers[0].toggle.is_none());
        t.put(path, "[not valid secret");
        let bad = t.report();
        assert!(!bad.warnings.is_empty());
        assert!(!bad.warnings[0].contains("secret"));
        assert_eq!(bad.skills.len(), 1);
    }
}
