//! "Install MCP" in the settings menu: registers this copy of Stepper
//! (`stepper --mcp`) with the AI agents found on the computer.
//!
//! Claude Code and Codex are set up through their own command-line tools.
//! Claude Desktop and Cursor have none for this, so their JSON settings are
//! edited: everything else in the file is kept, a backup is left beside it,
//! and a file that is not valid JSON is never touched.

use super::json::J;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use stepper_gltf::json::{Value, parse};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    Cursor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The agent is not on this computer.
    Absent,
    NotInstalled,
    /// Set up, but for another copy of Stepper.
    OtherCopy,
    Installed,
}

impl Agent {
    pub const ALL: [Agent; 4] = [
        Agent::ClaudeCode,
        Agent::ClaudeDesktop,
        Agent::Codex,
        Agent::Cursor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::ClaudeDesktop => "Claude Desktop",
            Agent::Codex => "Codex",
            Agent::Cursor => "Cursor",
        }
    }

    /// The settings file that lists the agent's MCP servers.
    fn config(self) -> Option<PathBuf> {
        let dir = |var: &str| std::env::var_os(var).map(PathBuf::from);
        Some(match self {
            Agent::ClaudeCode => dir("CLAUDE_CONFIG_DIR").or_else(home)?.join(".claude.json"),
            Agent::ClaudeDesktop if cfg!(windows) => {
                dir("APPDATA")?.join("Claude/claude_desktop_config.json")
            }
            Agent::ClaudeDesktop => {
                home()?.join("Library/Application Support/Claude/claude_desktop_config.json")
            }
            Agent::Codex => dir("CODEX_HOME")
                .or_else(|| Some(home()?.join(".codex")))?
                .join("config.toml"),
            Agent::Cursor => home()?.join(".cursor/mcp.json"),
        })
    }

    /// The agent's command-line tool, when it is what installs servers.
    fn tool(self) -> Option<PathBuf> {
        match self {
            Agent::ClaudeCode => find_tool("claude"),
            Agent::Codex => find_tool("codex"),
            _ => None,
        }
    }

    pub fn status(self) -> Status {
        let Some(config) = self.config() else {
            return Status::Absent;
        };
        let present = match self {
            Agent::ClaudeCode | Agent::Codex => self.tool().is_some(),
            _ => config.parent().is_some_and(Path::is_dir),
        };
        if !present {
            return Status::Absent;
        }
        let text = std::fs::read_to_string(&config).unwrap_or_default();
        let exe = std::env::current_exe().unwrap_or_default();
        let exe = exe.to_string_lossy();
        if self == Agent::Codex {
            return if !text.contains("[mcp_servers.stepper]") {
                Status::NotInstalled
            } else if text.contains(&*exe) || text.contains(&escaped(&exe)) {
                Status::Installed
            } else {
                Status::OtherCopy
            };
        }
        json_status(&text, &exe)
    }

    /// Register this copy of Stepper. Takes up to a few seconds.
    fn install(self) -> Result<(), String> {
        let exe = this_copy()?;
        let config = self.config().ok_or("no home folder")?;
        match self {
            Agent::ClaudeCode => {
                let tool = self.tool().ok_or("its claude command was not found")?;
                // `add` refuses a name that exists; there may be none to remove.
                let _ = run(&tool, &["mcp", "remove", "--scope", "user", "stepper"]);
                run(
                    &tool,
                    &["mcp", "add", "--scope", "user", "stepper", "--", &exe, "--mcp"],
                )
            }
            Agent::Codex => {
                let tool = self.tool().ok_or("its codex command was not found")?;
                run(&tool, &["mcp", "add", "stepper", "--", &exe, "--mcp"])
            }
            Agent::ClaudeDesktop | Agent::Cursor => edit_config(&config, &exe),
        }
    }
}

/// Finished installs, for the window to pick up.
static DONE: Mutex<Vec<(Agent, Result<(), String>)>> = Mutex::new(Vec::new());

/// Install in the background; `done` is called once the result is waiting.
pub fn start(agent: Agent, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let r = agent.install();
        DONE.lock().unwrap().push((agent, r));
        done();
    });
}

pub fn take_done() -> Vec<(Agent, Result<(), String>)> {
    std::mem::take(&mut *DONE.lock().unwrap())
}

/// Settings for any other agent, to paste.
pub fn settings_json() -> Result<String, String> {
    with_server("", &this_copy()?)
}

