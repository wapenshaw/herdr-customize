use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::fsutil;

const FIELDS: &[&str] = &[
    "theme",
    "font",
    "font_size",
    "ui_font",
    "font_weight",
    "font_weight_bold",
    "terminal_padding",
    "terminal_opacity",
    "terminal_line_height",
    "terminal_cell_width",
    "terminal_scroll_speed",
    "window_blur",
    "titlebar",
    "terminal_menu",
    "toast",
    "link_handlers",
    "veil",
];

/// Runs found on the pane frame of each tab block in the node tree, where
/// `veil` lives. Only nodes are walked: a mod's props are its own business.
fn pane_frames(node: &mut Map<String, Value>, found: &mut dyn FnMut(&mut Map<String, Value>)) {
    if let Some(Value::Object(content)) = node.get_mut("content")
        && content.contains_key("tab")
        && let Some(Value::Object(pane)) = content.get_mut("pane")
    {
        found(pane);
    }
    for key in ["children", "floating"] {
        if let Some(Value::Array(nodes)) = node.get_mut(key) {
            nodes.iter_mut().filter_map(Value::as_object_mut).for_each(|child| pane_frames(child, found));
        }
    }
}

fn names(dir: &Path, folders: bool) -> BTreeSet<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if folders {
                path.is_dir().then(|| entry.file_name().to_string_lossy().into_owned())
            } else if path.extension().is_some_and(|ext| ext == "json") && path.is_file() {
                path.file_stem().map(|s| s.to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .collect()
}

fn themes() -> BTreeSet<String> {
    let mut result = names(&super::home().join("themes"), false);
    result.extend(["graphite", "ink", "moss", "paper"].map(str::to_owned));
    result
}

fn read(path: &Path) -> Result<Map<String, Value>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    match serde_json::from_str(text.trim_start_matches('\u{feff}')).with_context(|| format!("{} is not valid JSON", path.display()))? {
        Value::Object(object) => Ok(object),
        _ => bail!("{} is not a JSON object", path.display()),
    }
}

pub fn describe() -> Value {
    let home = super::home();
    let shipped = super::shipped();
    let mods = names(&home.join("mods"), true);
    // Choices made for each layout's options. App 0.1.19 also refuses to copy a
    // layout to a name settings.json holds choices for.
    let chosen = read(&home.join("settings.json")).ok().and_then(|mut s| s.remove("layouts")).and_then(|l| if let Value::Object(l) = l { Some(l) } else { None }).unwrap_or_default();
    let layouts: Vec<Value> = names(&home.join("layouts"), false)
        .into_iter()
        .map(|name| {
            let is_shipped = shipped.contains(&format!("layout:{name}"));
            let (mut doc, error) = match read(&home.join("layouts").join(format!("{name}.json"))) {
                Ok(doc) => (doc, None),
                Err(e) => (Map::new(), Some(format!("{e:#}"))),
            };
            let options = options(&doc, chosen.get(&name).and_then(Value::as_object), &mods);
            let mut veil = None;
            pane_frames(&mut doc, &mut |pane| veil = veil.take().or_else(|| pane.get("veil").cloned()));
            let mut root: Map<String, Value> = FIELDS.iter().map(|field| ((*field).into(), doc.get(*field).cloned().unwrap_or(Value::Null))).collect();
            root.insert("veil".into(), veil.unwrap_or(Value::Null));
            json!({"name": name, "shipped": is_shipped, "personal": !is_shipped, "root": root, "options": options, "error": error})
        })
        .collect();
    let saved: Vec<&String> = chosen.keys().collect();
    json!({"layouts": layouts, "saved": saved, "mods": mods, "themes": themes()})
}

