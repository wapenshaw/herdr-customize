import { div } from "gpui-kit";
import { h_flex, v_flex, InputState } from "gpui-base";
import { theme, shared, run } from "herdr";
import { page, value } from "../lib.js";

const FIELDS = [
  ["theme", "Theme", "Choose one theme or a light and dark pair."],
  ["font", "Terminal font", "Font family for terminals."],
  ["font_size", "Font size", "A positive size in pixels."],
  ["ui_font", "UI font", "Font family for the interface."],
  ["font_weight", "Font weight", "Integer from 100 to 900."],
  ["font_weight_bold", "Bold weight", "Integer from 100 to 900 for bold text; the nearest face is used."],
  ["terminal_padding", "Terminal padding", "A number or [vertical, horizontal]."],
  ["terminal_opacity", "Terminal opacity", "From 0 to 1."],
  ["veil", "Fade other panes", "From 0 to 1: how much the panes you're not in fade, such as 0.4. It goes in the tab block's pane frame."],
  ["terminal_line_height", "Line height", "From 0.8 to 2."],
  ["terminal_cell_width", "Cell width", "From 0.8 to 2."],
  ["terminal_scroll_speed", "Scroll speed", "From 0.1 to 5."],
  ["window_blur", "Window blur", "Blur the desktop behind the window where supported."],
  ["titlebar", "Title bar", "Use the system title bar or hide it."],
  ["terminal_menu", "Terminal menu", "A mod that replaces the terminal context menu."],
  ["toast", "Notifications", "A mod that shows notifications."],
  ["link_handlers", "Link handlers", "Mods handle terminal links in the order selected."],
];

