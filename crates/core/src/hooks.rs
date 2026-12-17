//! Claude Code integration: install the hooks, and answer them.
use crate::config::Config;
use crate::cow;
use crate::engine::{slug, CreateReq};
use crate::git;
use crate::ipc::{self, Request};
use crate::registry::{Repo, Worktree};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const EVENTS: [(&str, &str, u64); 3] = [("WorktreeCreate", "create", 900), ("WorktreeRemove", "remove", 300), ("SessionEnd", "session-end", 15)];

pub fn settings_path() -> PathBuf {
    if let Some(p) = std::env::var_os("WTM_CLAUDE_SETTINGS") {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    dir.unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".claude")).join("settings.json")
}

fn ours(h: &Value) -> bool {
    let exe = h["command"].as_str().unwrap_or("").replace('\\', "/").to_lowercase();
    exe.ends_with("/wtm.exe") && h["args"][0] == "hook" && h["args"][1] == "claude"
}

fn read() -> Result<Value> {
    let p = settings_path();
    match std::fs::read_to_string(&p) {
        Ok(s) if s.trim().is_empty() => Ok(json!({})),
        Ok(s) => {
            let v: Value = serde_json::from_str(s.trim_start_matches('\u{feff}')).with_context(|| format!("{} is not valid JSON, so it was left alone", p.display()))?;
            ensure!(v.is_object(), "{} is not a JSON object, so it was left alone", p.display());
            Ok(v)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e).with_context(|| format!("read {}", p.display())),
    }
}

fn write(v: &Value) -> Result<()> {
    let p = settings_path();
    std::fs::create_dir_all(p.parent().unwrap())?;
    if p.exists() {
        std::fs::copy(&p, p.with_extension("json.wtm-backup"))?;
    }
    crate::config::write_atomic(&p, (serde_json::to_string_pretty(v)? + "\n").as_bytes())
}

/// Keeps MSBuild from leaving processes behind that hold files in a worktree, without a file in the repo.
const NODE_REUSE: &str = "MSBUILDDISABLENODEREUSE";

/// Exists if wtm added NODE_REUSE, so uninstall doesn't take away a value the user set.
fn env_note() -> PathBuf {
    crate::config::home().join("claude-env-added")
}

/// Take wtm's own entries out, leaving everyone else's.
fn strip(v: &mut Value) {
    if env_note().exists() && v["env"][NODE_REUSE] == "1" {
        let env = v["env"].as_object_mut().unwrap();
        env.shift_remove(NODE_REUSE);
        if env.is_empty() {
            v.as_object_mut().unwrap().shift_remove("env");
        }
    }
    let Some(hooks) = v.get_mut("hooks").and_then(Value::as_object_mut) else { return };
    for (ev, _, _) in EVENTS {
        let Some(groups) = hooks.get_mut(ev).and_then(Value::as_array_mut) else { continue };
        let had = groups.len();
        groups.retain_mut(|g| match g.get_mut("hooks").and_then(Value::as_array_mut) {
            Some(h) => {
                let n = h.len();
                h.retain(|x| !ours(x));
                n == h.len() || !h.is_empty()
            }
            None => true,
        });
        if groups.is_empty() && had > 0 {
            hooks.shift_remove(ev);
        }
    }
    if hooks.is_empty() {
        v.as_object_mut().unwrap().shift_remove("hooks");
    }
}

/// Uses the exec form (`args`), so no shell ever sees the Windows paths.
pub fn install(exe: &Path) -> Result<()> {
    let mut v = read()?;
    strip(&mut v);
    for ev in ["WorktreeCreate", "WorktreeRemove"] {
        ensure!(v["hooks"][ev].as_array().is_none_or(|a| a.is_empty()),
            "{} already has a {ev} hook from something else; Claude Code can only use one", settings_path().display());
    }
    let hooks = v.as_object_mut().unwrap().entry("hooks").or_insert(json!({}));
    let hooks = hooks.as_object_mut().context("'hooks' in the Claude settings is not an object")?;
    for (ev, arg, timeout) in EVENTS {
        let groups = hooks.entry(ev).or_insert(json!([])).as_array_mut().with_context(|| format!("hooks.{ev} is not a list"))?;
        groups.push(json!({ "hooks": [{ "type": "command", "command": exe, "args": ["hook", "claude", arg], "timeout": timeout }] }));
    }
    let env = v.as_object_mut().unwrap().entry("env").or_insert(json!({}));
    let env = env.as_object_mut().context("'env' in the Claude settings is not an object")?;
    if !env.contains_key(NODE_REUSE) {
        env.insert(NODE_REUSE.into(), json!("1"));
        std::fs::create_dir_all(crate::config::home())?;
        std::fs::write(env_note(), "")?;
    }
    write(&v)
}

pub fn uninstall() -> Result<()> {
    if !settings_path().exists() {
        return Ok(());
    }
    let before = read()?;
    let mut v = before.clone();
    strip(&mut v);
    if v != before {
        write(&v)?;
    }
    let _ = std::fs::remove_file(env_note());
    Ok(())
}

