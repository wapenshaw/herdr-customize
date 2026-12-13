//! herdr-core's config.toml. The core reads it each time it needs a setting
//! and treats a broken file as no file, so every value is checked here as the
//! core checks it before it is written.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, value};

use crate::{fsutil, proc};

/// What a setting holds, and so how it is checked and written.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Shell,
    /// A number above zero, or from zero when the flag is set.
    Number(bool),
    Toggle,
    DetachKey,
    Size,
}

struct Setting {
    key: &'static str,
    title: &'static str,
    about: &'static str,
    /// What to type, with an example.
    hint: &'static str,
    default: &'static str,
    kind: Kind,
}

/// The core's settings, less `socket`: moving it leaves every client looking
/// for the core in the old place.
const SETTINGS: [Setting; 10] = [
    Setting {
        key: "shell",
        title: "Shell",
        about: "The program new terminals start when none is given. Running terminals keep theirs.",
        hint: r"A full path, or a name on PATH: C:\Program Files\Git\bin\bash.exe, /opt/homebrew/bin/fish, nu.",
        default: "this machine's shell",
        kind: Kind::Shell,
    },
    Setting {
        key: "history_mb",
        title: "Scrollback",
        about: "Megabytes of history each live terminal keeps.",
        hint: "Megabytes, like 20 for long builds. 0 keeps none.",
        default: "5",
        kind: Kind::Number(true),
    },
    Setting {
        key: "notes",
        title: "Agent notes",
        about: "Notes to parent agents, and <hc> tags on messages between agents. Off, hc types nothing on its own.",
        hint: "",
        default: "on",
        kind: Kind::Toggle,
    },
    Setting {
        key: "notes_quiet",
        title: "Note delay",
        about: "Seconds without a person typing before a note goes in.",
        hint: "Seconds, like 10 if notes land while you type. 0 sends them at once.",
        default: "3",
        kind: Kind::Number(true),
    },
    Setting {
        key: "draft_wait",
        title: "Draft wait",
        about: "Seconds an unfinished draft holds sends and notes after the last key.",
        hint: "Seconds, like 60. 0 keeps only the quiet pause.",
        default: "60",
        kind: Kind::Number(true),
    },
    Setting {
        key: "restore_screen",
        title: "Restore screen",
        about: "After a reboot, crash or core stop, show a kept terminal's last screen above what replaces it: its program, when it can resume, or a new shell. Applies at the next recovery.",
        hint: "",
        default: "off",
        kind: Kind::Toggle,
    },
    Setting {
        key: "wait_timeout",
        title: "Wait check-in",
        about: "Seconds an hc wait runs before it checks in.",
        hint: "Seconds above zero, like 600 for agents on long tasks.",
        default: "180",
        kind: Kind::Number(false),
    },
    Setting {
        key: "machine_timeout",
        title: "Machine timeout",
        about: "Seconds another machine gets to answer before its line is dialed again.",
        hint: "Seconds above zero, like 60 over a slow or far link.",
        default: "30",
        kind: Kind::Number(false),
    },
    Setting {
        key: "detach_key",
        title: "Detach key",
        about: "The ctrl chord that leaves hc attach.",
        hint: r"ctrl+ and a letter or one of @ [ \ ] ^ _, like ctrl+] or ctrl+q.",
        default: "ctrl+\\",
        kind: Kind::DetachKey,
    },
    Setting {
        key: "headless",
        title: "Unwatched size",
        about: "COLSxROWS of a terminal nobody is looking at.",
        hint: "Columns x rows, like 160x50. Agents running unwatched see this size.",
        default: "200x120",
        kind: Kind::Size,
    },
];

/// The file, where the core looks for it: XDG_CONFIG_HOME, else %APPDATA% on
/// Windows and ~/.config elsewhere, macOS included.
pub fn path() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = var("XDG_CONFIG_HOME").unwrap_or_else(|| {
        if cfg!(windows) {
            var("APPDATA").unwrap_or_else(|| var("USERPROFILE").unwrap_or_else(|| r"C:\".into()).join(r"AppData\Roaming"))
        } else {
            var("HOME").unwrap_or_else(|| "/".into()).join(".config")
        }
    });
    base.join("herdr-core").join("config.toml")
}

/// Where the settings of machine (this computer when None) are, as shown.
fn shown_path(machine: Option<&str>) -> String {
    machine.map_or_else(|| path().display().to_string(), |m| format!("{m}: ~/{REMOTE_PATH}"))
}

/// The file's text, or None when there is no file.
fn read_text(machine: Option<&str>) -> Result<Option<String>> {
    let Some(machine) = machine else {
        let path = path();
        return match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        };
    };
    remote_read(machine, REMOTE_PATH)
}

