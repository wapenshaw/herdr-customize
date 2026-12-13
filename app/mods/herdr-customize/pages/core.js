import { div } from "gpui-kit";
import { h_flex, v_flex, InputState } from "gpui-base";
import * as herdr from "herdr";
import { page, value, platform, reason, REPO, wsl } from "../lib.js";

const { theme } = herdr;

// An argument with a space (a -Command script) can't survive splitting, so such a list shows as JSON.
const formatArgs = args => args.some(a => /\s/.test(a)) ? JSON.stringify(args) : args.join(" ");

function parseArgs(text) {
  const trimmed = text.trim();
  if (trimmed.startsWith("[")) {
    try {
      const list = JSON.parse(trimmed);
      if (Array.isArray(list) && list.every(a => typeof a === "string")) return list.filter(Boolean);
    } catch {}
  }
  return trimmed.split(/\s+/).filter(Boolean);
}

const FRESH_COMMAND = "hc server restart --fresh";

// In WSL mode (app 0.1.19) the core, its files and hc live in the distro, out of
// the Windows program's reach: the screen goes through the app's exec("hc"),
// which runs the app's own core, and the program only reads and edits the text.
const REMOTE = ".config/herdr-core/config.toml";
const MAC_MARKER = "/System/Library/CoreServices/SystemVersion.plist";
const PROBE = String.raw`set -e; readlink "/proc/$1/exe"; tr '\0' '\n' < "/proc/$1/environ" | grep -E '^(HOME|XDG_CONFIG_HOME)=' || true`;
const READ = String.raw`[ -e "$1" ] || exit 3; cat -- "$1"`;
// Keeps the day's first copy of $1 as $1.$2, private like the program's own backups.
const BACKUP = String.raw`set -eu; b="$1.$2"
if [ -L "$b" ] || { [ -e "$b" ] && [ ! -f "$b" ]; }; then echo "$b is not a regular file" >&2; exit 1; fi
[ ! -e "$b" ] || exit 0
t=$(mktemp "$b.XXXXXX"); trap 'rm -f -- "$t"' EXIT
cat -- "$1" > "$t"; mv -f -- "$t" "$b"`;
// Another machine's file: replaced only if it still holds what was read ($3; $4 is
// 0 when there was none), through a private staging file given its mode and group.
const REMOTE_WRITE = String.raw`set -eu; f=$1 new=$2 expected=$3
stale() { echo "$f changed since Customize read it; open the page again before saving." >&2; exit 1; }
same() { printf '%s' "$expected" | cmp -s -- "$1" -; }
if [ "$4" = 0 ]; then
  if [ -e "$f" ] || [ -L "$f" ]; then stale; fi
  mkdir -p -- "$(dirname -- "$f")"; (set -C; printf '%s' "$new" > "$f"); exit 0
fi
[ -e "$f" ] && same "$f" || stale
t=$(readlink -f -- "$f")
[ -O "$t" ] || { echo "$t belongs to another user, which Customize can't keep" >&2; exit 1; }
sh -c "$6" sh "$f" "$5"
tmp=$(mktemp "$(dirname -- "$t")/.herdr-customize.XXXXXX"); trap 'rm -f -- "$tmp"' EXIT
printf '%s' "$new" > "$tmp"
if stat -c %a -- "$t" >/dev/null 2>&1; then mode=$(stat -c %a -- "$t") group=$(stat -c %g -- "$t"); else mode=$(stat -f %Lp -- "$t") group=$(stat -f %g -- "$t"); fi
chmod "$mode" "$tmp"; [ "$(id -g)" = "$group" ] || chgrp "$group" "$tmp"
same "$t" || stale
mv -f -- "$tmp" "$t"`;

// hc's JSON answer; hc prints an error's JSON on stderr.
async function hcJson(args, timeout) {
  const r = await herdr.exec("hc", [...args, "--json"], { timeout });
  try { return JSON.parse(r.code === 0 ? r.stdout : r.stderr); } catch { throw new Error(r.stderr.trim() || `hc ${args[0]} exited with ${r.code}`); }
}

// A file's exact text in the distro, or on machine; null when there is none.
async function shRead(path, machine) {
  const r = await herdr.exec("sh", ["-c", READ, "sh", path], { timeout: 30000, ...machine ? { on: machine } : {} });
  if (r.code === 3) return null;
  if (r.code !== 0) throw new Error(`${machine ?? "WSL"}: ${r.stderr.trim() || `could not read ${path}`}`);
  return r.stdout;
}