/// The path agents should start: this executable, where it will stay.
fn this_copy() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe
        .to_str()
        .ok_or("Stepper's own path is not valid text")?
        .to_string();
    // Run from the disk image or a quarantined download, the path is gone
    // after a restart.
    if cfg!(target_os = "macos")
        && (exe.starts_with("/Volumes/") || exe.contains("/AppTranslocation/"))
    {
        return Err("move Stepper to Applications and open it from there first".into());
    }
    Ok(exe)
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// An app opened from the Finder gets a bare PATH, so look in the usual
/// install folders too.
fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(h) = home() {
        for d in [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin"] {
            dirs.push(h.join(d));
        }
        if let Ok(versions) = std::fs::read_dir(h.join(".nvm/versions/node")) {
            dirs.extend(versions.flatten().map(|v| v.path().join("bin")));
        }
    }
    if cfg!(windows) {
        dirs.extend(std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("npm")));
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    let ext: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    dirs.iter()
        .filter(|d| d.is_absolute())
        .flat_map(|d| ext.iter().map(move |e| d.join(format!("{name}{e}"))))
        .find(|p| p.is_file())
}

fn run(tool: &Path, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(tool);
    cmd.args(args).stdin(Stdio::null());
    // A tool installed by npm is a script that needs the `node` beside it.
    let mut path: Vec<PathBuf> = tool.parent().map(Path::to_path_buf).into_iter().collect();
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    if !cfg!(windows) {
        path.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    if let Ok(p) = std::env::join_paths(path) {
        cmd.env("PATH", p);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("{}: {e}", tool.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err.lines().map(str::trim).find(|l| !l.is_empty());
    Err(line.unwrap_or("its command failed").to_string())
}

// ------------------------------------------------------------ JSON settings

/// `s` as the inside of a JSON string.
fn escaped(s: &str) -> String {
    let q = J::from(s).to_string();
    q[1..q.len() - 1].to_string()
}

fn json_status(text: &str, exe: &str) -> Status {
    let command = parse(text.trim_start_matches('\u{feff}')).ok().map(|v| {
        let server = v.get("mcpServers").get("stepper");
        (!server.is_null()).then(|| server.get("command").as_str().map(|s| s.into_owned()))
    });
    match command.flatten() {
        None => Status::NotInstalled,
        Some(c) if c.as_deref() == Some(exe) => Status::Installed,
        Some(_) => Status::OtherCopy,
    }
}

fn edit_config(path: &Path, exe: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    // Through a link (settings kept in a dotfiles folder) to the real file.
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let old = match std::fs::read_to_string(&real) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(fail(e)),
    };
    let new = with_server(old.as_deref().unwrap_or(""), exe)
        .map_err(|e| format!("{} was left alone: {e}", path.display()))?;
    let beside = |suffix: &str| {
        let mut p = real.clone().into_os_string();
        p.push(suffix);
        PathBuf::from(p)
    };
    if old.is_some() {
        std::fs::copy(&real, beside(".stepper-backup")).map_err(fail)?;
    }
    // Whole or not at all: write beside it, then swap in.
    let tmp = beside(".stepper-tmp");
    std::fs::write(&tmp, new).map_err(fail)?;
    if let Ok(m) = std::fs::metadata(&real) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    std::fs::rename(&tmp, &real).map_err(fail)
}

/// Settings `text` (may be empty) with Stepper among its `mcpServers`.
/// Everything else keeps its value and order.
fn with_server(text: &str, exe: &str) -> Result<String, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut root = if text.trim().is_empty() {
        Value::Obj(Vec::new())
    } else {
        parse(text).map_err(|e| e.replace("glTF JSON", "not valid JSON"))?
    };
    let exe = escaped(exe);
    let servers = member(&mut root, "mcpServers")?;
    let server = member(servers, "stepper")?;
    set(server, "command", Value::Str(&exe, true));
    set(server, "args", Value::Arr(vec![Value::Str("--mcp", false)]));
    let mut out = String::new();
    pretty(&root, 0, &mut out);
    out.push('\n');
    Ok(out)
}

/// The object member `key` of `v`, added empty if missing.
fn member<'m, 'a>(v: &'m mut Value<'a>, key: &'static str) -> Result<&'m mut Value<'a>, String> {
    let Value::Obj(m) = v else {
        return Err(format!("no room for {key}: its parent is not an object"));
    };
    let i = m.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
        m.push((key, Value::Obj(Vec::new())));
        m.len() - 1
    });
    match &m[i].1 {
        Value::Obj(_) => Ok(&mut m[i].1),
        _ => Err(format!("{key} is not an object")),
    }
}