/// A key the app accepts for a layout option.
fn option_key(key: &str) -> bool {
    let mut chars = key.chars();
    key != "__proto__" && chars.next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn nonempty(value: Option<&Value>) -> Option<&str> {
    value?.as_str().filter(|s| !s.trim().is_empty())
}

/// The options a layout declares at its root (app 0.1.19), in file order, as
/// Settings > Look shows them, with the choice saved for each when the layout
/// still offers it. A malformed one is left out: the app refuses that layout.
fn options(doc: &Map<String, Value>, saved: Option<&Map<String, Value>>, mods: &BTreeSet<String>) -> Vec<Value> {
    let Some(declared) = doc.get("options").and_then(Value::as_object) else { return Vec::new() };
    declared
        .iter()
        .filter(|(key, _)| option_key(key))
        .filter_map(|(key, option)| {
            let label = nonempty(option.get("label"))?;
            // Each choice as the value saved, its label, and its key in the option's `set`.
            let (default, choices): (Value, Vec<(Value, &str, &str)>) = match option.get("kind")?.as_str()? {
                "switch" => (json!(option.get("default")?.as_bool()?), vec![(json!(false), "Off", "off"), (json!(true), "On", "on")]),
                "choice" => {
                    let listed = option.get("choices")?.as_array()?;
                    let choices: Vec<(Value, &str, &str)> = listed.iter().map(|c| nonempty(c.get("value")).zip(nonempty(c.get("label"))).map(|(v, l)| (json!(v), l, v))).collect::<Option<_>>()?;
                    let distinct: BTreeSet<&str> = choices.iter().map(|c| c.2).collect();
                    let default = option.get("default")?;
                    if !(2..=6).contains(&choices.len()) || distinct.len() != choices.len() || !choices.iter().any(|c| &c.0 == default) {
                        return None;
                    }
                    (default.clone(), choices)
                }
                _ => return None,
            };
            let value = saved.and_then(|s| s.get(key)).filter(|v| choices.iter().any(|c| &c.0 == *v));
            let set = option.get("set").and_then(Value::as_object);
            let choices: Vec<Value> = choices.iter().map(|(value, label, at)| json!({ "value": value, "label": label, "needs": missing_mods(doc, set.and_then(|s| s.get(*at)), mods) })).collect();
            Some(json!({ "key": key, "kind": option["kind"], "label": label, "description": nonempty(option.get("description")), "default": default, "value": value, "choices": choices }))
        })
        .collect()
}

/// The node with id in the tree under node.
fn node_by_id<'a>(node: &'a Map<String, Value>, id: &str) -> Option<&'a Map<String, Value>> {
    if node.get("id").and_then(Value::as_str) == Some(id) {
        return Some(node);
    }
    ["children", "floating"].iter().filter_map(|k| node.get(*k)?.as_array()).flatten().filter_map(Value::as_object).find_map(|child| node_by_id(child, id))
}

/// Every mod the tree under node shows, its pane headers' included.
fn node_mods<'a>(node: &'a Map<String, Value>, found: &mut dyn FnMut(&'a str)) {
    if let Some(content) = node.get("content") {
        for name in [content.get("mod"), content.pointer("/pane/header/content/mod")].into_iter().flatten().filter_map(Value::as_str) {
            found(name);
        }
    }
    for child in ["children", "floating"].iter().filter_map(|k| node.get(*k)?.as_array()).flatten().filter_map(Value::as_object) {
        node_mods(child, found);
    }
}

/// The mods missing for what a choice's `set` patch shows: nodes hidden in the
/// file that it unhides. The app makes such a choice unavailable.
fn missing_mods(doc: &Map<String, Value>, patch: Option<&Value>, mods: &BTreeSet<String>) -> Vec<String> {
    let mut missing = BTreeSet::new();
    for (id, fields) in patch.and_then(Value::as_object).into_iter().flatten() {
        let shows = fields.get("hidden").is_some_and(|h| h != &json!(true));
        if let Some(node) = node_by_id(doc, id).filter(|n| shows && n.get("hidden") == Some(&json!(true))) {
            node_mods(node, &mut |name| {
                if !mods.contains(name) {
                    missing.insert(name.to_string());
                }
            });
        }
    }
    missing.into_iter().collect()
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        bail!("invalid layout name");
    }
    Ok(())
}