// The running core's binary, which may be named herdr-core, and the settings file
// its own environment points it to. A binary replaced since it started reads "(deleted)".
async function guestCore() {
  const status = await hcJson(["server", "status"], 10000);
  if (status.error || !Number.isInteger(status.pid)) throw new Error(status.error?.message ?? "The core in WSL did not report its process");
  const r = await herdr.exec("sh", ["-c", PROBE, "sh", String(status.pid)], { timeout: 10000 });
  if (r.code !== 0) throw new Error(r.stderr.trim() || "Could not read the core's environment in WSL");
  const [exe, ...lines] = r.stdout.split("\n");
  const env = Object.fromEntries(lines.filter(l => l.includes("=")).map(l => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]));
  const base = env.XDG_CONFIG_HOME || (env.HOME && `${env.HOME}/.config`);
  if (!base) throw new Error("The core in WSL has neither HOME nor XDG_CONFIG_HOME, so its settings file is unknown");
  return { exe: exe.endsWith(" (deleted)") ? null : exe, path: `${base}/herdr-core/config.toml` };
}

// Core 0.1.23 brings a kept terminal's program back only through these shells
// (herdr-core's platform/*_resume.rs); any other start-up comes back bare.
function resumes(windows, program, args) {
  if (windows) {
    // As Path::file_stem: PowerShell under any extension, in any case.
    const name = program.split(/[\\/]/).pop();
    const dot = name.lastIndexOf(".");
    return !program || (/^(pwsh|powershell)$/i.test(dot > 0 ? name.slice(0, dot) : name) && args.every(a => /^-no(logo|profile|exit)$/i.test(a)));
  }
  return !/^(bash|zsh|sh|dash|fish)$/.test(program.split("/").pop()) || args.every(a => ["-l", "-i", "-li", "-il", "--login"].includes(a));
}

// Whether version a is before version b, both dotted numbers like 0.1.18.
function older(a, b) {
  if (!a || !b) return false;
  const x = a.split(".").map(Number), y = b.split(".").map(Number);
  for (let i = 0; i < Math.max(x.length, y.length); i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) < (y[i] ?? 0);
  return false;
}

