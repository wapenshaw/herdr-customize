//! The JSON commands behind the popup mod's native screen in the app. Each
//! prints one JSON object, or {"error": ...} and fails; the screen keeps no
//! state of its own beyond what it shows.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::keys::{self, Binding};
use super::mods::{self, Kind, Plan};
use super::{crawl, themes};
use crate::theme;

/// How many repositories one page of Browse reads.
const MARKET_PAGE: usize = 20;

/// Runs one command and prints its reply; the exit code says whether it
/// failed.
pub fn main(args: &[String]) -> i32 {
    match run(args) {
        Ok(value) => {
            println!("{value}");
            0
        }
        Err(e) => {
            println!("{}", json!({ "error": format!("{e:#}") }));
            1
        }
    }
}

/// Positional words, then --name value pairs; a name with no value is "true".
struct Args<'a> {
    words: Vec<&'a str>,
    flags: BTreeMap<&'a str, &'a str>,
}

impl<'a> Args<'a> {
    fn parse(args: &'a [String]) -> Args<'a> {
        let (mut words, mut flags) = (Vec::new(), BTreeMap::new());
        let mut it = args.iter().peekable();
        while let Some(arg) = it.next() {
            match arg.strip_prefix("--") {
                Some(name) => {
                    let value = it.next_if(|v| !v.starts_with("--")).map_or("true", String::as_str);
                    flags.insert(name, value);
                }
                None => words.push(arg.as_str()),
            }
        }
        Args { words, flags }
    }

    fn word(&self, i: usize, what: &str) -> Result<&str> {
        self.words.get(i).copied().ok_or_else(|| anyhow!("{what} is required"))
    }

    fn flag(&self, name: &str) -> &str {
        self.flags.get(name).copied().unwrap_or("")
    }

    fn need(&self, name: &str) -> Result<&str> {
        self.flags.get(name).copied().ok_or_else(|| anyhow!("--{name} is required"))
    }
}

fn run(args: &[String]) -> Result<Value> {
    let (command, rest) = args.split_first().ok_or_else(|| anyhow!("no command"))?;
    let a = Args::parse(rest);
    match command.as_str() {
        "health" => Ok(super::health()),
        "latest" => Ok(super::latest::describe(a.flags.contains_key("refresh"))),
        "palettes" => palettes(),
        "theme-write" => {
            let wrote = themes::install(a.word(0, "a palette")?, false)?;
            Ok(json!({ "kept": wrote == themes::Wrote::Kept }))
        }
        "key-check" => key_check(&a),
        "key-set" => key_set(&a),
        "key-presets" => super::presets::list(&super::commands()?),
        "key-presets-apply" => super::presets::apply(a.need("id")?, &super::commands()?),
        "key-remove" => {
            keys::remove(a.need("section")?, a.need("key")?)?;
            Ok(json!({}))
        }
        // --machine names another machine hc reaches; without it, this computer.
        "core" => Ok(super::core_config::describe(a.flags.get("machine").copied())),
        "core-set" => {
            let machine = a.flags.get("machine").copied();
            super::core_config::set(machine, a.need("key")?, if a.flags.contains_key("default") { None } else { Some(a.need("value")?) })?;
            Ok(super::core_config::describe(machine))
        }
        "core-update-machine" => {
            let machine = a.need("machine")?;
            super::core_config::update_machine(machine)?;
            Ok(super::core_config::describe(Some(machine)))
        }
        // A core in a WSL distro (app 0.1.19): only the app reaches its files
        // and hc, so the screen reads them there and writes the text returned.
        "core-guest" => {
            let text = match a.flags.get("read-error") {
                Some(e) => Err(anyhow!("{e}")),
                None => Ok(a.flags.get("text").map(|t| (*t).to_string())),
            };
            let machines: Value = serde_json::from_str(a.flag("machines")).unwrap_or_default();
            let (machine, hc) = (a.flags.get("machine").copied(), a.flags.get("hc").copied());
            Ok(super::core_config::describe_guest(text, a.need("path")?, machine, a.flag("shells"), a.flags.contains_key("mac"), &machines, hc))
        }
        "core-guest-apply" => {
            let value = if a.flags.contains_key("default") { None } else { Some(a.need("value")?) };
            let text = super::core_config::apply_guest(a.flags.get("text").copied(), a.need("path")?, a.flags.get("machine").copied(), a.need("key")?, value)?;
            Ok(json!({ "text": text, "backup": format!("bak-{}", crate::fsutil::today()) }))
        }
        "settings" => Ok(super::settings::describe()),
        "settings-set" => {
            super::settings::set(a.need("key")?, if a.flags.contains_key("default") { None } else { Some(a.need("value")?) })?;
            Ok(super::settings::describe())
        }
        "layouts" => Ok(super::layouts::describe()),
        "layout-set" => {
            super::layouts::set(a.need("name")?, a.need("field")?, if a.flags.contains_key("default") { None } else { Some(a.need("value")?) })?;
            Ok(super::layouts::describe())
        }
        // --values: a JSON object of option keys to choices, null for the default.
        "layout-options-set" => {
            let values: serde_json::Map<String, Value> = serde_json::from_str(a.need("values")?).map_err(|e| anyhow!("--values must be a JSON object: {e}"))?;
            super::layouts::set_options(a.need("name")?, &values)?;
            Ok(super::layouts::describe())
        }
        "programs" => Ok(super::programs::describe()),
        "program-set" => {
            super::programs::set(a.need("key")?, a.need("json")?, a.flags.get("run-line").copied())?;
            Ok(super::programs::describe())
        }
        "program-remove" => {
            super::programs::remove(a.need("key")?)?;
            Ok(super::programs::describe())
        }
        "key-shipped" => key_shipped(""),
        "key-shipped-add" => key_shipped("add"),
        "key-shipped-dismiss" => key_shipped("dismiss"),
        "packages" => packages(),
        "extras" => Ok(json!({ "extras": super::extras::describe(&super::commands()?)? })),
        "extras-install" => Ok(serde_json::to_value(super::extras::install(a.need("name")?, &super::commands()?)?)?),
        "extras-remove" => Ok(serde_json::to_value(super::extras::remove(a.need("name")?)?)?),
        "popups" => Ok(json!({ "popups": super::popups::describe()? })),
        "popup-add" => {
            let width = if a.flag("width").is_empty() { 0.8 } else { a.flag("width").parse()? };
            let height = if a.flag("height").is_empty() { 0.8 } else { a.flag("height").parse()? };
            let persistent = if a.flag("persistent").is_empty() { false } else { a.flag("persistent").parse()? };
            super::popups::add(a.need("name")?, a.need("command")?, width, height, a.flag("key"), persistent)?;
            Ok(json!({}))
        }
        "popup-remove" => Ok(serde_json::to_value(super::popups::remove(a.need("name")?)?)?),
        "market" => market(&a),
        "review" => review(&a),
        "install" => install(&a),
        "remove" => Ok(json!({ "kept": mods::remove(a.need("repo")?, a.flag("subdir"))? })),
        other => bail!("unknown command {other:?}"),
    }
}

/// Every palette, with the colors a swatch needs.
fn palettes() -> Result<Value> {
    let mut out = Vec::new();
    for slug in theme::library()? {
        let pal = match theme::resolve_palette(&slug) {
            Ok(pal) => pal,
            Err(e) => {
                out.push(json!({ "name": slug, "error": format!("{e:#}") }));
                continue;
            }
        };
        out.push(json!({
            "name": slug,
            "featured": themes::FEATURED.contains(&slug.as_str()),
            "dark": theme::is_dark(&pal.background),
            "background": pal.background,
            "foreground": pal.foreground,
            "ansi": pal.colors,
        }));
    }
    Ok(json!({ "palettes": out }))
}

/// What is wrong with binding key in section to action, what it takes from
/// programs, and what the key runs now (other than old).
fn check(a: &Args) -> Result<(Vec<String>, Vec<String>, Option<String>)> {
    let (section, key, action) = (a.need("section")?, a.need("key")?, a.flag("action"));
    let (mut errors, mut warnings) = keys::problems(section, key);
    let bindings = keys::load()?;
    if let Some(b) = keys::hidden_by(&bindings, section, key) {
        warnings.push(format!("{} runs {} in {}, which wins there; this works only elsewhere", b.key, b.action, b.section));
    }
    // Without the app's command list, any action passes.
    let commands = super::commands().unwrap_or_default();
    errors.extend(keys::action_problem(action, &commands, &mods::mod_names()));
    let key = keys::normalize(key);
    let old = a.flags.get("old").map(|o| keys::normalize(o));
    let held = bindings
        .into_iter()
        .find(|b| {
            let normalized = keys::normalize(&b.key);
            b.section == section && normalized == key && old.as_deref() != Some(normalized.as_str())
        })
        .map(|b| b.action);
    Ok((errors, warnings, held))
}

fn key_check(a: &Args) -> Result<Value> {
    let (errors, warnings, held) = check(a)?;
    Ok(json!({ "errors": errors, "warnings": warnings, "held": held }))
}

/// Binds the key, refusing one another binding holds unless --replace.
fn key_set(a: &Args) -> Result<Value> {
    let (errors, warnings, held) = check(a)?;
    if let Some(e) = errors.first() {
        bail!("{e}");
    }
    if let Some(held) = held
        && a.flag("replace").is_empty()
    {
        bail!("{} already runs {held}", a.need("key")?);
    }
    let old = a.flags.get("old").copied();
    keys::set(a.need("section")?, old, a.need("key")?, a.need("action")?)?;
    Ok(json!({ "warnings": warnings }))
}

fn packages() -> Result<Value> {
    let packages = mods::packages()?;
    let installed: Vec<Value> = packages
        .iter()
        .map(|p| json!({ "repo": p.repo, "subdir": p.subdir, "label": p.label(), "commit": p.commit, "mods": p.mods, "layouts": p.layouts, "themes": p.themes, "keys": p.keys }))
        .collect();
    let added: Vec<Value> = mods::others(&packages).into_iter().map(|(kind, name)| json!({ "kind": if kind == Kind::Mod { "mod" } else { "layout" }, "name": name })).collect();
    Ok(json!({ "installed": installed, "added": added, "shipped": super::shipped(), "version": env!("CARGO_PKG_VERSION") }))
}

fn market(a: &Args) -> Result<Value> {
    let sort = if a.flag("sort") == "updated" { "updated" } else { "stars" };
    let page = a.flag("page").parse().unwrap_or(1).max(1);
    let (total, rows) = crawl::page(a.flag("topic") == "layouts", a.flag("query"), sort, page, MARKET_PAGE)?;
    let repos: Vec<Value> = rows
        .iter()
        .map(|r| json!({ "name": r.found.name, "spec": r.spec(), "owner": r.repo.full_name.split('/').next(), "stars": r.repo.stars, "blurb": if r.found.blurb.is_empty() { &r.repo.description } else { &r.found.blurb }, "preview": r.found.preview }))
        .collect();
    Ok(json!({ "total": total, "per_page": MARKET_PAGE, "repos": repos }))
}

/// Each package at the spec, with its recipe and a preview the app can show.
fn review(a: &Args) -> Result<Value> {
    let plans = mods::fetch(a.word(0, "owner/repo")?)?;
    let mut out = Vec::new();
    for p in &plans {
        let mut v = plan_json(p);
        v["preview"] = json!(mods::keep_preview(p)?);
        out.push(v);
    }
    Ok(json!({ "plans": out }))
}

/// The app's version and its shipped keys keys.json lacks, after change.
fn key_shipped(change: &str) -> Result<Value> {
    let version = super::version()?;
    match change {
        "add" => keys::add_shipped(&version)?,
        "dismiss" => keys::dismiss_shipped(&version)?,
        _ => {}
    }
    let fresh = keys::new_shipped(&version)?;
    Ok(json!({ "version": version, "keys": fresh.iter().map(binding_json).collect::<Vec<_>>() }))
}

fn binding_json(b: &Binding) -> Value {
    json!({ "section": b.section, "key": b.key, "action": b.action })
}

fn plan_json(p: &Plan) -> Value {
    json!({
        "repo": p.repo,
        "subdir": p.subdir,
        "label": p.label(),
        "commit": p.commit,
        "summary": p.summary,
        "title": p.title,
        "recipe": p.recipe,
        "branch": p.branch,
        "update": p.update,
        "mods": p.mods,
        "layouts": p.layouts,
        "themes": p.themes,
        "keys": p.keys.iter().map(binding_json).collect::<Vec<_>>(),
        "key_clashes": p.key_clashes.iter().map(|(b, held)| json!({ "section": b.section, "key": b.key, "action": b.action, "held": held })).collect::<Vec<_>>(),
        "taken": p.taken,
        "edited": p.edited,
        "uses": p.uses,
    })
}

/// Installs the package the screen reviewed, refusing one that changed on
/// GitHub since, so what is written is what the person saw.
fn install(a: &Args) -> Result<Value> {
    let repo = a.need("repo")?;
    let subdir = a.flag("subdir");
    let plans = mods::fetch(&format!("{repo}/{subdir}"))?;
    let plan = plans.iter().find(|p| p.subdir == subdir).ok_or_else(|| anyhow!("{repo} has no package at {subdir:?}"))?;
    if plan.commit != a.need("commit")? {
        bail!("{} changed since the review; review it again", plan.label());
    }
    let report = mods::install(plan, !a.flag("take-keys").is_empty())?;
    let checks: Vec<Value> = report.checks.iter().map(|(name, error)| json!({ "name": name, "error": error })).collect();
    Ok(json!({ "checks": checks, "kept_keys": report.kept_keys }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::home;
    use std::fs;

    fn call(args: &[&str]) -> Result<Value> {
        run(&args.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    // A key is checked before it is written, and one another binding holds
    // is taken only when the screen asked the person first.
    #[test]
    fn keys_are_checked_then_set() {
        let _guard = crate::testenv::isolated();
        crate::testenv::fresh_home();
        fs::create_dir_all(home()).unwrap();
        fs::write(keys::path(), r#"{"global":{"ctrl-shift-t":"tab.new"}}"#).unwrap();
        let reply = call(&["key-check", "--section", "global", "--key", "hyper-1", "--action", "tab.nope"]).unwrap();
        assert_eq!(reply["errors"].as_array().unwrap().len(), 2, "{reply}");
        let reply = call(&["key-check", "--section", "global", "--key", "shift-ctrl-t", "--action", "tab.new"]).unwrap();
        assert_eq!(reply["held"], "tab.new");
        fs::write(keys::path(), r#"{"global":{"ctrl-shift-t":"tab.new"},"terminal":{"ctrl-shift-c":"terminal.copy"}}"#).unwrap();
        let reply = call(&["key-check", "--section", "global", "--key", "ctrl-shift-c", "--action", "tab.new"]).unwrap();
        assert!(reply["warnings"][0].as_str().unwrap().contains("terminal.copy in terminal"), "{reply}");
        fs::write(keys::path(), r#"{"global":{"ctrl-shift-t":"tab.new"}}"#).unwrap();
        assert!(call(&["key-set", "--section", "global", "--key", "ctrl-shift-t", "--action", "app.theme:ink"]).unwrap_err().to_string().contains("already runs tab.new"));
        call(&["key-set", "--section", "global", "--key", "ctrl-shift-t", "--action", "app.theme:ink", "--replace"]).unwrap();
        call(&["key-set", "--section", "global", "--old", "ctrl-shift-t", "--key", "alt-1", "--action", "app.theme:ink"]).unwrap();
        call(&["key-remove", "--section", "global", "--key", "alt-1"]).unwrap();
        assert_eq!(fs::read_to_string(keys::path()).unwrap().trim(), "{\n  \"global\": {}\n}");
        crate::testenv::fresh_home();
    }

    // What the screen showed in the review is what gets installed: a
    // package that moved on since is refused.
    #[test]
    fn review_then_install() {
        let _guard = crate::testenv::isolated();
        crate::testenv::fresh_home();
        fs::create_dir_all(home()).unwrap();
        let base = std::path::PathBuf::from(crate::env("HERDR_CUSTOMIZE_GIT_BASE").unwrap());
        mods::tests::repo(&base, "o/board", &[("mods/board/main.js", "fetch(x)"), ("README.md", "# Board\n\nA board.\n"), ("preview.png", "png")]);
        let reply = call(&["review", "o/board"]).unwrap();
        let plan = &reply["plans"][0];
        assert_eq!((plan["summary"].as_str(), plan["uses"][0].as_str()), (Some("A board."), Some("reaches the network")));
        // The review shows the recipe whole, under its own name, beside its
        // picture, which the app can only load from its own folder.
        assert_eq!((plan["title"].as_str(), plan["recipe"].as_str()), (Some("Board"), Some("# Board\n\nA board.\n")));
        assert!(!plan["branch"].as_str().unwrap().is_empty());
        let preview = plan["preview"].as_str().unwrap();
        assert!(preview.starts_with("data/herdr-customize/previews/") && fs::read(home().join(preview)).unwrap() == b"png");
        assert!(!home().join("mods/board").exists(), "a review installs nothing");
        assert!(call(&["install", "--repo", "o/board", "--subdir", "", "--commit", "0000"]).unwrap_err().to_string().contains("review it again"));
        let reply = call(&["install", "--repo", "o/board", "--subdir", "", "--commit", plan["commit"].as_str().unwrap()]).unwrap();
        assert_eq!(reply["checks"][0]["name"], "board");
        assert_eq!(call(&["packages"]).unwrap()["installed"][0]["label"], "o/board");
        assert_eq!(call(&["packages"]).unwrap()["version"], env!("CARGO_PKG_VERSION"), "the screen lists itself with it");
        call(&["remove", "--repo", "o/board"]).unwrap();
        assert!(!home().join("mods/board/main.js").exists());
        crate::testenv::fresh_home();
    }

    #[test]
    fn palettes_carry_their_swatch() {
        let _guard = crate::testenv::isolated();
        let reply = call(&["palettes"]).unwrap();
        let all = reply["palettes"].as_array().unwrap();
        let dracula = all.iter().find(|p| p["name"] == "dracula-default").unwrap();
        assert!(dracula["dark"].as_bool().unwrap() && dracula["featured"].as_bool().unwrap() && dracula["ansi"].as_array().unwrap().len() == 16);
        assert!(call(&["nope"]).is_err());
    }

    // In WSL mode the screen reads the distro's file and writes back the
    // text returned; the program reaches neither, so it must not need to.
    #[test]
    fn a_wsl_core_is_shown_and_edited_from_the_text_handed_over() {
        let _guard = crate::testenv::isolated();
        let path = "/home/me/.config/herdr-core/config.toml";
        let machines = r#"{"machines":[{"name":"vps","state":"needs_login","version":"0.1.23"}]}"#;
        let reply =
            call(&["core-guest", "--path", path, "--text", "# mine\nnotes = false\n", "--shells", "/bin/bash\n/usr/bin/fish\n", "--machines", machines, "--hc", "/home/me/.local/bin/herdr-core"])
                .unwrap();
        assert_eq!((reply["path"].as_str(), reply["error"].as_str()), (Some(path), None));
        assert_eq!(reply["settings"].as_array().unwrap().iter().find(|s| s["key"] == "notes").unwrap()["value"], "false");
        assert_eq!(reply["shells"][1]["argv"], json!(["/usr/bin/fish"]));
        assert_eq!(reply["machines"][0]["login"], json!(["/home/me/.local/bin/herdr-core", "machine", "login", "vps"]));
        let reply = call(&["core-guest", "--path", path, "--machine", "vps", "--read-error", "vps: unreachable"]).unwrap();
        assert_eq!((reply["path"].as_str(), reply["error"].as_str()), (Some("vps: ~/.config/herdr-core/config.toml"), Some("vps: unreachable")));
        let edited = call(&["core-guest-apply", "--path", path, "--text", "# mine\nnotes = false\n", "--key", "history_mb", "--value", "20"]).unwrap();
        assert_eq!(edited["text"], "# mine\nnotes = false\nhistory_mb = 20\n");
        assert!(edited["backup"].as_str().unwrap().starts_with("bak-"));
        let edited = call(&["core-guest-apply", "--path", path, "--text", "", "--key", "notes", "--value", "off"]).unwrap();
        assert_eq!(edited["text"], "notes = false\n");
        assert_eq!(call(&["core-guest-apply", "--path", path, "--key", "notes", "--default"]).unwrap()["text"], "");
        let broken = call(&["core-guest-apply", "--path", path, "--text", "notes = [", "--key", "notes", "--value", "on"]).unwrap_err();
        assert!(format!("{broken:#}").contains(path), "{broken:#}");
        assert!(call(&["core-guest-apply", "--path", path, "--key", "notes", "--value", "maybe"]).is_err());
    }
}