/// Saves the choices for layout name's options in settings.json, where the
/// app reads them live; null puts one back to the layout's default. A choice
/// the layout doesn't offer, or one that needs a missing mod, is refused.
pub fn set_options(name: &str, values: &Map<String, Value>) -> Result<()> {
    check_name(name)?;
    let home = super::home();
    let declared = options(&read(&home.join("layouts").join(format!("{name}.json")))?, None, &names(&home.join("mods"), true));
    for (key, value) in values.iter().filter(|(_, v)| !v.is_null()) {
        let option = declared.iter().find(|o| o["key"] == key.as_str()).with_context(|| format!("{name} has no option {key:?}"))?;
        let choice = option["choices"].as_array().into_iter().flatten().find(|c| c["value"] == *value).with_context(|| format!("{} can't be {value}", option["label"]))?;
        if let Some(needs) = choice["needs"].as_array().filter(|n| !n.is_empty()) {
            bail!("{} needs the mod {}", choice["label"].as_str().unwrap_or_default(), needs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
        }
    }
    let path = home.join("settings.json");
    let _lock = fsutil::write_lock(&path)?;
    let mut settings = super::settings::read(&path)?;
    let layouts = settings.entry("layouts").or_insert_with(|| json!({})).as_object_mut().context("layouts in settings.json must be an object")?;
    let chosen = layouts.entry(name).or_insert_with(|| json!({})).as_object_mut().with_context(|| format!("layouts.{name} in settings.json must be an object"))?;
    for (key, value) in values {
        if value.is_null() {
            chosen.shift_remove(key);
        } else {
            chosen.insert(key.clone(), value.clone());
        }
    }
    // Emptied here, so no choices are left to block a copy named after it.
    if chosen.is_empty() {
        layouts.shift_remove(name);
    }
    if layouts.is_empty() {
        settings.shift_remove("layouts");
    }
    let mut bytes = serde_json::to_vec_pretty(&settings)?;
    bytes.push(b'\n');
    fsutil::write_backed_up(&path, &bytes, 0o644)
}

fn parse(field: &str, text: &str) -> Result<Value> {
    let text = text.trim();
    let mods = || names(&super::home().join("mods"), true);
    let theme_names = themes();
    let valid_theme = |v: &Value| v.as_str().is_some_and(|name| theme_names.contains(name));
    let number = |min: f64, max: f64| -> Result<Value> {
        let n: f64 = text.parse().with_context(|| format!("{field} must be a number"))?;
        if !n.is_finite() || !(min..=max).contains(&n) {
            bail!("{field} must be from {min} to {max}");
        }
        Ok(json!(n))
    };
    Ok(match field {
        "theme" => {
            let value = if text.starts_with('{') { serde_json::from_str(text).context("theme must be a name or light/dark object")? } else { json!(text) };
            let valid =
                if let Some(pair) = value.as_object() { pair.len() == 2 && pair.get("light").is_some_and(valid_theme) && pair.get("dark").is_some_and(valid_theme) } else { valid_theme(&value) };
            if !valid {
                bail!("theme must name installed themes for both appearances");
            }
            value
        }
        "font" | "ui_font" => {
            if text.is_empty() {
                bail!("{field} cannot be empty");
            }
            json!(text)
        }
        "font_size" => number(f64::MIN_POSITIVE, f64::MAX)?,
        "font_weight" | "font_weight_bold" => {
            let n: u64 = text.parse().with_context(|| format!("{field} must be an integer"))?;
            if !(100..=900).contains(&n) {
                bail!("{field} must be from 100 to 900");
            }
            json!(n)
        }
        "terminal_padding" => {
            let value: Value = serde_json::from_str(text).context("terminal_padding must be a number or [vertical, horizontal]")?;
            let valid = |v: &Value| v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0);
            if !(valid(&value) || value.as_array().is_some_and(|v| v.len() == 2 && v.iter().all(valid))) {
                bail!("terminal_padding must contain non-negative numbers");
            }
            value
        }
        "terminal_opacity" | "veil" => number(0.0, 1.0)?,
        "terminal_line_height" | "terminal_cell_width" => number(0.8, 2.0)?,
        "terminal_scroll_speed" => number(0.1, 5.0)?,
        "window_blur" => match text {
            "true" => json!(true),
            "false" => json!(false),
            _ => bail!("window_blur must be true or false"),
        },
        "titlebar" => match text {
            "system" | "none" => json!(text),
            _ => bail!("titlebar must be system or none"),
        },
        "terminal_menu" | "toast" => {
            if !mods().contains(text) {
                bail!("mod {text:?} is not installed");
            }
            json!(text)
        }
        "link_handlers" => {
            let value: Value = serde_json::from_str(text).context("link_handlers must be a JSON list of mod names")?;
            let available = mods();
            if !value.as_array().is_some_and(|items| items.iter().all(|item| item.as_str().is_some_and(|name| available.contains(name)))) {
                bail!("link_handlers must contain installed mod names");
            }
            value
        }
        _ => bail!("unknown layout field {field:?}"),
    })
}