export default function create(app) {
  class Page {
    id = "core";
    title = "Core";
    init(cx) {
    this.core = null;
    this.machine = null;
    this.coreSel = "shell";
    this.coreInput = InputState.new({ placeholder: "" });
    this.shellArgs = InputState.new({ placeholder: "" });
    // Enter does not save: only the Save button writes.
    for (const input of [this.coreInput, this.shellArgs]) input.on("change", (_e, cx) => cx.notify());
    }

  // Copied in by hand, the screen can't find the program it runs.
  coreSetting() {
    return this.core?.settings.find(s => s.key === this.coreSel);
  }

  // The inputs start from the saved value; a shell splits into its program
  // and the arguments after it.
  pickCore(key, cx) {
    this.coreSel = key;
    const s = this.coreSetting();
    if (s?.key === "shell") {
      const argv = s.value ? JSON.parse(s.value) : [];
      this.coreInput.set_value(argv[0] ?? "");
      this.shellArgs.set_value(formatArgs(argv.slice(1)));
    } else this.coreInput.set_value(s?.value ?? "");
    this.focusPage();
    cx.notify();
  }

  // Arguments are split at spaces, or read as a JSON list when they start with [.
  coreText() {
    if (this.coreSel !== "shell") return value(this.coreInput);
    const program = value(this.coreInput);
    return program ? JSON.stringify([program, ...parseArgs(value(this.shellArgs))]) : "";
  }

  // The settings shown are this.machine's, or this computer's when it is null.
  on(args) {
    return this.machine ? [...args, "--machine", this.machine] : args;
  }

  pickMachine(name, cx) {
    if (name === this.machine) return;
    this.task(cx, `Reading ${name ?? "this computer"}'s settings`, wsl() ? () => this.guestView(name) : name ? ["core", "--machine", name] : ["core"], (data, cx) => {
      this.machine = name;
      this.core = data;
      this.pickCore(this.coreSel, cx);
    });
  }

  // An empty draft means the core's default: Save then removes the setting.
  saveCore(cx) {
    const s = this.coreSetting();
    if (!s) return;
    const text = this.coreText();
    if (!text) { if (s.value) this.resetCore(cx); return; }
    this.task(cx, `Saving ${s.title.toLowerCase()}`, wsl() ? () => this.guestSet(s.key, text) : this.on(["core-set", "--key", s.key, "--value", text]), (data, cx) => {
      this.core = data;
      this.notice = s.key === "restore_screen" ? "Restore screen saved; it applies at the next recovery." : `${s.title} saved; the core uses it the next time it needs it.`;
      this.pickCore(s.key, cx);
    });
  }

  resetCore(cx) {
    const s = this.coreSetting();
    this.task(cx, `Resetting ${s.title.toLowerCase()}`, wsl() ? () => this.guestSet(s.key, null) : this.on(["core-set", "--key", s.key, "--default"]), (data, cx) => {
      this.core = data;
      this.notice = `${s.title} is back to the default.`;
      this.pickCore(s.key, cx);
    });
  }

  // The distro's settings, or machine's as its hc reaches them, checked by the program.
  async guestView(machine) {
    this.guest = await guestCore();
    const args = ["core-guest", "--path", this.guest.path, ...machine ? ["--machine", machine] : [], ...this.guest.exe ? ["--hc", this.guest.exe] : []];
    try {
      const text = machine ? await shRead(REMOTE, machine) : await herdr.readTextFile(this.guest.path);
      if (text !== null) args.push("--text", text);
    } catch (e) { args.push("--read-error", reason(e)); }
    const shells = await shRead("/etc/shells", machine).catch(() => null);
    if (shells) args.push("--shells", shells);
    if (machine && await shRead(MAC_MARKER, machine).catch(() => null) !== null) args.push("--mac");
    const listed = await hcJson(["machine", "ls"], 10000).catch(() => null);
    if (listed && !listed.error) args.push("--machines", JSON.stringify(listed));
    return this.call(args);
  }

  // The program edits the text; the write runs where the file is and refuses a file
  // that changed since it was read. In the distro the app's own writer keeps its
  // permissions and owner. text null: the default.
  async guestSet(key, text) {
    const machine = this.machine;
    this.guest = await guestCore();
    const path = machine ? REMOTE : this.guest.path;
    const old = machine ? await shRead(path, machine) : await herdr.readTextFile(path);
    const edited = await this.call(["core-guest-apply", "--path", this.guest.path, ...machine ? ["--machine", machine] : [],
      ...old === null ? [] : ["--text", old], "--key", key, ...text === null ? ["--default"] : ["--value", text]]);
    const run = async (script, args, on) => {
      const r = await herdr.exec("sh", ["-c", script, "sh", ...args], { timeout: 30000, ...on ? { on } : {} });
      if (r.code !== 0) throw new Error(r.stderr.trim() || `Could not write ${path}`);
    };
    if (machine) await run(REMOTE_WRITE, [path, edited.text, old ?? "", old === null ? "0" : "1", edited.backup, BACKUP], machine);
    else {
      if (old !== null) await run(BACKUP, [path, edited.backup]);
      await herdr.writeTextFile(path, edited.text, old);
    }
    return this.guestView(machine);
  }

  async guestUpdate(machine) {
    const reply = await hcJson(["machine", "update", machine], 300000);
    if (reply.error) throw new Error(reply.error.message ?? "hc machine update failed");
    return this.guestView(machine);
  }

  updatesCard() {
    if (typeof herdr.updates !== "function") return null;
    const t = theme();
    const updates = herdr.updates();
    const commands = typeof herdr.commands === "function" ? herdr.commands() : [];
    const has = name => commands.some(command => command.name === name);
    // One column per program: its version, and a badge only when there is news.
    const column = (id, name, version, badge) => v_flex().id(id).gap(2).flex_none()
      .child(div().text_size(10.5).text_color(t.dim).child(name))
      .child(h_flex().gap(6).items_center().child(div().text_size(12.5).child(version ?? "unknown")).when(Boolean(badge), el => el.child(badge)));
    const ready = version => version ? this.badge(`${version} ready`, t.done) : null;
    // From app 0.1.21 only the auto mode downloads by itself; notify and off wait for Download.
    // available is only ever newer than ready, so both show and a newer one can replace it.
    const { available, downloading } = updates.app;
    const appBadges = [ready(updates.app.ready), downloading ? this.badge("downloading", t.working) : available ? this.badge(`${available} available`, t.working) : null].filter(Boolean);
    // hc machine update copies this computer's hc there, so it only moves an older core forward.
    const machines = (this.core?.machines ?? []).filter(m => m.state === "connected");
    const behind = machines.filter(m => older(m.version, updates.core.version));
    // A herd machine refuses hc machine update: only its own hc updates it.
    const herd = behind.filter(m => m.network).map(m => m.name);
    const checked = updates.check_failed ? "Last check failed" : updates.checked == null ? "Never checked" : `Checked ${new Date(updates.checked * 1000).toLocaleString()}`;
    const mode = updates.off_because ? `Updates off by ${updates.off_because}` : { notify: "Notify only", off: "Updates off" }[updates.mode];
    const row = h_flex().gap(20).items_center().flex_wrap()
      .child(div().text_size(13).font_semibold().child("Updates"))
      .child(column("updates-app", "App", updates.app.version, appBadges.length ? h_flex().gap(6).children(appBadges) : null))
      .child(column("updates-core", updates.core.managed ? `Core · ${updates.core.managed}` : "Core", updates.core.version, ready(updates.core.ready)))
      .when(Boolean(this.latest), el => el.child(column("updates-customize", "Customize", this.latest.version, this.latest.latest ? this.badge(`${this.latest.latest} available`, t.working) : null)))
      .children(machines.map(m => column(`updates-${m.name}`, m.name, m.version, behind.includes(m) ? this.badge("older", t.working) : null)))
      .child(div().flex_1())
      .child(div().text_size(11).text_color(t.dim).child(mode ? `${checked} · ${mode}` : checked))
      // Check also asks GitHub about herdr-customize, so it stays where the app can't check.
      .child(this.button("check-updates", "Check", (_e, cx) => {
        if (updates.checks !== false && has("app.check_updates")) herdr.run("app.check_updates");
        this.load(cx, ["latest", "--refresh"], data => { app.latest = data; });
      }))
      .when(Boolean(available && !downloading && has("app.download_update")), el =>
        el.child(this.button("download-app", `Download ${available}`, () => herdr.run("app.download_update"))))
      .when(Boolean(updates.core.ready && !updates.core.managed && has("app.update_core")), el =>
        el.child(this.button("update-core", "Update core", () => herdr.run("app.update_core"))))
      .when(Boolean(updates.app.ready && has("app.update")), el =>
        el.child(this.button("update-app", "Restart into update", () => herdr.run("app.update"))))
      .children(behind.filter(m => !m.network).map(m =>
        this.button(`update-${m.name}`, `Update ${m.name}`, (_e, cx) =>
          this.task(cx, `Updating ${m.name}'s core`, wsl() ? () => this.guestUpdate(m.name) : ["core-update-machine", "--machine", m.name], (data, cx) => {
            this.machine = m.name;
            this.core = data;
            this.notice = `${m.name} runs core ${updates.core.version} now; its terminals kept running.`;
            this.pickCore(this.coreSel, cx);
          }))));
    const news = this.latest?.latest;
    const command = this.latest?.command;
    return v_flex().gap(6).px(12).py(10).rounded(8).bg(t.surface).flex_none().child(row)
      .when(Boolean(updates.app.error), el => el.child(div().text_size(11.5).text_color(t.blocked).child(updates.app.error)))
      .when(Boolean(updates.core.error), el => el.child(div().text_size(11.5).text_color(t.blocked).child(updates.core.error)))
      .when(herd.length > 0, el => el.child(div().text_size(11.5).text_color(t.muted)
        .child(`To update ${herd.join(", ")}, run hc update in a terminal there: Herdr can't update the core of a machine in your herd from here.`)))
      .when(Boolean(news), el => el.child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(11.5).text_color(t.muted).child(command
          ? `herdr-customize ${news} is out. To update, close Customize and run this in ${platform() === "windows" ? "PowerShell" : "a terminal"}: ${command}`
          : `herdr-customize ${news} is out: ${REPO}/releases/latest`))
        .when(Boolean(command), row => row.child(this.button("copy-update", "Copy", (_e, cx) => { cx.write_to_clipboard(command); this.notice = "Copied the update command."; cx.notify(); })))));
  }

  corePage() {
    const t = theme();
    if (!this.core) return this.empty("Reading the core's settings…");
    const s = this.coreSetting();
    const hint = text => div().text_size(11).text_color(t.dim).child(text);
    const shown = x => x.key === "shell" ? JSON.parse(x.value).join(" ") : ["notes", "restore_screen"].includes(x.key) ? (x.value === "false" ? "off" : "on") : x.value;
    const rows = this.core.settings.map(x => h_flex().id(`core-${x.key}`).h(36).px(10).gap(10).items_center().rounded(6).cursor_pointer()
      .bg(x.key === this.coreSel ? t.selected : t.popover).hover(st => st.bg(t.hover))
      .on_click((_e, cx) => this.pickCore(x.key, cx))
      .child(div().w(130).flex_none().text_size(12.5).text_color(t.foreground).child(x.title))
      .child(div().flex_1().min_w(0).text_size(12).whitespace_nowrap().text_ellipsis().text_color(x.value ? t.muted : t.dim).child(x.value ? shown(x) : `default: ${x.default}`)));
    const detail = v_flex().flex_1().min_w(0).gap(10)
      .child(div().text_size(18).font_semibold().child(s.title))
      .child(div().text_size(12).text_color(t.muted).child(s.about));
    // A pick only fills the inputs; nothing is written until Save.
    if (s.key === "notes" || s.key === "restore_screen") {
      const on = value(this.coreInput) || (s.default === "on" ? "true" : "false");
      detail.child(h_flex().gap(6).children(this.segment(s.key, [["true", "On"], ["false", "Off"]], on, (v, cx) => { this.coreInput.set_value(v); cx.notify(); })));
    } else if (s.key === "shell") {
      // PowerShell is the core's default on Windows, with a hook that follows the
      // shell's folder, so picking it empties the inputs rather than naming it.
      const pickShell = argv => (_e, cx) => { this.coreInput.set_value(argv[0] ?? ""); this.shellArgs.set_value(formatArgs(argv.slice(1))); cx.notify(); };
      // In WSL mode this computer's core runs a Linux shell, with no PowerShell hook.
      const windowsHere = platform() === "windows" && !this.machine && !wsl();
      const powershell = windowsHere ? [this.chip("shell-default", "PowerShell (default)", !this.coreText(), pickShell([]))] : [];
      const program = value(this.coreInput).toLowerCase();
      const args = parseArgs(value(this.shellArgs));
      // Without the core's -Command hook, cd in the shell never reaches programs it starts.
      const hookLost = windowsHere && /(^|[\\/])(pwsh|powershell)(\.exe)?$/.test(program) && !args.some(a => /^-c(ommand)?$/i.test(a));
      // Only a core that can resume loses anything; an unknown version gets no warning.
      const coreVersion = this.machine ? this.core.machines.find(m => m.name === this.machine)?.version : herdr.updates?.()?.core?.version;
      const resumeLost = Boolean(coreVersion) && !older(coreVersion, "0.1.23") && !resumes(windowsHere, value(this.coreInput).trim(), args);
      detail.child(h_flex().gap(6).flex_wrap().children([...powershell, ...this.core.shells.map((sh, i) =>
        this.chip(`shell-${i}`, sh.name, this.coreText() === JSON.stringify(sh.argv), pickShell(sh.argv)))]))
        .child(v_flex().gap(5).child(this.label("Program"))
          .child(h_flex().gap(8).child(div().flex_1().min_w(0).child(this.input(this.coreInput)))
            .when(Boolean(herdr.pickFiles) && !this.machine, el => el.child(this.button("shell-choose", "Choose…", (_e, cx) => this.chooseProgram(cx)))))
          .child(hint(s.hint)))
        .child(v_flex().gap(5).child(this.label("Arguments")).child(this.input(this.shellArgs))
          .child(hint("Split at spaces, like --login -i for Git Bash. An argument that holds spaces shows the list as JSON, like [\"-NoLogo\", \"-Command\", \"...\"]; edit it in that form. Leave empty for none.")))
        .when(hookLost, el => el.child(div().text_size(11.5).text_color(t.working).child("Naming PowerShell here replaces the core's default start-up: new terminals no longer follow cd for the programs they start. Choose PowerShell (default) unless you need other arguments.")))
        .when(resumeLost, el => el.child(div().text_size(11.5).text_color(t.working).child(windowsHere
          ? "With this shell, a kept terminal comes back as a bare shell after a reboot or crash: core 0.1.23 brings its program back only through PowerShell (default), or PowerShell with no arguments besides -NoLogo, -NoProfile or -NoExit."
          : "With these arguments, a kept terminal comes back as a bare shell after a reboot or crash: core 0.1.23 brings its program back through bash, zsh, sh, dash or fish only when they get no arguments besides -l, -i, -li, -il or --login.")));
    } else {
      detail.child(v_flex().gap(5).child(this.input(this.coreInput)).child(hint(s.hint)).child(hint(`Default: ${s.default}`)));
    }
    const updates = this.updatesCard();
    // In WSL mode the Windows hc would restart a core the app doesn't use: name the
    // distro's own binary, or offer nothing when it was replaced since it started.
    const guestExe = wsl() ? this.guest?.exe : null;
    const fresh = !wsl() ? FRESH_COMMAND : guestExe && `${/^[\w@%+=:,./-]+$/.test(guestExe) ? guestExe : `'${guestExe.replaceAll("'", "'\\''")}'`} server restart --fresh`;
    return v_flex().flex_1().min_h(0).gap(10)
      .when(Boolean(updates), el => el.child(updates))
      .when(Boolean(fresh), el => el.child(h_flex().gap(8).items_center()
        .child(div().flex_1().text_size(11.5).text_color(t.muted).child(wsl()
          ? `To make new terminals take your shell's environment without ending programs, run ${fresh} in a ${wsl()} terminal outside Herdr.`
          : "To make new terminals take your shell's environment without ending programs, run hc server restart --fresh from a terminal outside Herdr."))
        .child(this.button("copy-fresh", "Copy", (_e, cx) => { cx.write_to_clipboard(fresh); this.notice = "Copied the restart command."; cx.notify(); }))))
      // A failed hc machine ls lists nothing; the picker stays while a machine is
      // picked, so the way back to this computer never disappears.
      .when(this.core.machines.length > 0 || Boolean(this.machine), el => el.child(h_flex().gap(6).flex_wrap().items_center()
        .child(div().text_size(11.5).text_color(t.muted).child("Settings of"))
        .child(this.chip("machine-here", "This computer", !this.machine, (_e, cx) => this.pickMachine(null, cx)))
        .children([...this.core.machines, ...this.machine && !this.core.machines.some(m => m.name === this.machine) ? [{ name: this.machine, state: "not listed" }] : []]
          .map(m => this.chip(`machine-${m.name}`, m.state === "connected" ? m.name : `${m.name} (${m.state.replaceAll("_", " ")})`, this.machine === m.name, (_e, cx) => this.pickMachine(m.name, cx))))))
      // hc machine login asks for a password or code, so it runs in a terminal of
      // its own; machine "" keeps it on this computer whatever space is shown.
      .children(this.core.machines.filter(m => m.login).map(m => h_flex().gap(8).items_center()
        .child(div().flex_1().text_size(11.5).text_color(t.working).child(`${m.name} needs a password or code before Herdr can reach it. Log in opens a space here that asks for it.`))
        .child(this.button(`login-${m.name}`, "Log in", () => this.closeAndRun("space.new", { name: `Log in to ${m.name}`, machine: "", argv: m.login })))))
      .child(this.split(420, [
      v_flex().id("core-settings").flex_1().min_h(0).overflow_y_scrollbar().gap(4).children(rows),
      div().text_size(11).text_color(t.dim).child(this.machine
        ? `Saved to ${this.core.path} through hc. That machine's core reads it each time it needs a setting.`
        : `Saved to ${this.core.path}${wsl() ? ` in WSL (${wsl()})` : ""}. The core reads it each time it needs a setting; screen restoration applies at the next recovery.`),
    ], detail
      .when(Boolean(this.core.error), el => el.child(div().text_size(11.5).text_color(t.blocked).child(this.core.error)))
      .when(!this.coreText() && Boolean(s.value), el => el.child(hint(`Save puts ${s.title.toLowerCase()} back to the default (${s.default}).`)))
      .child(h_flex().gap(8).mt(4)
        .child(this.button("core-save", "Save", (_e, cx) => this.saveCore(cx), { primary: true, enabled: this.coreText() !== (s.value ?? "") }))
        .when(Boolean(s.value) && Boolean(this.coreText()), el => el.child(this.button("core-default", `Use the default (${s.default})`, (_e, cx) => {
          this.coreInput.set_value("");
          this.shellArgs.set_value("");
          cx.notify();
        }))))));
  }

  // The picker shows this computer's files only, so a remote machine gets no button.
  chooseProgram(cx) {
    cx.spawn(async cx => {
      try {
        const files = await herdr.pickFiles({ prompt: "Use" });
        if (files?.[0]) this.coreInput.set_value(files[0]);
      } catch (e) { this.error = reason(e); }
      cx.notify();
    });
  }
  focus() { if (this.core && this.coreSel !== "notes" && this.coreSel !== "restore_screen") this.coreInput.focus(); else this.handle.focus(); }
  show(cx) { if (!this.core) this.load(cx, wsl() ? () => this.guestView(null) : ["core"], (data, cx) => { this.core = data; this.pickCore(this.coreSel, cx); }); }
  render() { return this.corePage(); }
  }
  return page(app, new Page());
}