export default function create(app) {
  class Page {
    id = "layouts";
    title = "Layouts";
    init() {
      this.data = null;
      this.view = "mine";
      this.selected = "";
      this.field = "theme";
      this.cloneName = InputState.new({ placeholder: "Name for your copy (optional)" });
      this.edit = InputState.new({ placeholder: "Value" });
      // Picks not saved yet, per layout and option; null puts one back to its default.
      // Maps, since a layout or option may be named like an Object.prototype member.
      this.optionDrafts = new Map();
    }
    current() { return this.data?.layouts.find(x => x.name === this.selected); }
    // expect: a layout the app was asked to make, missing from the last re-read when it failed.
    refresh(cx, expect) {
      this.load(cx, ["layouts"], (data, cx) => {
        this.data = data;
        if (!this.current()) this.selected = data.layouts[0]?.name ?? "";
        if (expect && !data.layouts.some(x => x.name === expect)) this.error = `The app did not make the copy ${expect}.`;
        this.pickField(this.field, cx);
      });
    }
    show(cx) { this.refresh(cx); }
    focus() {
      const mods = this.pages.mods;
      if (this.view === "community" && !mods.reviewed) mods.marketSearch.focus(); else this.handle.focus();
    }
    // The app acts on a request some seconds later, so the list is read again a few times.
    refreshSoon(cx, expect) {
      const delays = [1500, 3000, 5000, 8000, 12000];
      delays.forEach((ms, i) => cx.timer.after(ms, c => { if (this.view === "mine") this.refresh(c, i === delays.length - 1 ? expect : undefined); }));
    }
    community(cx) {
      const mods = this.pages.mods;
      this.view = "community";
      mods.topic = "layouts";
      mods.page = 1;
      mods.loadMarket(cx);
      this.focus();
      cx.notify();
    }
    // The saved value of the field as the input holds it: text as is, the rest as JSON.
    saved() {
      const current = this.current()?.root[this.field];
      return current == null ? "" : typeof current === "string" ? current : JSON.stringify(current);
    }
    // The input's value as the field holds it, read back from JSON where it is JSON.
    draft() {
      const text = value(this.edit);
      if (!/^[[{]/.test(text)) return text || null;
      try { return JSON.parse(text); } catch { return text; }
    }
    // Enter does not save: only the Save button writes.
    pickField(field, cx) {
      this.field = field;
      this.edit.release();
      this.edit = InputState.new({ placeholder: "Value", value: this.saved() });
      this.edit.on("change", (_e, cx) => cx.notify());
      cx.notify();
    }
    // An empty draft means the default: Save then removes the field.
    save(cx) {
      const layout = this.current();
      if (!layout?.personal || layout.error) return;
      const text = value(this.edit);
      if (!text) { if (this.saved()) this.reset(cx); return; }
      this.task(cx, "Saving layout", ["layout-set", "--name", layout.name, "--field", this.field, "--value", text], (data, cx) => {
        this.data = data;
        this.notice = "Layout saved.";
        this.pickField(this.field, cx);
      });
    }
    reset(cx) {
      const layout = this.current();
      if (!layout?.personal || layout.error) return;
      this.task(cx, "Resetting layout field", ["layout-set", "--name", layout.name, "--field", this.field, "--default"], (data, cx) => {
        this.data = data;
        this.notice = "Layout field removed.";
        this.pickField(this.field, cx);
      });
    }
    // What an option shows: the pick made here, else the saved choice, else the default.
    optionShown(layout, option) {
      const draft = this.optionDrafts.get(layout.name)?.get(option.key);
      return draft === undefined ? option.value ?? option.default : draft ?? option.default;
    }
    // The picks that differ from what settings.json holds.
    optionChanges(layout) {
      const drafts = this.optionDrafts.get(layout.name) ?? new Map();
      return Object.fromEntries(layout.options.filter(o => drafts.has(o.key))
        .filter(o => drafts.get(o.key) === null ? o.value != null : drafts.get(o.key) !== (o.value ?? o.default))
        .map(o => [o.key, drafts.get(o.key)]));
    }
    saveOptions(cx) {
      const layout = this.current();
      const values = this.optionChanges(layout);
      if (!Object.keys(values).length) return;
      this.task(cx, "Saving layout options", ["layout-options-set", "--name", layout.name, "--values", JSON.stringify(values)], (data, cx) => {
        this.data = data;
        this.optionDrafts.delete(layout.name);
        this.notice = `${layout.name}'s options saved; the app applies them at once.`;
        cx.notify();
      });
    }
    options(layout) {
      const t = theme();
      const pick = (option, choice) => (_e, cx) => {
        if (!this.optionDrafts.has(layout.name)) this.optionDrafts.set(layout.name, new Map());
        this.optionDrafts.get(layout.name).set(option.key, choice);
        cx.notify();
      };
      const rows = layout.options.map(option => {
        const shown = this.optionShown(layout, option);
        // A choice whose mods are missing can't be picked, as in Settings > Look.
        const choices = option.choices.map((c, i) => c.needs.length
          ? div().id(`layout-option-${option.key}-${i}`).px(9).py(4).rounded(6).flex_none().text_size(11.5).bg(t.surface).text_color(t.dim).child(`${c.label} (needs ${c.needs.join(", ")})`)
          : this.chip(`layout-option-${option.key}-${i}`, c.label, shown === c.value, pick(option, c.value)));
        return v_flex().gap(5)
          .child(h_flex().gap(8).items_center()
            .child(div().text_size(12.5).font_medium().child(option.label))
            .when(shown === option.default, el => el.child(div().text_size(11).text_color(t.dim).child("default"))))
          .when(Boolean(option.description), el => el.child(div().text_size(11.5).text_color(t.muted).child(option.description)))
          .child(h_flex().gap(5).flex_wrap().items_center().children(choices)
            .when(option.value != null && this.optionDrafts.get(layout.name)?.get(option.key) !== null, el =>
              el.child(this.chip(`layout-option-default-${option.key}`, "Use the default", false, pick(option, null)))));
      });
      return v_flex().gap(10)
        .child(this.heading("Options"))
        .child(div().text_size(11.5).text_color(t.dim).child(`The layout's own choices, the ones Settings > Look shows while it is active. They are saved in settings.json, not in the layout${layout.shipped ? ", so a built-in layout takes them too" : ""}, and apply at once.`))
        .children(rows)
        .child(h_flex().child(this.button("layout-options-save", "Save options", (_e, cx) => this.saveOptions(cx), { primary: true, enabled: Object.keys(this.optionChanges(layout)).length > 0 })));
    }
    mine() {
      const t = theme();
      if (!this.data) return this.empty("Reading layouts…");
      const layout = this.current();
      const active = shared("layout");
      const left = v_flex().id("layout-list").flex_1().min_h(0).overflow_y_scrollbar().gap(4)
        .children(this.data.layouts.map(row => h_flex().id(`layout-${row.name}`).h(36).px(10).gap(8).items_center().rounded(6).cursor_pointer()
          .bg(row.name === this.selected ? t.selected : t.popover).hover(s => s.bg(t.hover))
          .on_click((_e, cx) => { this.selected = row.name; this.pickField(this.field, cx); })
          .child(div().flex_1().min_w(0).text_size(12.5).child(row.name))
          .when(row.name === active, el => el.child(this.badge("Active", t.done)))
          .child(this.badge(row.shipped ? "Built in" : "Yours", t.muted))));
      if (!layout) return this.split(300, [left], this.empty("No layouts found."));
      const field = FIELDS.find(f => f[0] === this.field);
      const detail = v_flex().id("layout-detail").flex_1().min_w(0).h_full().overflow_y_scrollbar().gap(10)
        .child(h_flex().gap(10).items_center()
          .child(div().text_size(18).font_semibold().child(layout.name))
          .child(div().flex_1())
          .child(this.button("layout-switch", layout.name === active ? "In use" : "Switch to this layout", (_e, cx) => { run("layout.switch", { name: layout.name }); this.refreshSoon(cx); }, { primary: true, enabled: layout.name !== active })))
        .child(div().text_size(11.5).text_color(t.dim).child(layout.shipped ? `This one ships with the app and can't be edited${layout.options.length ? ", but its options can be set" : ""}. Make a copy to change its look.` : "Your layout. The settings below change its look; its inner structure is kept as it is."))
        .child(v_flex().gap(5).child(this.label("Make a copy to edit"))
          .child(h_flex().gap(8).child(div().flex_1().child(this.input(this.cloneName)))
            .child(this.button("layout-clone", "Make a copy", (_e, cx) => {
              // The app also refuses a name settings.json still holds layout choices for.
              const taken = new Set([...this.data.layouts.map(x => x.name), ...this.data.saved]);
              let name = value(this.cloneName);
              if (name && taken.has(name)) {
                this.error = this.data.layouts.some(x => x.name === name) ? `A layout named ${name} already exists.` : `Settings still hold choices for a layout named ${name}; pick another name.`;
                cx.notify();
                return;
              }
              for (let n = 2; !name; n++) {
                const free = n === 2 ? `${layout.name}-copy` : `${layout.name}-copy-${n - 1}`;
                if (!taken.has(free)) name = free;
              }
              run("layout.clone", { name: layout.name, as: name });
              this.notice = `Copy ${name} requested. The app switches to it and it shows in the list in a moment.`;
              this.refreshSoon(cx, name);
              cx.notify();
            }))));
      if (layout.error) detail.child(div().text_size(12).text_color(t.blocked).child(layout.error));
      if (layout.options.length > 0) detail.child(this.options(layout));
      if (layout.personal && !layout.error) {
        detail.child(this.heading("Settings"))
          .child(h_flex().gap(5).flex_wrap().children(FIELDS.map(([key, title]) => this.chip(`layout-field-${key}`, title, key === this.field, (_e, cx) => this.pickField(key, cx)))))
          .child(div().text_size(16).font_semibold().child(field[1]))
          .child(div().text_size(11.5).text_color(t.muted).child(field[2]));
        // A pick only fills the draft; nothing is written until Save.
        const draft = this.draft();
        const set = v => (_e, cx) => { this.edit.set_value(typeof v === "string" ? v : JSON.stringify(v)); cx.notify(); };
        if (this.field === "theme") {
          const pair = typeof draft === "object" && draft ? draft : { light: typeof draft === "string" ? draft : "paper", dark: typeof draft === "string" ? draft : "graphite" };
          detail.child(this.label("Single theme"))
            .child(h_flex().gap(5).flex_wrap().children(this.data.themes.map(name => this.chip(`theme-single-${name}`, name, draft === name, set(name)))));
          for (const side of ["light", "dark"]) detail.child(this.label(`${side === "light" ? "Light" : "Dark"} theme`))
            .child(h_flex().gap(5).flex_wrap().children(this.data.themes.map(name => this.chip(`theme-${side}-${name}`, name, typeof draft === "object" && draft?.[side] === name, set({ ...pair, [side]: name })))));
        } else if (["terminal_menu", "toast", "link_handlers"].includes(this.field)) {
          const list = Array.isArray(draft) ? draft : [];
          detail.child(h_flex().gap(5).flex_wrap().children(this.data.mods.map(name => this.chip(`layout-mod-${name}`, name, this.field === "link_handlers" ? list.includes(name) : draft === name, set(this.field === "link_handlers" ? (list.includes(name) ? list.filter(x => x !== name) : [...list, name]) : name)))));
          if (this.field === "link_handlers") detail.child(div().text_size(11).text_color(t.dim).child(`Order: ${list.join(", ") || "none"}`));
        } else if (["window_blur", "titlebar"].includes(this.field)) {
          const options = this.field === "window_blur" ? [["true", "On"], ["false", "Off"]] : [["system", "System"], ["none", "None"]];
          detail.child(h_flex().gap(5).children(this.segment("layout-choice", options, value(this.edit), (v, cx) => set(v)(null, cx))));
        } else {
          detail.child(this.input(this.edit));
        }
        if (!value(this.edit) && this.saved()) detail.child(div().text_size(11).text_color(t.dim).child(`Save removes ${field[1].toLowerCase()} from this layout, so it uses the default.`));
        detail.child(h_flex().gap(8)
          .child(this.button("layout-save", "Save", (_e, cx) => this.save(cx), { primary: true, enabled: value(this.edit) !== this.saved() }))
          .when(Boolean(this.saved() && value(this.edit)), el => el.child(this.button("layout-default", "Use the default", (_e, cx) => { this.edit.set_value(""); cx.notify(); }))));
      }
      return this.split(300, [left], detail);
    }
    render() {
      const t = theme();
      const mods = this.pages.mods;
      const body = this.view === "community" ? (mods.reviewed ? mods.reviewPanel() : mods.browse(true)) : this.mine();
      return v_flex().flex_1().min_h(0).gap(10)
        .when(!(this.view === "community" && mods.reviewed), el => el
          .child(div().text_size(12).text_color(t.muted).child("A layout is the whole arrangement of the window: sidebar, tab bar and terminal area, and the mods that draw them. Switching changes how Herdr looks and works; your terminals keep running."))
          .child(h_flex().gap(5).items_center()
            .children(this.segment("layouts-view", [["mine", "My layouts"], ["community", "Community gallery"]], this.view, (view, cx) => {
              if (view === "community") this.community(cx);
              else { this.view = "mine"; this.refresh(cx); this.focus(); cx.notify(); }
            }))
            .child(div().flex_1())
            .when(this.view === "community", el2 => el2.child(div().text_size(11).text_color(t.dim).child("The layouts on herdr.dev/gallery: GitHub repositories tagged herdr-layout. Review one to see its files before installing.")))))
        .child(body);
    }
  }
  return page(app, new Page());
}