fn parse_doc(text: Option<&str>, shown: &str) -> Result<DocumentMut> {
    text.map_or_else(|| Ok(DocumentMut::new()), |t| t.parse().with_context(|| format!("{shown} is not valid TOML, so the core uses its defaults")))
}

/// A value as the screen shows and sends it: a shell as its JSON list.
fn text(item: &Item) -> Option<String> {
    let v = item.as_value()?;
    Some(match v {
        toml_edit::Value::String(s) => s.value().clone(),
        toml_edit::Value::Array(a) => serde_json::to_string(&a.iter().map(|x| x.as_str().unwrap_or_default()).collect::<Vec<_>>()).ok()?,
        other => other.to_string().trim().to_string(),
    })
}

/// Every setting with its value in the file's contents, why the file cannot
/// be read, if it cannot, the shells to offer and the machines hc reaches.
fn view(contents: Result<Option<String>>, shown: &str, machine: Option<&str>, shells: Vec<(String, Vec<String>)>, machines: &[Value]) -> Value {
    let (doc, error) = match contents.and_then(|c| parse_doc(c.as_deref(), shown)) {
        Ok(doc) => (doc, None),
        Err(e) => (DocumentMut::new(), Some(format!("{e:#}"))),
    };
    let settings: Vec<Value> =
        SETTINGS.iter().map(|s| json!({ "key": s.key, "title": s.title, "about": s.about, "hint": s.hint, "default": s.default, "value": doc.get(s.key).and_then(text) })).collect();
    let shells: Vec<Value> = shells.into_iter().map(|(name, argv)| json!({ "name": name, "argv": argv })).collect();
    json!({ "path": shown, "machine": machine, "machines": machines, "error": error, "settings": settings, "shells": shells })
}

/// The settings of machine (this computer when None), read here.
pub fn describe(machine: Option<&str>) -> Value {
    let shells = match machine {
        None => shells(),
        Some(m) => {
            let listed = remote_read(m, "/etc/shells").ok().flatten().unwrap_or_default();
            listed_shells(&listed, remote_read(m, MAC_MARKER).is_ok_and(|t| t.is_some()), |_| true)
        }
    };
    view(read_text(machine), &shown_path(machine), machine, shells, &machines())
}

/// Where the file at path in a WSL distro, or machine's, is, as shown.
fn guest_shown(path: &str, machine: Option<&str>) -> String {
    machine.map_or_else(|| path.to_string(), |m| shown_path(Some(m)))
}

/// The settings of a core in a WSL distro, or of machine as its hc reaches
/// it. Only the app reaches either, so the screen reads the file, the shells
/// listed, `hc machine ls` and the core's own binary there and hands them over.
pub fn describe_guest(contents: Result<Option<String>>, path: &str, machine: Option<&str>, listed: &str, mac: bool, machines: &Value, hc: Option<&str>) -> Value {
    view(contents, &guest_shown(path, machine), machine, listed_shells(listed, mac, |_| true), &machine_list(machines, hc))
}

