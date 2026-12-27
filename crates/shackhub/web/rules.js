// SPDX-License-Identifier: GPL-3.0-or-later
// Rules without a name in the profile: what controllers show (`feedback`),
// automations and sync. Uses the helpers of app.js.
"use strict";

const rules = (() => {
  const SECTIONS = ["feedback", "automations", "sync"];
  const lists = {}; // section → rules, as they are in the file
  let open = null; // { section, index (null = new), rule, learn }

  const card = (section) => $(`[data-rules="${section}"]`);
  const body = (section) => $(".rules-body", card(section));
  const words = (s) => s.split(",").map((x) => x.trim()).filter(Boolean);
  const text = (x) => (typeof x === "string" ? x : JSON.stringify(x));
  const field = (label, name, value, attrs = "") =>
    `<label>${label} <input name="${name}" value="${esc(value ?? "")}" spellcheck="false" ${attrs}></label>`;
  const KEY = 'list="key-list" placeholder="radio.sdr.rx1.mode"';
  const when = (r) => field("Only while (optional)", "when", r.when, 'list="key-list" placeholder="var.shift or !var.shift"');

  // -------------------------------------------------------------- feedback
  const OUTPUTS = [["led", "Light of a button"], ["display", "Display"], ["bar", "LED ring or LED bar"], ["fader", "Motor fader"], ["meter", "Level meter (Mackie, X-Touch)"]];
  const LIT = [["", "the value is on"], ["==", "the value is"], ["!=", "the value is not"], [">", "the value is above"], ["<", "the value is below"], ["own", "a condition is true"]];
  const COLORS = ["", "red", "green", "yellow", "blue", "magenta", "cyan", "white", "black"];
  const controllers = () => Object.entries(app.profile?.surfaces || {}).filter(([, s]) => s.kind !== "web");
  function displays(surface) {
    const s = app.profile?.surfaces?.[surface] || {};
    if (s.kind === "streamdeck") return [...Array(32).keys()].map((n) => [`key${n}`, `Key ${n + 1}`]).concat([0, 1, 2, 3].map((n) => [`dial${n}`, `Dial ${n + 1}`]));
    if (s.profile === "xtouch-one") return [["lcd", "Display (two lines)"], ["segments", "Digits"]];
    if (["xtouch-universal", "mackie"].includes(s.profile)) return [1, 2, 3, 4, 5, 6, 7, 8].map((n) => [`scribble${n}`, `Display of channel ${n}`]).concat([["timecode", "Digits"], ["assignment", "Two digits"]]);
    return [];
  }
  // `key > 2`: what the form shows as "the value is above 2".
  function litBy(r) {
    const on = r.output.led?.on_when;
    if (!on) return ["", ""];
    const m = on.match(/^(\S+)\s*(==|!=|>|<)\s*("?)([^"]*)\3$/);
    return m && m[1] === r.key ? [m[2], m[4]] : ["own", on];
  }
  function feedbackForm(r) {
    const o = r.output, kind = OUTPUTS.map(([k]) => k).find((k) => o[k]) || "led", x = o[kind] || {};
    const from = [].concat(o.surface || [])[0] || controllers()[0]?.[0];
    const [lit, than] = litBy(r);
    const special = ["on_value", "off_value", "blink_value", "blink_channel"].some((k) => x[k] !== undefined);
    const shown = displays(from);
    if (typeof o.display === "string" && !shown.some(([k]) => k === o.display)) shown.unshift([o.display, o.display]);
    const number = x.note !== undefined ? ["note", x.note] : ["cc", x.cc];
    return `<label>Controller <select name="surface">${opts(controllers().map(([n]) => [n, n]), from)}</select></label>
      <label>Shows on <select name="kind">${opts(OUTPUTS, kind)}</select></label>
      <label data-r="display">Which display <select name="display">${opts(shown, o.display)}</select></label>
      <label data-r="led bar fader">Which one <span class="pair"><select name="by">${opts([["cc", "CC"], ["note", "Note"], ["pb", "Pitch bend"]], kind === "fader" && x.cc === undefined ? "pb" : number[0])}</select>
        <input name="number" type="number" min="0" max="127" value="${esc(number[1] ?? "")}">
        <button type="button" data-learn>Press it</button></span></label>
      <label data-r="led bar fader">MIDI channel <input name="channel" type="number" min="1" max="16" value="${esc(o.channel ?? "")}" placeholder="1"></label>
      <label data-r="meter">Channel <input name="strip" type="number" min="1" max="8" value="${esc(x.strip ?? 1)}"></label>
      <label data-r="led bar fader meter">Value ${`<input name="key" value="${esc(r.key ?? "")}" spellcheck="false" ${KEY}>`}</label>
      <label data-r="display" class="full">Text <input name="text" value="${esc(r.text ?? (r.key ? `{${r.key}}` : ""))}" spellcheck="false" placeholder="{radio.sdr.rx1.mode}|{radio.sdr.rx1.vfo.a.freq:freq}"></label>
      <p class="hint" data-r="display">Put a key from the <b>State</b> tab in braces. <code>|</code> starts the second line. <code>:freq</code>, <code>:int</code>, <code>:1</code> (one decimal) and <code>:db</code> format a number.</p>
      <label data-r="display led">Colour (displays, Stream Deck) <select name="color">${opts(COLORS.map((c) => [c, c || "the usual one"]), o.color || "")}</select></label>
      <label data-r="led">Lit while <span class="pair"><select name="lit">${opts(LIT, lit)}</select>
        <input name="than" value="${esc(than)}" spellcheck="false" list="key-list"></span></label>
      ${field("Blinks while (optional)", "blink", x.blink_when, 'list="key-list" placeholder="radio.sdr.tx.meter.swr > 2"').replace("<label>", '<label data-r="led">')}
      <label data-r="bar meter">Values from <span class="pair"><input name="min" type="number" step="any" value="${esc(x.min ?? 0)}"> to <input name="max" type="number" step="any" value="${esc(x.max ?? 1)}"></span></label>
      <label data-r="bar">Sent to the controller (optional) <span class="pair"><input name="out0" type="number" min="0" max="127" value="${esc(x.out_range?.[0] ?? "")}" placeholder="0"> to <input name="out1" type="number" min="0" max="127" value="${esc(x.out_range?.[1] ?? "")}" placeholder="127"></span></label>
      <label data-r="fader">Values from <span class="pair"><input name="lo" type="number" step="any" value="${esc(x.range?.[0] ?? 0)}"> to <input name="hi" type="number" step="any" value="${esc(x.range?.[1] ?? 1)}"></span></label>
      <label data-r="fader">Volume curve (dB, empty = linear) <input name="db" type="number" min="10" max="120" value="${esc(x.curve?.log?.range_db ?? "")}"></label>
      <label data-r="fader">Touch note (optional) <input name="touch" type="number" min="0" max="127" value="${esc(x.touch_note ?? "")}"></label>
      ${when(r)}
      <details data-r="led" class="wl-adv" ${special ? "open" : ""}><summary>Colours: pads that take another number for each colour</summary><div class="wl-adv-grid">
        ${[["on_value", "Number for on", 127], ["off_value", "Number for off", 0], ["blink_value", "Number for blinking", ""], ["blink_channel", "MIDI channel for blinking", ""]]
    .map(([k, l, p]) => field(l, k, x[k], `type="number" min="0" max="127" placeholder="${p}"`)).join("")}
      </div></details>`;
  }
  function readFeedback(f, was) {
    const kind = f.kind.value, num = (n) => (f[n].value === "" ? undefined : Number(f[n].value));
    const old = was.output[kind], keep = old && typeof old === "object" ? old : {};
    const output = { surface: [].concat(was.output.surface || []).length > 1 && was.output.surface.includes(f.surface.value) ? was.output.surface : f.surface.value };
    const r = { when: f.when.value.trim() || undefined, output };
    if (["led", "bar", "fader"].includes(kind) && num("channel")) output.channel = num("channel");
    if (kind === "display") {
      if (!f.display.value) throw "ShackHub doesn't know a display on this controller. Choose its type under Devices.";
      if (!f.text.value.trim()) throw "Enter a text";
      const plain = f.text.value.trim().match(/^\{([\w.$-]+)\}$/);
      // The digits show a frequency best from the key itself.
      if (plain && plain[1].endsWith("freq")) r.key = plain[1]; else r.text = f.text.value;
      Object.assign(output, { display: f.display.value, color: f.color.value || undefined });
      return r;
    }
    if (kind === "led" && f.color.value) output.color = f.color.value;
    r.key = f.key.value.trim();
    if (!r.key) throw "Enter the value to show, a key from the State tab";
    const by = f.by.value, which = by === "pb" ? {} : { [by]: num("number") };
    if (kind !== "meter" && by !== "pb" && num("number") === undefined) throw "Enter the number of the light, or press “Press it” and then the button";
    if ((kind === "led" || kind === "bar") && by === "pb") throw "Choose CC or Note";
    if ((kind === "bar" || kind === "fader") && by === "note") throw "Choose CC" + (kind === "fader" ? " or Pitch bend" : "");
    if (kind === "led") {
      const lit = f.lit.value, than = f.than.value.trim();
      if (lit && !than) throw "Enter what the value is compared with";
      const led = { ...which, on_when: !lit ? undefined : lit === "own" ? than : `${r.key} ${lit} ${than}`, blink_when: f.blink.value.trim() || undefined };
      for (const k of ["on_value", "off_value", "blink_value", "blink_channel"]) led[k] = num(k);
      output.led = led;
    } else if (kind === "fader") {
      const range = [num("lo") ?? 0, num("hi") ?? 1];
      output.fader = { ...keep, cc: undefined, ...which, range: range[0] === 0 && range[1] === 1 ? undefined : range, touch_note: num("touch") };
      if (num("db")) output.fader.curve = { log: { range_db: num("db") } };
      else if (keep.curve?.log) output.fader.curve = undefined;
    } else {
      output[kind] = { min: num("min") ?? 0, max: num("max") ?? 1, ...(kind === "meter" ? { strip: num("strip") || 1 } : which) };
      if (kind === "bar" && num("out0") !== undefined && num("out1") !== undefined) output.bar.out_range = [num("out0"), num("out1")];
    }
    return r;
  }
  function feedbackLine(r) {
    const o = r.output, kind = OUTPUTS.find(([k]) => o[k]);
    const x = o[kind?.[0]] || {};
    const which = kind?.[0] === "display" ? o.display : x.note !== undefined ? `note ${x.note}` : x.cc !== undefined ? `CC ${x.cc}` : x.strip ? `channel ${x.strip}` : "pitch bend";
    return [`${[].concat(o.surface).join(" + ")} · ${kind?.[1] || "?"} · ${which}`,
      [r.text ?? r.key, x.on_when && `lit while ${x.on_when}`, x.blink_when && `blinks while ${x.blink_when}`, r.when && `only while ${r.when}`]];
  }

  // ----------------------------------------------------------- automations
  const DO = [["set", "Set a value"], ["toggle", "Toggle on/off"], ["mqtt_publish", "Publish MQTT"], ["http_request", "HTTP request"], ["raw", "Send a raw command"], ["select", "Switch radio (selector)"]];
  const NEEDS = { mqtt_publish: "mqtt", http_request: "http" };
  function endpoints(kind) {
    return Object.entries(app.profile?.endpoints || {}).filter(([, e]) => !kind || e.kind === kind).map(([n]) => [n, n]);
  }
  function stepForm(a, i) {
    const [k, v] = Object.entries(a)[0];
    const known = DO.some(([d]) => d === k);
    const input = (label, name, value, attrs) => field(label, name, value, attrs);
    const fields = !known ? `<p class="hint">This one can only be changed in the Profile tab: <code>${esc(JSON.stringify(a))}</code></p>`
      : k === "set" ? input("Key", "key", v.key, KEY) + input("Value", "value", v.value, 'placeholder="2, or a formula such as = {var.x} + 1"')
      : k === "toggle" ? input("Key", "key", v, KEY)
      : k === "select" ? `<label>Selector <select name="name">${opts(Object.keys(app.profile?.selectors || {}).map((n) => [n, n]), v.name)}</select></label>` + input("Go to", "to", v.to, 'placeholder="next, prev or a choice"')
      : `<label>${k === "mqtt_publish" ? "Broker" : "Device"} <select name="endpoint">${opts(endpoints(NEEDS[k]), v.endpoint)}</select></label>`
        + (k === "mqtt_publish" ? input("Topic", "topic", v.topic, 'placeholder="shack/antenna/set"') + input("Message", "payload", v.payload, 'placeholder="1 or {radio.sdr.rx1.band}"')
          + `<label class="check"><input type="checkbox" name="retain" ${v.retain ? "checked" : ""}> Retain</label>`
          : k === "raw" ? input("Command", "command", v.command)
          : `<label>Method <select name="method">${opts(["POST", "GET", "PUT"].map((m) => [m, m]), v.method || "POST")}</select></label>` + input("Path", "path", v.path, 'placeholder="/api/relay/1"') + input("Body (optional)", "body", v.body));
    return `<fieldset class="step form-grid" data-step="${i}"><label>Do <select name="do">${opts(known ? DO : [[k, k], ...DO], k)}</select></label>${fields}
      <div class="btns"><button type="button" data-step-del="${i}">Remove step</button></div></fieldset>`;
  }
  function emptyStep(kind) {
    if (kind === "toggle") return { toggle: "" };
    const e = endpoints(NEEDS[kind])[0]?.[0] || "";
    return { [kind]: { set: { key: "", value: "" }, mqtt_publish: { endpoint: e, topic: "", payload: "" }, http_request: { endpoint: e, method: "POST", path: "" }, raw: { endpoint: e, command: "" }, select: { name: "", to: "next" } }[kind] };
  }
  function automationForm(r) {
    return `${field("Name", "title", r.name)}
      ${field("When this value changes", "on", r.on, KEY + " required")}
      ${field("To (optional, comma separated; empty = to anything)", "is", [].concat(r.is ?? []).join(", "), 'placeholder="20m, 15m"')}
      ${when(r)}
      <div class="steps">${r.do.map(stepForm).join("")}</div>
      <div class="btns"><button type="button" data-step-add>＋ Another step</button></div>`;
  }
  function readStep(el, was) {
    const g = (n) => $(`[name=${n}]`, el)?.value.trim() ?? "", k = g("do");
    if (!DO.some(([d]) => d === k)) return was;
    if (k === "toggle") return { toggle: g("key") };
    if (k === "set") return { set: { key: g("key"), value: g("value") } };
    if (k === "select") return { select: { name: g("name"), to: g("to") || "next" } };
    if (k === "raw") return { raw: { endpoint: g("endpoint"), command: g("command") } };
    if (k === "mqtt_publish") return { mqtt_publish: { endpoint: g("endpoint"), topic: g("topic"), payload: g("payload"), retain: !!$("[name=retain]", el)?.checked } };
    return { http_request: { endpoint: g("endpoint"), method: g("method") || "POST", path: g("path"), body: g("body") || undefined } };
  }
  const readSteps = (f, r) => $$("[data-step]", f).map((el, i) => readStep(el, r.do[i]));
  function readAutomation(f, was) {
    const is = words(f.is.value), steps = readSteps(f, was);
    for (const s of steps) {
      const [k, v] = Object.entries(s)[0];
      if ((k === "set" || k === "toggle") && !(k === "set" ? v.key : v)) throw "Enter the key to change";
      if (k === "set" && !v.value) throw "Enter the value to set";
      if (k === "mqtt_publish" && !v.topic) throw "Enter the topic";
      if (["mqtt_publish", "http_request", "raw"].includes(k) && !v.endpoint) throw "Add the broker or device under Devices first";
    }
    if (!steps.length) throw "Add a step";
    return { name: f.title.value.trim() || undefined, on: f.on.value.trim(), is: is.length > 1 ? is : is[0], when: f.when.value.trim() || undefined, do: steps };
  }
  const automationLine = (r) => [r.name || `When ${r.on} changes`, [`${r.on}${r.is ? ` becomes ${[].concat(r.is).join(" or ")}` : " changes"}`, r.when && `only while ${r.when}`, ...r.do.map(actionLabel)]];

  // ------------------------------------------------------------------ sync
  function syncForm(r) {
    const both = !!r.keys;
    return `<label>Direction <select name="way">${opts([["one", "One way"], ["both", "Both ways"]], both ? "both" : "one")}</select></label>
      ${field("From", "from", r.from, KEY).replace("<label>", '<label data-r="one">')}
      ${field("To (comma separated for several)", "to", [].concat(r.to ?? []).join(", "), KEY).replace("<label>", '<label data-r="one">')}
      <label data-r="both" class="full">Keys that stay the same, one per line <textarea name="keys" rows="3" spellcheck="false" placeholder="radio.sdr.rx1.mode&#10;radio.ftx1.rx1.mode">${esc((r.keys || []).join("\n"))}</textarea></label>
      ${when(r)}
      ${field("Formula (optional)", "formula", r.formula, 'placeholder="= value - 116000000"').replace("<label>", '<label data-r="one">')}
      <label>Other names, one per line (optional) <textarea name="map" rows="2" spellcheck="false" placeholder="SAM = AM">${esc(Object.entries(r.map || {}).map(([a, b]) => `${a} = ${b}`).join("\n"))}</textarea></label>`;
  }
  function readSync(f) {
    const map = {};
    for (const l of f.map.value.split("\n").filter((x) => x.trim())) {
      const m = l.match(/^\s*(.+?)\s*=\s*(.+?)\s*$/);
      if (!m) throw `“${l}”: write it like SAM = AM`;
      map[m[1]] = m[2];
    }
    const r = { when: f.when.value.trim() || undefined, map };
    if (f.way.value === "both") return { ...r, keys: f.keys.value.split("\n").map((x) => x.trim()).filter(Boolean) };
    const to = words(f.to.value);
    if (!f.from.value.trim() || !to.length) throw "Enter both keys";
    return { ...r, from: f.from.value.trim(), to: to.length > 1 ? to : to[0], formula: f.formula.value.trim() || undefined };
  }
  const syncLine = (r) => [r.keys ? r.keys.join(" ↔ ") : `${r.from} → ${[].concat(r.to).join(", ")}`, [r.formula, r.when && `only while ${r.when}`, r.map && Object.entries(r.map).map(([a, b]) => `${a} = ${b}`).join(", ")]];

  // ---------------------------------------------------------------- common
  const KINDS = {
    feedback: { add: "Add light or display", empty: "Nothing yet.", form: feedbackForm, read: readFeedback, line: feedbackLine, fresh: () => ({ key: "", output: { led: {} } }),
      ready: () => (controllers().length ? "" : "Add a controller under Devices first.") },
    automations: { add: "Add automation", empty: "No automations.", form: automationForm, read: readAutomation, line: automationLine, fresh: () => ({ on: "", do: [emptyStep("set")] }), ready: () => "" },
    sync: { add: "Add", empty: "Nothing is copied.", form: syncForm, read: readSync, line: syncLine, fresh: () => ({ from: "", to: "" }), ready: () => "" },
  };
  // Web panels keep theirs in the panel editor.
  const onPanel = (r) => [].concat(r.output?.surface || []).some((s) => app.profile?.surfaces?.[s]?.kind === "web");

  function draw(section) {
    const K = KINDS[section], el = body(section);
    const rows = (lists[section] || []).map((r, i) => {
      if (section === "feedback" && onPanel(r)) return "";
      const [title, more] = K.line(r);
      return `<div class="dev"><span class="dot up"></span><div class="title">${esc(title)}</div>
        <div class="btns"><button data-edit="${i}">Edit</button><button class="danger" data-del="${i}">Delete</button></div>
        <div class="why">${more.filter(Boolean).map((x) => esc(text(x))).join(" · ")}</div></div>`;
    }).join("");
    const stop = K.ready();
    el.innerHTML = `${rows ? `<div class="dev-list">${rows}</div>` : `<p class="muted">${K.empty}</p>`}
      ${stop ? `<p class="muted">${stop}</p>` : `<div class="btns"><button class="primary" data-add>＋ ${K.add}</button></div>`}
      <div class="rule-form"></div><div class="rule-msg"><span class="msg"></span></div>`;
  }
  function drawForm() {
    const { section, index, rule } = open, el = $(".rule-form", body(section));
    el.innerHTML = `<form class="form-grid" autocomplete="off">${KINDS[section].form(rule)}
      <div class="actions"><button class="primary">${index === null ? "Add" : "Save"}</button><button type="button" data-cancel>Cancel</button></div></form>`;
    fit();
  }
  // Show the fields that belong to the choices made.
  function fit() {
    const f = open && $("form", body(open.section));
    if (!f) return;
    const now = f.way?.value || f.kind?.value;
    $$("[data-r]", f).forEach((el) => el.classList.toggle("hidden", !el.dataset.r.split(" ").includes(now)));
    if (f.lit) f.than.classList.toggle("hidden", !f.lit.value);
  }
  function edit(section, index) {
    open = { section, index, rule: structuredClone(index === null ? KINDS[section].fresh() : lists[section][index]) };
    for (const s of SECTIONS) $(".rule-form", body(s))?.replaceChildren();
    drawForm();
    body(section).querySelector("form").scrollIntoView({ behavior: "smooth", block: "nearest" });
  }
  function say(section, ok, t) { setMsg($(".rule-msg span", body(section)), ok, t); }
  async function send(section, method, path, data) {
    const r = await api(method, `/api/rules/${section}${path}`, data);
    if (r.ok && r.data.ok) { open = null; await refreshProfile(); await load(section); say(section, true, "Saved"); return; }
    say(section, false, r.data?.message || String(r.data || "No answer from ShackHub"));
  }

  async function load(section) {
    const r = await api("GET", `/api/rules/${section}`);
    if (!r.ok) { body(section).textContent = r.data?.message || "Could not be read"; return; }
    const same = JSON.stringify(r.data) === JSON.stringify(lists[section]);
    lists[section] = r.data;
    // Somebody typing in the form keeps it.
    if (open?.section === section) return;
    if (!same || !body(section).children.length || section === "feedback") draw(section);
  }
  function changed() {
    if (app.me && app.me.role !== "admin") return;
    if ($("#tab-mappings").classList.contains("active")) load("feedback");
    if ($("#tab-rules").classList.contains("active")) { load("automations"); load("sync"); }
  }

  function listen(section) {
    const el = card(section);
    el.addEventListener("click", (e) => {
      const b = e.target.closest("button");
      if (!b) return;
      const f = $("form", el);
      if ("add" in b.dataset) edit(section, null);
      else if (b.dataset.edit) edit(section, Number(b.dataset.edit));
      else if (b.dataset.del) {
        const i = Number(b.dataset.del), was = lists[section][i];
        if (confirm(`Delete “${KINDS[section].line(was)[0]}”?`)) { open = null; send(section, "PUT", `/${i}`, { was }); }
      } else if ("cancel" in b.dataset) { open = null; draw(section); }
      else if ("learn" in b.dataset) { open.learn = true; b.textContent = "Press it now…"; }
      else if ("stepAdd" in b.dataset || b.dataset.stepDel) {
        // Keep what is typed so far.
        open.rule = { ...open.rule, name: f.title.value, on: f.on.value, is: words(f.is.value), when: f.when.value, do: readSteps(f, open.rule) };
        if (b.dataset.stepDel) open.rule.do.splice(Number(b.dataset.stepDel), 1); else open.rule.do.push(emptyStep("set"));
        drawForm();
      }
    });
    el.addEventListener("change", (e) => {
      const f = $("form", el);
      if (!open || !f) return;
      if (e.target.name === "do") {
        const i = Number(e.target.closest("[data-step]").dataset.step), kind = e.target.value;
        open.rule = { ...open.rule, name: f.title.value, on: f.on.value, is: words(f.is.value), when: f.when.value };
        open.rule.do = $$("[data-step]", f).map((s, n) => (n === i ? emptyStep(kind) : readStep(s, open.rule.do[n])));
        drawForm();
      }
      if (e.target.name === "surface") f.display.innerHTML = opts(displays(f.surface.value), f.display.value);
      fit();
    });
    el.addEventListener("submit", (e) => {
      e.preventDefault();
      let rule;
      try { rule = KINDS[section].read(e.target, open.rule); } catch (why) {
        if (typeof why !== "string") throw why;
        say(section, false, why); return;
      }
      if (open.index === null) send(section, "POST", "", rule);
      else send(section, "PUT", `/${open.index}`, { was: lists[section][open.index], rule });
    });
  }

  // "Press it": the light usually has the number of its button.
  function midi(ev) {
    if (!open?.learn) return;
    const f = $("form", body(open.section)).elements, m = ev.msg;
    const by = m.kind === "cc" ? "cc" : m.kind === "note_on" ? "note" : m.kind === "pitch_bend" ? "pb" : null;
    if (!by) return;
    open.learn = false;
    if ([...f.surface.options].some((o) => o.value === ev.surface)) f.surface.value = ev.surface;
    f.by.value = by;
    f.number.value = m.cc ?? m.note ?? "";
    f.channel.value = m.channel;
    $("[data-learn]", body(open.section)).textContent = "Press it";
  }

  // app.js calls start once its helpers are there.
  return { start: () => SECTIONS.forEach(listen), changed, midi };
})();