fn set<'a>(v: &mut Value<'a>, key: &'static str, to: Value<'a>) {
    if let Value::Obj(m) = v {
        match m.iter_mut().find(|(k, _)| *k == key) {
            Some((_, x)) => *x = to,
            None => m.push((key, to)),
        }
    }
}

/// Two-space indented JSON, as these agents write it. Keys, strings and
/// numbers are written exactly as they were read.
fn pretty(v: &Value, depth: usize, out: &mut String) {
    let line = |out: &mut String, d: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(d));
    };
    match v {
        Value::Obj(m) if !m.is_empty() => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                out.push_str(&format!("\"{k}\": "));
                pretty(x, depth + 1, out);
            }
            line(out, depth);
            out.push('}');
        }
        Value::Arr(a) if !a.is_empty() => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                pretty(x, depth + 1, out);
            }
            line(out, depth);
            out.push(']');
        }
        _ => out.push_str(&super::json::echo(v).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_stepper_and_keeps_the_rest() {
        let old = r#"{"b": 1.50, "mcpServers": {"other": {"command": "x\u00e9", "args": []}}, "a": [true, null]}"#;
        let new = with_server(old, r"C:\Apps\Stepper.exe").unwrap();
        assert_eq!(
            new,
            r#"{
  "b": 1.50,
  "mcpServers": {
    "other": {
      "command": "x\u00e9",
      "args": []
    },
    "stepper": {
      "command": "C:\\Apps\\Stepper.exe",
      "args": [
        "--mcp"
      ]
    }
  },
  "a": [
    true,
    null
  ]
}
"#
        );
        assert_eq!(json_status(old, "x"), Status::NotInstalled);
        assert_eq!(json_status(&new, r"C:\Apps\Stepper.exe"), Status::Installed);
        assert_eq!(json_status(&new, "/elsewhere"), Status::OtherCopy);
        // Again, for another copy: one entry, its own extras kept.
        let old = r#"{"mcpServers":{"stepper":{"command":"old","env":{"K":"v"}}}}"#;
        let new = with_server(old, "/new").unwrap();
        assert_eq!(new.matches("\"stepper\"").count(), 1);
        assert!(new.contains(r#""K": "v""#) && !new.contains("old"));
        assert_eq!(with_server(&new, "/new").unwrap(), new);
    }

    #[test]
    fn refuses_what_it_cannot_keep() {
        assert!(with_server("{ // comment\n}", "/s").is_err());
        assert!(with_server("[]", "/s").is_err());
        assert!(with_server(r#"{"mcpServers": []}"#, "/s").is_err());
        assert!(with_server("", "/s").unwrap().contains("--mcp"));
    }

    #[test]
    fn edits_a_file_and_leaves_a_backup() {
        let dir = std::env::temp_dir().join(format!("stepper-install-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("mcp.json");
        std::fs::write(&f, r#"{"keep":1}"#).unwrap();
        edit_config(&f, "/s").unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("\"keep\": 1") && text.contains("\"/s\""));
        let backup = std::fs::read_to_string(dir.join("mcp.json.stepper-backup")).unwrap();
        assert_eq!(backup, r#"{"keep":1}"#);
        std::fs::write(&f, "broken {").unwrap();
        assert!(edit_config(&f, "/s").is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "broken {");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Installs for every agent found. Changes real settings: run it only
    /// with HOME (and CODEX_HOME, CLAUDE_CONFIG_DIR) in a scratch folder.
    #[test]
    #[ignore]
    fn installs_everywhere_in_a_scratch_home() {
        assert!(std::env::var_os("STEPPER_SCRATCH_HOME").is_some());
        for a in Agent::ALL {
            let before = a.status();
            if before != Status::Absent {
                a.install().unwrap_or_else(|e| panic!("{}: {e}", a.name()));
                assert_eq!(a.status(), Status::Installed, "{}", a.name());
                a.install().unwrap();
            }
            println!("{}: {before:?} -> {:?}", a.name(), a.status());
        }
    }
}