/// Checks text as the core would read it, and returns it as TOML.
fn parse(s: &Setting, text: &str) -> Result<Item> {
    let text = text.trim();
    let number = |zero_ok: bool| -> Result<Item> {
        let n: f64 = text.parse().ok().filter(|n: &f64| n.is_finite()).with_context(|| format!("{} must be a number", s.title))?;
        if n < 0.0 || (n == 0.0 && !zero_ok) {
            bail!("{} must be {}", s.title, if zero_ok { "zero or more" } else { "more than zero" });
        }
        if matches!(s.key, "notes_quiet" | "draft_wait") && std::time::Duration::try_from_secs_f64(n).is_err() {
            bail!("{} is too large", s.title);
        }
        Ok(if n.fract() == 0.0 && n < 1e15 { value(n as i64) } else { value(n) })
    };
    Ok(match s.kind {
        Kind::Shell => {
            let argv: Vec<String> = serde_json::from_str(text).context("the shell must be a list of strings")?;
            if argv.first().is_none_or(|exe| exe.trim().is_empty()) {
                bail!("the shell needs a program");
            }
            value(argv.into_iter().collect::<Array>())
        }
        Kind::Number(zero_ok) => number(zero_ok)?,
        Kind::Toggle => match text {
            "true" | "on" => value(true),
            "false" | "off" => value(false),
            _ => bail!("{} is on or off", s.title),
        },
        Kind::DetachKey => {
            let mut key = text.strip_prefix("ctrl+").unwrap_or_default().chars();
            let ok = matches!((key.next(), key.next()), (Some(c), None) if c.is_ascii_alphabetic() || "@[\\]^_".contains(c));
            if !ok {
                bail!("the detach key is ctrl+ and a letter or one of @ [ \\ ] ^ _, like ctrl+]");
            }
            value(text.to_ascii_lowercase())
        }
        Kind::Size => {
            let ok = text.split_once('x').and_then(|(c, r)| Some((c.trim().parse::<u16>().ok()?, r.trim().parse::<u16>().ok()?))).is_some_and(|(c, r)| c > 0 && r > 0);
            if !ok {
                bail!("the size is COLSxROWS, like 200x120");
            }
            value(text.replace(' ', ""))
        }
    })
}

/// old with key set to text, or back to the core's default when text is
/// None; shown names the file in errors.
pub fn apply(old: Option<&str>, shown: &str, key: &str, text: Option<&str>) -> Result<String> {
    let s = SETTINGS.iter().find(|s| s.key == key).with_context(|| format!("no core setting {key:?}"))?;
    let item = text.map(|t| parse(s, t)).transpose()?;
    let mut doc = parse_doc(old, shown)?;
    match item {
        Some(item) => doc[key] = item,
        None => {
            doc.remove(key);
        }
    }
    Ok(doc.to_string())
}

/// apply for a WSL distro's file at path, or machine's.
pub fn apply_guest(old: Option<&str>, path: &str, machine: Option<&str>, key: &str, text: Option<&str>) -> Result<String> {
    apply(old, &guest_shown(path, machine), key, text)
}

/// Sets key to text, or back to the core's default when text is None, on
/// this computer or on machine.
pub fn set(machine: Option<&str>, key: &str, text: Option<&str>) -> Result<()> {
    let old = read_text(machine)?;
    let new = apply(old.as_deref(), &shown_path(machine), key, text)?;
    let Some(machine) = machine else {
        let path = path();
        std::fs::create_dir_all(path.parent().context("config path")?)?;
        return fsutil::write_backed_up(&path, new.as_bytes(), 0o644);
    };
    remote_write(machine, old.as_deref(), &new)
}

/// Shells to offer, by name, as the argv the core would start. PowerShell is
/// not among them: on Windows it is the default, which adds the hook that lets
/// the core follow the shell's folder, so the screen offers it as the default.
fn shells() -> Vec<(String, Vec<String>)> {
    if !cfg!(windows) {
        let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        return listed_shells(&listed, cfg!(target_os = "macos"), |p| Path::new(p).is_file());
    }
    let mut out = Vec::new();
    let on_path = |exe: &str| std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(exe)).find(|f| f.is_file()));
    let git_bash = on_path("git.exe")
        .and_then(|git| Some(git.parent()?.parent()?.join(r"bin\bash.exe")))
        .filter(|b| b.is_file())
        .or_else(|| Some(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")).filter(|b| b.is_file()));
    if let Some(bash) = git_bash {
        out.push(("Git Bash".into(), vec![bash.display().to_string(), "--login".into(), "-i".into()]));
    }
    for (name, exe) in [("Nushell", "nu.exe"), ("WSL", "wsl.exe")] {
        if let Some(f) = on_path(exe) {
            out.push((name.into(), vec![f.display().to_string()]));
        }
    }
    out
}

/// The shells an /etc/shells lists that exist, one per name. The core starts
/// its own default shell as a login shell on macOS, so these do too there.
fn listed_shells(listed: &str, mac: bool, exists: impl Fn(&str) -> bool) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in listed.lines().map(str::trim).filter(|l| l.starts_with('/')) {
        let name = line.rsplit('/').next().unwrap_or(line);
        if exists(line) && !out.iter().any(|(n, _)| n == name) {
            let argv = if mac { vec![line.to_string(), "-l".into()] } else { vec![line.to_string()] };
            out.push((name.into(), argv));
        }
    }
    out
}