pub fn set(name: &str, field: &str, text: Option<&str>) -> Result<()> {
    check_name(name)?;
    if !FIELDS.contains(&field) {
        bail!("unknown layout field {field:?}");
    }
    let path = super::home().join("layouts").join(format!("{name}.json"));
    let _lock = fsutil::write_lock(&path)?;
    if super::shipped().contains(&format!("layout:{name}")) {
        bail!("{name} is shipped; clone it before editing");
    }
    let mut doc = read(&path)?;
    match text {
        Some(text) if field != "veil" => {
            doc.insert(field.into(), parse(field, text)?);
        }
        None if field != "veil" => {
            doc.shift_remove(field);
        }
        _ => {
            let value = text.map(|text| parse(field, text)).transpose()?;
            let mut frames = 0;
            pane_frames(&mut doc, &mut |pane| {
                frames += 1;
                match &value {
                    Some(v) => pane.insert("veil".into(), v.clone()),
                    None => pane.shift_remove("veil"),
                };
            });
            if frames == 0 {
                bail!("{name} has no tab block with a pane frame to fade");
            }
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&doc)?;
    bytes.push(b'\n');
    fsutil::write_backed_up(&path, &bytes, 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_only_personal_root_and_refuses_invalid_input() {
        let _guard = crate::testenv::isolated();
        let home = super::super::home();
        let dir = home.join("layouts");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(home.join("mods/menu-test")).unwrap();
        fs::create_dir_all(home.join("themes")).unwrap();
        fs::write(home.join("themes/hc-layout-test-theme.json"), "{}").unwrap();
        let installed = home.join("installed.json");
        let previous = fs::read(&installed).ok();
        fs::write(&installed, r#"{"layout:hc-layout-test-shipped":{}}"#).unwrap();
        let path = dir.join("hc-layout-test-personal.json");
        fs::write(&path, r#"{"type":"row","unknown":{"x":1},"children":[{"font":"child"}]}"#).unwrap();
        fs::write(dir.join("hc-layout-test-shipped.json"), "{}").unwrap();
        set("hc-layout-test-personal", "theme", Some(r#"{"light":"paper","dark":"hc-layout-test-theme"}"#)).unwrap();
        set("hc-layout-test-personal", "terminal_menu", Some("menu-test")).unwrap();
        set("hc-layout-test-personal", "font", Some("Mono")).unwrap();
        let doc = read(&path).unwrap();
        assert_eq!(doc["unknown"]["x"], 1);
        assert_eq!(doc["children"][0]["font"], "child");
        assert_eq!(doc["theme"]["dark"], "hc-layout-test-theme");
        assert!(set("hc-layout-test-shipped", "font", Some("Mono")).is_err());
        for (field, value) in [
            ("font_weight", "99"),
            ("font_weight_bold", "901"),
            ("veil", "0.4"),
            ("terminal_opacity", "1.1"),
            ("terminal_line_height", "2.1"),
            ("terminal_scroll_speed", "0"),
            ("terminal_menu", "missing"),
            ("theme", "missing"),
            ("link_handlers", "[\"missing\"]"),
        ] {
            assert!(set("hc-layout-test-personal", field, Some(value)).is_err());
        }
        set("hc-layout-test-personal", "font", None).unwrap();
        assert!(!read(&path).unwrap().contains_key("font"));
        fs::write(&path, "{broken").unwrap();
        assert!(set("hc-layout-test-personal", "font", Some("Mono")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
        match previous {
            Some(bytes) => fs::write(installed, bytes).unwrap(),
            None => fs::remove_file(installed).unwrap(),
        }
        fs::remove_file(path).unwrap();
        fs::remove_file(dir.join("hc-layout-test-shipped.json")).unwrap();
        fs::remove_file(home.join("themes/hc-layout-test-theme.json")).unwrap();
        fs::remove_dir(home.join("mods/menu-test")).unwrap();
    }

    // veil fades the panes of the tab block, so it goes in that block's pane
    // frame wherever the tree puts it, and the page reads it back from there.
    // A mod's props shaped like a tab block are not one and stay as they are.
    #[test]
    fn veil_goes_in_the_tab_block_pane_frame() {
        let _guard = crate::testenv::isolated();
        let dir = super::super::home().join("layouts");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hc-layout-test-veil.json");
        let props = json!({"tab": "active", "pane": {"veil": 0.9}});
        let layout = json!({"type": "row", "children": [
            {"content": {"mod": "spaces", "props": props}},
            {"type": "column", "children": [{"content": {"tab": "active", "pane": {"gap": 6}}}]},
        ]});
        fs::write(&path, layout.to_string()).unwrap();
        assert!(set("hc-layout-test-veil", "veil", Some("1.5")).is_err());
        set("hc-layout-test-veil", "veil", Some("0.4")).unwrap();
        let doc = read(&path).unwrap();
        assert_eq!((doc["children"][1]["children"][0]["content"]["pane"]["veil"].as_f64(), doc.get("veil")), (Some(0.4), None));
        assert_eq!(doc["children"][0]["content"]["props"], props);
        let listed = describe()["layouts"].as_array().unwrap().iter().find(|l| l["name"] == "hc-layout-test-veil").unwrap()["root"]["veil"].clone();
        assert_eq!(listed.as_f64(), Some(0.4));
        set("hc-layout-test-veil", "veil", None).unwrap();
        let doc = read(&path).unwrap();
        assert_eq!((&doc["children"][1]["children"][0]["content"]["pane"], &doc["children"][0]["content"]["props"]), (&json!({"gap": 6}), &props));
        fs::write(&path, r#"{"type":"block","content":{"mod":"board","props":{"tab":"active","pane":{}}}}"#).unwrap();
        assert!(set("hc-layout-test-veil", "veil", Some("0.4")).is_err(), "a mod's props are no tab block");
        fs::remove_file(path).unwrap();
    }

    // App 0.1.19 refuses a copy named after layout choices settings.json
    // still holds, so the page needs those names to avoid them.
    #[test]
    fn lists_layouts_with_saved_choices() {
        let _guard = crate::testenv::isolated();
        let home = super::super::home();
        fs::create_dir_all(&home).unwrap();
        assert_eq!(describe()["saved"], json!([]));
        fs::write(home.join("settings.json"), r#"{"zoom":1,"layouts":{"main":{"space_marks":"letters"},"main-copy":{}}}"#).unwrap();
        assert_eq!(describe()["saved"], json!(["main", "main-copy"]));
        fs::write(home.join("settings.json"), "{broken").unwrap();
        assert_eq!(describe()["saved"], json!([]));
    }

    // The page shows the options the app would show, in file order, and
    // saves a choice only where the layout offers it, beside other settings.
    #[test]
    fn layout_options_are_shown_and_saved_as_the_app_reads_them() {
        let _guard = crate::testenv::isolated();
        crate::testenv::fresh_home();
        let home = super::super::home();
        fs::create_dir_all(home.join("layouts")).unwrap();
        fs::create_dir_all(home.join("mods/panel")).unwrap();
        let choice = |values: &[&str], default: &str| json!({"kind": "choice", "label": "Pick", "default": default, "choices": values.iter().map(|v| json!({"value": v, "label": v.to_uppercase()})).collect::<Vec<_>>()});
        let layout = json!({"type": "row", "options": {
            "compact": {"kind": "switch", "label": "Compact", "description": "Shorter labels.", "default": false},
            "gaps": {"kind": "choice", "label": "Gaps", "default": "off",
                "choices": [{"value": "off", "label": "Off"}, {"value": "on", "label": "On"}, {"value": "board", "label": "Board"}],
                "set": {"board": {"board": {"hidden": false}}, "on": {"panel": {"hidden": false}}}},
            "Bad": {"kind": "switch", "label": "Bad key", "default": true},
            "lone": choice(&["a"], "a"),
            "same": choice(&["a", "a"], "a"),
            "stray": choice(&["a", "b"], "c"),
            "slider": {"kind": "slider", "label": "Later", "default": 1},
        }, "children": [
            {"id": "board", "hidden": true, "content": {"mod": "board"}},
            {"id": "panel", "hidden": true, "content": {"mod": "panel"}},
        ]});
        fs::write(home.join("layouts/hc-options.json"), layout.to_string()).unwrap();
        fs::write(home.join("settings.json"), r#"{"zoom":1,"layouts":{"hc-options":{"gaps":"gone","old":1}}}"#).unwrap();
        let listed = || describe()["layouts"].as_array().unwrap().iter().find(|l| l["name"] == "hc-options").unwrap()["options"].clone();
        let options = listed();
        assert_eq!(options.as_array().unwrap().iter().map(|o| o["key"].as_str().unwrap()).collect::<Vec<_>>(), ["compact", "gaps"]);
        assert_eq!((&options[0]["default"], &options[0]["value"], &options[0]["choices"][1]["value"]), (&json!(false), &Value::Null, &json!(true)));
        assert_eq!(options[1]["value"], Value::Null, "a choice the layout no longer offers counts as none");
        assert_eq!((&options[1]["choices"][1]["needs"], &options[1]["choices"][2]["needs"]), (&json!([]), &json!(["board"])));
        let set = |values: Value| set_options("hc-options", values.as_object().unwrap());
        set(json!({"compact": true, "gaps": "on"})).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved, json!({"zoom": 1, "layouts": {"hc-options": {"gaps": "on", "old": 1, "compact": true}}}));
        assert_eq!((&listed()[0]["value"], &listed()[1]["value"]), (&json!(true), &json!("on")));
        for refused in [json!({"compact": "yes"}), json!({"gaps": "maybe"}), json!({"Bad": true}), json!({"nope": 1}), json!({"gaps": "board"})] {
            assert!(set(refused.clone()).is_err(), "{refused}");
        }
        set(json!({"compact": null, "gaps": null, "old": null})).unwrap();
        assert_eq!(fs::read_to_string(home.join("settings.json")).unwrap(), "{\n  \"zoom\": 1\n}\n", "emptied choices leave nothing to block a copy");
        fs::write(home.join("settings.json"), "{broken").unwrap();
        assert!(set(json!({"compact": true})).is_err());
        assert_eq!(fs::read_to_string(home.join("settings.json")).unwrap(), "{broken");
        crate::testenv::fresh_home();
    }
}