pub fn installed() -> bool {
    read().is_ok_and(|v| EVENTS.iter().all(|(ev, _, _)| {
        v["hooks"][ev].as_array().is_some_and(|g| g.iter().any(|g| g["hooks"].as_array().is_some_and(|h| h.iter().any(ours))))
    }))
}

/// Answer one hook call. The result goes to stdout, where Claude Code reads the worktree path.
pub fn handle(event: &str, input: &str) -> Result<Option<String>> {
    let v: Value = serde_json::from_str(input).context("the hook input is not JSON")?;
    let s = |k: &str| v[k].as_str().map(String::from);
    let session = s("session_id");
    match event {
        "create" => {
            let cwd = PathBuf::from(s("cwd").context("no cwd in the hook input")?);
            let name = slug(&s("name").context("no name in the hook input")?)?;
            // A repo wtm doesn't manage, or a wtm that isn't set up, must not break Claude.
            let repo: Option<Repo> = ipc::call(&Request::RepoFor { path: cwd.clone() }).unwrap_or_else(|e| {
                eprintln!("wtm: {e:#}; using a plain git worktree");
                None
            });
            let Some(repo) = repo else { return plain_create(&cwd, &name).map(Some) };
            let w: Worktree = ipc::call(&Request::Create(CreateReq {
                repo: repo.id, branch: Some(format!("worktree-{name}")), name, creator: "claude".into(), session, reuse: true, base: None,
            }))?;
            Ok(Some(w.path.to_string_lossy().into_owned()))
        }
        "remove" => {
            let p = PathBuf::from(s("worktree_path").context("no worktree_path in the hook input")?);
            let known: Option<Worktree> = ipc::call(&Request::WorktreeFor { path: p.clone() }).unwrap_or(None);
            match known {
                Some(w) => {
                    // Claude Code asks for this as its session ends. Unless the setting says so,
                    // keep the worktree: it is only marked as no longer used by a session.
                    let c: Config = ipc::call(&Request::GetConfig)?;
                    if !c.remove_after_session {
                        ipc::call::<Value>(&Request::SessionEnd { session: None, worktree: Some(w.id) })?;
                        eprintln!("wtm: kept {} (remove_after_session is off)", w.path.display());
                        return Ok(None);
                    }
                    // Claude may still stand in the folder. Then it can't go yet, but marking the
                    // session as ended lets the next GC run collect it.
                    let r: Result<Value> = ipc::call(&Request::Remove { id: w.id, pid: Some(std::process::id()), why: "Claude removed it".into() });
                    if r.is_err() {
                        let _ = ipc::call::<Value>(&Request::SessionEnd { session: None, worktree: Some(w.id) });
                    }
                    r.map(|_| None)
                }
                None => plain_remove(&p).map(|_| None),
            }
        }
        "session-end" => {
            // These two keep the conversation going; its worktree is still needed.
            if !matches!(v["reason"].as_str(), Some("clear") | Some("resume")) {
                let cwd = s("cwd").map(PathBuf::from);
                let here: Option<Worktree> = cwd.and_then(|p| ipc::call(&Request::WorktreeFor { path: p }).ok().flatten());
                // Only a worktree Claude made: someone may have started Claude in their own.
                let here = here.filter(|w| w.creator == "claude").map(|w| w.id);
                ipc::call::<Value>(&Request::SessionEnd { session, worktree: here })?;
            }
            Ok(None)
        }
        _ => bail!("unknown hook '{event}'"),
    }
}

/// What Claude Code does by itself when no hook is set.
fn plain_create(cwd: &Path, name: &str) -> Result<String> {
    let top = git::worktrees(cwd).context("not a git repo")?.remove(0).path;
    let dir = top.join(".claude").join("worktrees").join(name);
    if dir.join(".git").exists() {
        return Ok(dir.to_string_lossy().into_owned());
    }
    let base = git::rev(&top, "refs/remotes/origin/HEAD").or_else(|_| git::rev(&top, "HEAD"))?;
    let branch = format!("worktree-{name}");
    let d = dir.to_string_lossy().into_owned();
    if git::ok(&top, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]) {
        git::run(&top, &["worktree", "add", "--quiet", &d, &branch])?;
    } else {
        git::run(&top, &["worktree", "add", "--quiet", "--no-track", "-b", &branch, &d, &base])?;
    }
    Ok(d)
}

fn plain_remove(p: &Path) -> Result<()> {
    if !p.exists() {
        return Ok(());
    }
    let top = git::worktrees(p).context("not a git worktree")?.remove(0).path;
    ensure!(cow::is_inside(p, &top.join(".claude").join("worktrees")), "{} is not a worktree Claude made, so it was left alone", p.display());
    let name = p.file_name().unwrap().to_string_lossy();
    git::run(&top, &["worktree", "remove", "--force", &p.to_string_lossy()])?;
    // -d refuses to delete commits that aren't merged.
    git::ok(&top, &["branch", "-d", &format!("worktree-{name}")]);
    Ok(())
}