/* ------------------------------------------------------- other machines */

/// Another machine's file, from its home, where its core looks unless that
/// machine sets XDG_CONFIG_HOME.
const REMOTE_PATH: &str = ".config/herdr-core/config.toml";

/// Only macOS has this file, and its core starts shells as login shells.
const MAC_MARKER: &str = "/System/Library/CoreServices/SystemVersion.plist";

/// hc's JSON answer to args, with its error, if any, left in it: hc prints an
/// error's JSON on stderr.
fn hc(args: &[&str], input: Option<&[u8]>, timeout: Duration) -> Result<Value> {
    let bin = super::core_bin().context("hc not found: install herdr-core, or set HERDR_CORE_BIN")?;
    let mut cmd = Command::new(bin);
    cmd.args(args).arg("--json");
    let out = match input {
        Some(input) => proc::output_fed(&mut cmd, input, timeout),
        None => proc::output_within(&mut cmd, timeout),
    }
    .with_context(|| format!("hc {}", args.join(" ")))?;
    let reply = if out.status.success() { &out.stdout } else { &out.stderr };
    serde_json::from_slice(reply).with_context(|| format!("hc {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
}

/// hc's answer, failing with its message when it reports an error.
fn hc_ok(args: &[&str], input: Option<&[u8]>, timeout: Duration) -> Result<Value> {
    let reply = hc(args, input, timeout)?;
    if let Some(e) = reply.get("error") {
        bail!("{}", e["message"].as_str().unwrap_or("hc failed"));
    }
    Ok(reply)
}

/// path on machine, or None when there is no such file.
fn remote_read(machine: &str, path: &str) -> Result<Option<String>> {
    let reply = hc(&["file", "read", path, "--on", machine], None, Duration::from_secs(30))?;
    match reply.get("error") {
        Some(e) if e["kind"] == "not_found" => Ok(None),
        Some(e) => bail!("{machine}: {}", e["message"].as_str().unwrap_or("hc file read failed")),
        None => Ok(Some(reply["text"].as_str().unwrap_or_default().to_string())),
    }
}

/// Writes text over machine's file, keeping the day's backup as the local
/// file does.
fn remote_write(machine: &str, old: Option<&str>, text: &str) -> Result<()> {
    let write = |path: &str, data: &str| hc_ok(&["file", "write", path, "--on", machine], Some(data.as_bytes()), Duration::from_secs(30));
    if let Some(old) = old {
        let backup = format!("{REMOTE_PATH}.bak-{}", fsutil::today());
        if remote_read(machine, &backup)?.is_none() {
            write(&backup, old)?;
        }
    }
    write(REMOTE_PATH, text).map(drop)
}

/// The machines hc reaches and the core each runs; none when hc cannot say.
fn machines() -> Vec<Value> {
    let reply = hc_ok(&["machine", "ls"], None, Duration::from_secs(10)).unwrap_or_default();
    machine_list(&reply, super::core_bin().map(|b| b.to_string_lossy().into_owned()).as_deref())
}

/// The machines in an `hc machine ls --json` reply; hc logs in to one. Like
/// the app, it skips temporary ones: `--temp` sandboxes, outbound-only herd devices.
fn machine_list(reply: &Value, hc: Option<&str>) -> Vec<Value> {
    reply["machines"].as_array().into_iter().flatten().filter(|m| m["temporary"] != true).map(|m| machine(m, hc)).collect()
}

/// One machine as the Core page shows it. One that needs a password or code
/// carries the command that logs in to it, which needs a terminal. A herd
/// (`network`) machine refuses `hc machine update`.
fn machine(m: &Value, hc: Option<&str>) -> Value {
    let mut out = json!({ "name": m["name"], "state": m["state"], "version": m["version"], "network": m["network"] == true });
    if m["state"] == "needs_login"
        && let (Some(hc), Some(name)) = (hc, m["name"].as_str())
    {
        out["login"] = json!([hc, "machine", "login", name]);
    }
    out
}

/// Copies this hc to machine and restarts its core; its terminals keep running.
pub fn update_machine(machine: &str) -> Result<()> {
    hc_ok(&["machine", "update", machine], None, Duration::from_secs(300)).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(key: &str, text: &str) -> Result<Item> {
        parse(SETTINGS.iter().find(|s| s.key == key).unwrap(), text)
    }

    // A value the core refuses makes it drop the whole file for its
    // defaults, so nothing it would refuse is written.
    #[test]
    fn values_are_checked_as_the_core_reads_them() {
        assert_eq!(check("history_mb", "0").unwrap().to_string().trim(), "0");
        assert_eq!(check("notes_quiet", "1.5").unwrap().to_string().trim(), "1.5");
        assert_eq!(check("draft_wait", "0").unwrap().to_string().trim(), "0");
        assert_eq!(check("draft_wait", "1.5").unwrap().to_string().trim(), "1.5");
        assert_eq!(check("restore_screen", "on").unwrap().as_bool(), Some(true));
        assert_eq!(check("detach_key", "ctrl+]").unwrap().as_str(), Some("ctrl+]"));
        assert_eq!(check("headless", "160 x 50").unwrap().as_str(), Some("160x50"));
        assert_eq!(check("notes", "off").unwrap().as_bool(), Some(false));
        for (key, bad) in [
            ("wait_timeout", "0"),
            ("history_mb", "-1"),
            ("history_mb", "lots"),
            ("draft_wait", "-1"),
            ("draft_wait", "NaN"),
            ("draft_wait", "1e30"),
            ("notes_quiet", "1e30"),
            ("restore_screen", "maybe"),
            ("detach_key", "alt+x"),
            ("detach_key", "ctrl+1"),
            ("headless", "0x10"),
            ("shell", "[]"),
            ("shell", "nu"),
            ("notes", "maybe"),
        ] {
            assert!(check(key, bad).is_err(), "{key} = {bad}");
        }
    }

    // Comments and settings the screen does not show stay as they were.
    #[test]
    fn edits_keep_the_rest_of_the_file() {
        let _guard = crate::testenv::isolated();
        let path = path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "# mine\nsocket = \"/tmp/x.sock\"\nhistory_mb = 5\n").unwrap();
        set(None, "shell", Some(r#"["C:\\Program Files\\Git\\bin\\bash.exe", "--login", "-i"]"#)).unwrap();
        set(None, "history_mb", None).unwrap();
        set(None, "draft_wait", Some("1.5")).unwrap();
        set(None, "restore_screen", Some("on")).unwrap();
        let described = describe(None);
        let settings = described["settings"].as_array().unwrap();
        assert_eq!(settings.iter().find(|s| s["key"] == "draft_wait").unwrap()["value"], "1.5");
        assert_eq!(settings.iter().find(|s| s["key"] == "restore_screen").unwrap()["value"], "true");
        assert!(set(None, "draft_wait", Some("-1")).is_err());
        assert!(set(None, "restore_screen", Some("maybe")).is_err());
        set(None, "draft_wait", None).unwrap();
        set(None, "restore_screen", None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\nsocket = \"/tmp/x.sock\"\n"), "{text}");
        assert!(!text.contains("history_mb"));
        let shell = describe(None)["settings"][0]["value"].as_str().unwrap().to_string();
        assert_eq!(serde_json::from_str::<Vec<String>>(&shell).unwrap()[2], "-i");
        assert!(set(None, "socket", Some("/elsewhere")).is_err());
        std::fs::write(&path, "shell = [").unwrap();
        assert!(describe(None)["error"].as_str().unwrap().contains("defaults"));
        assert!(set(None, "notes", Some("off")).is_err(), "a broken file is left for the person to fix");
    }

    // Without hc, another machine's settings say why and nothing is written.
    #[test]
    fn other_machines_need_hc() {
        let _guard = crate::testenv::isolated();
        let described = describe(Some("vps"));
        assert!(described["error"].as_str().unwrap().contains("hc"), "{described}");
        assert_eq!(described["settings"].as_array().unwrap().len(), SETTINGS.len());
        assert_eq!(described["machines"], json!([]));
        assert!(set(Some("vps"), "notes", Some("off")).is_err());
    }

    #[test]
    fn shells_come_from_etc_shells() {
        let listed = "# comment\n/bin/sh\n/usr/bin/zsh\n/bin/zsh\nnot-a-path\n";
        let names = |mac| listed_shells(listed, mac, |_| true);
        assert_eq!(names(false), [("sh".to_string(), vec!["/bin/sh".to_string()]), ("zsh".to_string(), vec!["/usr/bin/zsh".to_string()])]);
        assert_eq!(names(true)[1].1, ["/usr/bin/zsh", "-l"]);
        assert_eq!(listed_shells(listed, false, |p| p != "/bin/sh")[0].0, "zsh");
    }

    // Only a machine waiting for a password or code gets a login command.
    #[test]
    fn a_machine_that_needs_a_login_carries_its_command() {
        let ls = |state: &str| json!({ "name": "vps", "state": state, "version": "0.1.22", "host": "x" });
        assert_eq!(machine(&ls("needs_login"), Some("/bin/hc"))["login"], json!(["/bin/hc", "machine", "login", "vps"]));
        for state in ["connected", "connecting", "unreachable"] {
            assert!(machine(&ls(state), Some("/bin/hc")).get("login").is_none(), "{state}");
        }
        assert!(machine(&ls("needs_login"), None).get("login").is_none());
    }

    #[test]
    fn machine_list_skips_temporary_machines_and_marks_herd_ones() {
        let reply = json!({ "machines": [
            { "name": "vps", "state": "connected", "version": "0.1.23" },
            { "name": "sandbox", "state": "connected", "version": "0.1.23", "temporary": true },
            { "name": "laptop", "state": "connected", "version": "0.1.23", "network": true },
        ] });
        let machines = machine_list(&reply, None);
        let listed: Vec<(&str, bool)> = machines.iter().map(|m| (m["name"].as_str().unwrap(), m["network"] == true)).collect();
        assert_eq!(listed, [("vps", false), ("laptop", true)]);
    }

    /// A shell script the Core page runs in WSL mode.
    #[cfg(unix)]
    fn page_script(name: &str) -> &'static str {
        const PAGE: &str = include_str!("../../app/mods/herdr-customize/pages/core.js");
        let start = format!("const {name} = String.raw`");
        let from = PAGE.find(&start).unwrap_or_else(|| panic!("no {name} in core.js")) + start.len();
        PAGE[from..].split_once("`;").unwrap().0
    }

    // Saving another machine's file keeps its mode, a link a link and the
    // backup private, and leaves a file that changed since it was read alone.
    #[cfg(unix)]
    #[test]
    fn page_writes_keep_the_file_and_refuse_stale_text() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let _guard = crate::testenv::isolated();
        let dir = PathBuf::from(std::env::var_os("HOME").unwrap()).join("page-writes");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.toml"), dir.join("config.toml"));
        std::fs::write(&real, "notes = true\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        // As the page runs it: sh -c script sh args...
        let script = |text: &str, expected: &str, present: &str| {
            let args = [link.to_str().unwrap(), text, expected, present, "bak-1", page_script("BACKUP")];
            Command::new("sh").arg("-c").arg(page_script("REMOTE_WRITE")).arg("sh").args(args).output().unwrap()
        };
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let stale = script("notes = false\n", "notes = maybe\n", "1");
        assert!(!stale.status.success() && String::from_utf8_lossy(&stale.stderr).contains("changed"));
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "notes = true\n");
        assert!(script("notes = false\n", "notes = true\n", "1").status.success());
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
        assert_eq!((std::fs::read_to_string(&real).unwrap().as_str(), mode(&real)), ("notes = false\n", 0o600));
        let bak = dir.join("config.toml.bak-1");
        assert_eq!((std::fs::read_to_string(&bak).unwrap().as_str(), mode(&bak)), ("notes = true\n", 0o600));
        assert!(script("history_mb = 9\n", "notes = false\n", "1").status.success());
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "notes = true\n", "the day's first copy stays");
        assert!(!script("x = 1\n", "", "0").status.success(), "a file that appeared since is not replaced");
        std::fs::remove_file(&link).unwrap();
        assert!(script("x = 1\n", "", "0").status.success());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "x = 1\n");
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".herdr-customize.")), "no staging file is left");
    }
}
