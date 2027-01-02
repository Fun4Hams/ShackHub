// SPDX-License-Identifier: GPL-3.0-or-later
// Panels tab: web panels with buttons, faders and displays. Loaded before
// app.js; uses its `app`, `$` and `fmtFreq`.
"use strict";

const panels = (() => {
  const ALIVE_MS = 500; // the bridge lets go after 2 s of silence
  const SEND_MS = 40; // at most this often while dragging
  let shows = {}; // panel -> control -> what the bridge says
  let name = null; // panel on screen
  let drawn = ""; // layout and rights on screen
  let visible = false;
  let online = false;
  let noteTimer = 0;
  let editor = null; // the panel editor, while it uses the grid
  const lost = []; // controls whose device is missing: { label, device }
  const views = new Map(); // control -> { el, show(s) }
  const decoders = new Map(); // control -> running FT8 decoder or skimmer
  // Opened as /panel/<name>: this panel alone, without the rest of the page.
  const only = document.querySelector("base")
    ? decodeURIComponent(location.pathname.replace(/\/$/, "").split("/").pop()) : null;
  if (only) { name = only; document.body.classList.add("panel-only"); }
  const held = new Map(); // control -> function that lets go
  let refusedWhy = ""; // why ShackHub closed the connection

  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  };

  // ---------------------------------------------------------- the profile
  function all() {
    const p = app.profile || {};
    const off = new Set(p.disabled || []);
    const out = {};
    for (const [n, s] of Object.entries(p.surfaces || {})) {
      if (s.kind === "web" && !off.has(n)) out[n] = { surface: s, mappings: p.mappings || [], feedback: p.feedback || [] };
    }
    const own = p.builtin_panel;
    if (own) out[own.name] = { surface: own.surface, mappings: own.mappings, feedback: own.feedback || [], builtin: true };
    return out;
  }
  function mapped(panel, control) {
    const of = (v, x) => (Array.isArray(v) ? v.includes(x) : v === x);
    return panel.mappings.filter((m) => of(m.input.surface, name) && m.input.control === control);
  }
  // A button with its own condition for the light, e.g. lit while on 40 m.
  const hasLight = (panel, control) => (panel.feedback || []).some((f) =>
    f.output.control === control && f.output.led && f.output.led.on_when);
  // The key a control sets, or else the one it shows.
  const keyShown = (maps, feedback, control) => maps[0]?.action?.set?.key
    ?? (feedback || []).find((f) => f.output.control === control && f.key)?.key ?? "";
  const transmits = (maps) => /\.tx\.(ptt|tune|cw)"|\.((cw|rtty|text)\.send|sound\.play)"/.test(JSON.stringify(maps.map((m) => m.action ?? m)));

  // ---------------------------------------------------------- the screen
  function screenKind() {
    if (innerWidth <= 600) return "phone"; // held sideways it has room for the wide one
    return matchMedia("(pointer: coarse)").matches && Math.min(innerWidth, innerHeight) <= 1100 ? "tablet" : "";
  }
  // Where the controls go on a kind of screen: { columns, controls: { id: { at, size } } }.
  function layoutOf(surface, kind) {
    const l = surface.layouts || {};
    return l[kind] || { columns: surface.grid?.columns ?? 12, controls: surface.controls || {} };
  }
  // About how wide a column is, in pixels.
  const cellOf = (kind, columns) => ({ phone: 350, tablet: 740 }[kind] ?? 960) / columns;
  window.addEventListener("resize", () => { if (online) draw(); });

  const full = () => document.fullscreenElement || document.webkitFullscreenElement;
  function fullScreen() {
    const e = document.documentElement;
    if (full()) (document.exitFullscreen || document.webkitExitFullscreen).call(document);
    else (e.requestFullscreen || e.webkitRequestFullscreen).call(e);
  }
  const canFull = document.fullscreenEnabled || document.webkitFullscreenEnabled;
  for (const t of ["fullscreenchange", "webkitfullscreenchange"]) {
    document.addEventListener(t, () => {
      document.body.classList.toggle("panel-only", !!only || (!!full() && visible));
      document.body.classList.toggle("panel-full", !!full() && visible);
      stayOn();
    });
  }
  // Keep the screen of a panel that stands alone from going dark. Browsers
  // allow it only over HTTPS and on the computer itself.
  let awake = null;
  async function stayOn() {
    const want = !document.hidden && document.body.classList.contains("panel-only");
    if (want && !awake && navigator.wakeLock) {
      awake = await navigator.wakeLock.request("screen").catch(() => null);
      awake?.addEventListener("release", () => { awake = null; });
    } else if (!want) awake?.release();
  }
  document.addEventListener("visibilitychange", stayOn);
  stayOn();

  // ---------------------------------------------------------- to the bridge
  function send(msg) {
    if (app.ws && app.ws.readyState === 1) app.ws.send(JSON.stringify(msg));
  }
  const input = (control, what) => send({ t: "panel", panel: name, control, ...what });
  function letGo() {
    for (const release of [...held.values(), ...down.values()]) release();
    down.clear();
  }
  const onScreen = () => visible && !document.hidden;
  setInterval(() => { if (onScreen() && online) send({ t: "alive" }); }, ALIVE_MS);
  document.addEventListener("visibilitychange", () => { if (document.hidden) letGo(); });
  window.addEventListener("pagehide", letGo);
  window.addEventListener("blur", letGo);

  // ---------------------------------------------------------- numbers
  function sUnits(dbm) {
    if (dbm > -72) return `S9+${Math.round(dbm + 73)}`;
    return `S${Math.max(0, Math.min(9, Math.round((dbm + 127) / 6)))}`;
  }
  function number(c, value) {
    if (typeof value !== "number") return value === undefined || value === null ? "–" : String(value);
    if (c.unit === "dBm" && c.type.endsWith("meter")) return sUnits(value);
    const [lo, hi] = c.range || [0, 1];
    if (!c.range && !c.unit) return Math.round(value * 100) + " %";
    const digits = Math.abs(hi - lo) <= 10 ? 1 : 0;
    return value.toFixed(digits) + (c.unit ? " " + c.unit : "");
  }

  // Wheel travel to notches. Touchpads send many small moves; turning back
  // starts afresh, so the first notch the other way always counts.
  function onWheel(e, turn) {
    let travel = 0;
    e.addEventListener("wheel", (ev) => {
      ev.preventDefault();
      if (travel * -ev.deltaY < 0) travel = 0;
      travel -= ev.deltaY;
      const n = Math.trunc(travel / 40);
      if (n) { travel -= n * 40; turn(n, ev.target); }
    }, { passive: false });
  }

  // Keys that turn a control up and down; `repeat`: again while held.
  function stepKeys(c, ctx, turn, repeat = true) {
    // Never for transmitting: only a button lets go of it with the key.
    if (!ctx.enabled || ctx.tx) return [];
    return [[c.key_up, 1], [c.key_down, -1]].filter(([k]) => k).map(([k, by]) => {
      let timer = 0;
      const run = (wait) => { turn(by); if (repeat) timer = setTimeout(() => run(110), wait); };
      return { name: k.toLowerCase(), press: () => run(450), release: () => clearTimeout(timer) };
    });
  }
  const KEY_SIGNS = { arrowup: "↑", arrowdown: "↓", arrowleft: "←", arrowright: "→", pageup: "PgUp", pagedown: "PgDn" };
  function keyTag(c) {
    const keys = [c.hotkey, c.key_down, c.key_up].filter(Boolean).map((k) => KEY_SIGNS[k.toLowerCase()] ?? k);
    return keys.length ? [el("kbd", "pc-key", keys.join(" "))] : [];
  }

  // ---------------------------------------------------------- controls
  function button(id, c, ctx) {
    const e = el("button", "pc pc-button");
    e.type = "button";
    const label = el("span", "pc-label", c.label ?? id);
    const text = el("span", "pc-text");
    e.append(label, text);
    if (c.type === "switch") e.classList.add("pc-switch");
    const release = () => {
      if (!held.delete(id)) return;
      e.classList.remove("down");
      input(id, { press: false });
    };
    const press = () => {
      if (held.has(id)) return;
      held.set(id, release);
      e.classList.add("down");
      input(id, { press: true });
    };
    if (ctx.enabled) {
      e.addEventListener("pointerdown", (ev) => {
        if (ev.button !== 0) return;
        e.setPointerCapture(ev.pointerId);
        press();
      });
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) e.addEventListener(t, release);
      // Keyboard: a short press. Not for transmitting, where a key press
      // that lands on the wrong button would key the radio.
      e.addEventListener("click", (ev) => { if (ev.detail === 0 && !ctx.tx) { press(); release(); } });
    }
    e.addEventListener("contextmenu", (ev) => ev.preventDefault());
    e.append(...keyTag(c));
    return {
      el: e,
      hotkeys: ctx.enabled && c.hotkey ? [{ name: c.hotkey.toLowerCase(), press, release }] : [],
      show(s) {
        // A button with a state has it in its color; on/off need no words.
        const plain = typeof s.value === "boolean" && /^(on|off|true|false)$/i.test(s.text ?? "");
        text.textContent = s.text === undefined || plain ? "" : s.text;
        e.classList.toggle("on", !!s.on && (ctx.light || typeof s.value === "boolean" || c.type === "switch"));
        e.classList.toggle("blink", !!s.blink);
      },
    };
  }

  // Fader and knob. A fader goes to where you click or tap; a knob, and a
  // fader you take by its handle, moves from where it is.
  const HANDLE = 12; // px, as in the stylesheet
  function slider(id, c, ctx) {
    const knob = c.type === "knob";
    const relative = ctx.maps.some((m) => m.control && m.control.kind === "relative");
    const upright = knob || c.size?.[1] > (c.size?.[0] ?? 1);
    const e = el("div", `pc pc-${c.type}${upright && !knob ? " upright" : ""}`);
    const value = el("span", "pc-value", "–");
    const track = el("div", "pc-track");
    track.append(el("i"));
    const head = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    e.append(head, track);
    let last = {}, pos, sent = 0, timer = 0, hold = 0, drag = null;
    const draw = (p) => { if (p !== undefined) e.style.setProperty("--pos", p); };
    const fromBridge = () => {
      pos = last.pos;
      draw(pos ?? 0);
      e.classList.toggle("unknown", pos === undefined && !relative);
      value.textContent = last.text && typeof last.value !== "number" ? last.text
        : c.range || c.unit ? number(c, last.value)
          : pos === undefined ? "–" : Math.round(pos * 100) + " %";
    };
    const flush = () => { timer = 0; sent = Date.now(); input(id, { value: pos }); };
    const move = (p) => {
      pos = Math.max(0, Math.min(1, p));
      draw(pos);
      const [lo, hi] = c.range || [0, 1];
      value.textContent = c.range ? number(c, lo + pos * (hi - lo)) : Math.round(pos * 100) + " %";
      // The radio's answers to the last moves must not pull it back.
      clearTimeout(hold);
      hold = setTimeout(() => { hold = 0; if (!drag) fromBridge(); }, 700);
      if (!timer) timer = setTimeout(flush, Math.max(0, SEND_MS - (Date.now() - sent)));
    };
    const turn = (n) => (relative ? input(id, { turn: n }) : move((pos ?? 0) + n * 0.02));
    if (ctx.enabled) {
      track.tabIndex = 0;
      track.setAttribute("role", "slider");
      track.setAttribute("aria-label", c.label ?? id);
      track.addEventListener("pointerdown", (ev) => {
        if (ev.button !== 0) return;
        track.setPointerCapture(ev.pointerId);
        drag = { at: upright ? -ev.clientY : ev.clientX, pos: pos ?? 0, steps: 0 };
        if (knob || relative) return;
        const box = track.getBoundingClientRect();
        const length = (upright ? box.height : box.width) - HANDLE;
        const at = (upright ? box.bottom - ev.clientY : ev.clientX - box.left) - HANDLE / 2;
        if (length <= 0 || (pos !== undefined && Math.abs(at - pos * length) <= HANDLE)) return;
        drag.moved = true;
        move(at / length);
        drag.pos = pos;
      });
      track.addEventListener("pointermove", (ev) => {
        if (!drag) return;
        const d = (upright ? -ev.clientY : ev.clientX) - drag.at;
        if (relative) {
          const steps = Math.trunc(d / 8);
          if (steps !== drag.steps) { input(id, { turn: steps - drag.steps }); drag.steps = steps; }
          return;
        }
        if (Math.abs(d) < 3 && !drag.moved) return;
        drag.moved = true;
        const length = knob ? 200 : (upright ? track.clientHeight : track.clientWidth) - HANDLE;
        move(drag.pos + d / Math.max(60, length));
      });
      for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) {
        track.addEventListener(t, () => { drag = null; if (!hold) fromBridge(); });
      }
      onWheel(e, (n) => turn(Math.max(-3, Math.min(3, n))));
      track.addEventListener("keydown", (ev) => {
        const n = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[ev.key];
        if (n) { ev.preventDefault(); turn(n); }
      });
    }
    head.append(...keyTag(c));
    return { el: e, hotkeys: stepKeys(c, ctx, turn), show(s) { last = s; if (!drag && !hold) fromBridge(); } };
  }

  const warnOf = (c) => c.warn ?? (c.unit === "dBm" ? -73 : Infinity);
  function meter(id, c) {
    const e = el("div", "pc pc-meter");
    const value = el("span", "pc-value", "–");
    const head = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    const track = el("div", "pc-track");
    track.append(el("i"));
    e.append(head, track);
    return {
      el: e,
      show(s) {
        e.style.setProperty("--pos", s.pos ?? 0);
        e.classList.toggle("warn", s.value >= warnOf(c));
        value.textContent = number(c, s.value);
      },
    };
  }

  // [position 0..1, text] of the numbers on a scale, and the small marks.
  function scale(c) {
    const [lo, hi] = c.range || [0, 1];
    const at = (v) => (v - lo) / (hi - lo);
    const inside = ([p]) => p > -1e-6 && p < 1 + 1e-6;
    if (c.unit === "dBm") {
      const big = [1, 3, 5, 7, 9].map((s) => [at(-127 + 6 * s), String(s)]);
      for (const o of [20, 40, 60]) big.push([at(-73 + o), "+" + o]);
      const small = [2, 4, 6, 8].map((s) => [at(-127 + 6 * s)]);
      for (const o of [10, 30, 50]) small.push([at(-73 + o)]);
      return { big: big.filter(inside), small: small.filter(inside) };
    }
    const percent = !c.range && !c.unit;
    const [a, b] = lo < hi ? [lo, hi] : [hi, lo];
    const raw = (b - a) / 5, ten = 10 ** Math.floor(Math.log10(raw));
    const step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw * 0.99);
    const big = [], small = [];
    for (let n = Math.ceil(a / step * 2 - 1e-6); n * step / 2 <= b + step * 1e-6; n++) {
      const v = n * step / 2;
      if (n % 2) small.push([at(v)]);
      else big.push([at(v), String(+(percent ? v * 100 : v).toPrecision(6))]);
    }
    return { big, small };
  }

  // A needle over a scale, like the meter of a radio.
  function analog(id, c) {
    const NS = "http://www.w3.org/2000/svg", SPAN = 96, R = 104, X = 110, Y = 126;
    const e = el("div", "pc pc-analog");
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "14 4 192 106");
    const add = (tag, attrs, text) => {
      const n = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      if (text !== undefined) n.textContent = text;
      svg.append(n);
      return n;
    };
    const point = (p, r) => {
      const a = ((p - 0.5) * SPAN * Math.PI) / 180;
      return [X + r * Math.sin(a), Y - r * Math.cos(a)].map((n) => n.toFixed(1));
    };
    const arc = (p, q, cls) => add("path", { class: cls,
      d: `M${point(p, R - 16)}A${R - 16} ${R - 16} 0 0 1 ${point(q, R - 16)}` });
    const [lo, hi] = c.range || [0, 1];
    const w = Math.max(0, Math.min(1, (warnOf(c) - lo) / (hi - lo)));
    arc(0, w, "arc");
    if (w < 1) arc(w, 1, "arc red");
    const red = (p) => (p > w - 1e-6 && w < 1 ? " red" : "");
    const mark = (p, r) => {
      const [x1, y1] = point(p, R - 16), [x2, y2] = point(p, r);
      add("line", { class: "mark" + red(p), x1, y1, x2, y2 });
    };
    const { big, small } = scale(c);
    for (const [p] of small) mark(p, R - 11);
    for (const [p, t] of big) {
      mark(p, R - 7);
      const [x, y] = point(p, R + 4);
      add("text", { class: red(p).trim(), x, y }, t);
    }
    const needle = add("line", { class: "needle", x1: X, y1: Y, x2: X, y2: Y - R + 12 });
    needle.style.transformOrigin = `${X}px ${Y}px`;
    const value = el("span", "pc-value", "–");
    const foot = el("div", "pc-head");
    foot.append(el("span", "pc-label", c.label ?? id), value);
    e.append(svg, foot);
    return {
      el: e,
      show(s) {
        // Rests just below the scale.
        const p = s.pos === undefined ? -0.03 : s.pos;
        needle.style.transform = `rotate(${((p - 0.5) * SPAN).toFixed(2)}deg)`;
        value.textContent = number(c, s.value);
      },
    };
  }

  // Every digit tunes by its own place: wheel over it, or swipe it up and
  // down. A tap picks it for the + and − buttons and the arrow keys; without
  // a picked digit those use the step of the mode.
  function frequency(id, c, ctx) {
    const e = el("div", "pc pc-frequency");
    const digits = el("div", "pc-digits", "–");
    e.append(digits);
    const works = ctx.enabled && ctx.maps.length > 0;
    const places = works && ctx.maps.some((m) => m.action && m.action.step);
    let spans = [], picked = null, drag = null;
    const pick = (place) => {
      picked = place;
      for (const s of spans) s.classList.toggle("picked", +s.dataset.place === picked && picked !== null);
    };
    const step = (n) => input(id, picked === null ? { turn: n } : { add: n * picked });
    const placeOf = (t) => (places && t instanceof Element && t.closest("[data-place]") ? +t.dataset.place : null);
    // At least 10 MHz places, so there is a digit to tune up to.
    const layout = (n) => {
      digits.textContent = "";
      spans = [];
      for (let i = n - 1; i >= 0; i--) {
        const s = el("span");
        s.dataset.place = 10 ** i;
        spans.push(s);
        digits.append(s);
        if (i && i % 3 === 0) digits.append(el("em", "", "."));
      }
      digits.style.setProperty("--n", n + Math.floor((n - 1) / 3));
      pick(picked);
    };
    if (places) {
      e.classList.add("places");
      digits.tabIndex = 0;
      digits.setAttribute("role", "spinbutton");
      digits.setAttribute("aria-label", c.label ?? "Frequency");
      digits.title = "Wheel or swipe on a digit to tune it, click to pick it for + and −";
      digits.addEventListener("pointerdown", (ev) => {
        const place = placeOf(ev.target);
        if (ev.button !== 0 || place === null) return;
        digits.setPointerCapture(ev.pointerId);
        drag = { place, y: ev.clientY, steps: 0 };
      });
      digits.addEventListener("pointermove", (ev) => {
        if (!drag) return;
        const n = Math.trunc((drag.y - ev.clientY) / 18);
        if (n === drag.steps) return;
        input(id, { add: (n - drag.steps) * drag.place });
        drag.steps = n;
        drag.moved = true;
      });
      digits.addEventListener("pointerup", () => {
        if (drag && !drag.moved) pick(picked === drag.place ? null : drag.place);
        drag = null;
      });
      for (const t of ["pointercancel", "lostpointercapture"]) digits.addEventListener(t, () => { drag = null; });
      digits.addEventListener("keydown", (ev) => {
        const i = spans.findIndex((s) => +s.dataset.place === picked);
        if (ev.key === "ArrowUp") step(1);
        else if (ev.key === "ArrowDown") step(-1);
        else if (ev.key === "ArrowLeft") pick(+spans[i < 0 ? spans.length - 1 : Math.max(0, i - 1)].dataset.place);
        else if (ev.key === "ArrowRight") pick(+spans[i < 0 ? 0 : Math.min(spans.length - 1, i + 1)].dataset.place);
        else if (ev.key === "Escape") pick(null);
        else return;
        ev.preventDefault();
      });
    }
    if (works) {
      const keys = el("div", "pc-keys");
      for (const [sign, by, what] of [["−", -1, "Down"], ["+", 1, "Up"]]) {
        const b = el("button", "", sign);
        b.type = "button";
        b.setAttribute("aria-label", what);
        let timer = 0;
        const stop = () => { clearTimeout(timer); timer = 0; };
        const run = (wait) => { step(by); timer = setTimeout(() => run(110), wait); };
        b.addEventListener("pointerdown", (ev) => {
          if (ev.button !== 0) return;
          b.setPointerCapture(ev.pointerId);
          stop();
          run(450);
        });
        for (const t of ["pointerup", "pointercancel", "lostpointercapture"]) b.addEventListener(t, stop);
        b.addEventListener("click", (ev) => { if (ev.detail === 0) step(by); });
        b.addEventListener("contextmenu", (ev) => ev.preventDefault());
        keys.append(b);
      }
      e.append(keys);
      onWheel(e, (n, target) => {
        const place = placeOf(target);
        if (place === null) step(Math.max(-10, Math.min(10, n)));
        else input(id, { add: Math.sign(n) * place });
      });
    }
    e.append(...keyTag(c));
    return {
      el: e,
      hotkeys: works ? stepKeys(c, ctx, step) : [],
      show(s) {
        if (typeof s.value !== "number") { digits.textContent = "–"; spans = []; return; }
        const hz = String(Math.max(0, Math.round(s.value)));
        const n = Math.max(8, hz.length);
        if (spans.length !== n) layout(n);
        const text = hz.padStart(n, "0");
        spans.forEach((d, i) => {
          if (d.textContent !== text[i]) d.textContent = text[i];
          d.classList.toggle("lead", i < n - hz.length);
        });
        digits.setAttribute("aria-valuenow", hz);
        digits.setAttribute("aria-valuetext", fmtFreq(s.value) + " Hz");
      },
    };
  }

  // One of several: a button for each choice, or a list where they don't fit.
  function selector(id, c, ctx) {
    const list = c.choices || [], names = list.map((v, i) => c.names?.[i] ?? v);
    const [w, h] = c.size || [1, 1], per = Math.max(1, Math.ceil(list.length / h));
    const longest = Math.max(1, ...names.map((n) => n.length));
    const e = el("div", "pc pc-selector");
    const label = el("span", "pc-label", c.label ?? id);
    const choose = (i) => input(id, { choose: list[i] });
    // Keys go round. Quick presses count on before the radio has answered.
    let now = -1, ahead = -1, timer = 0;
    const hotkeys = list.length ? stepKeys(c, ctx, (by) => {
      const from = ahead >= 0 ? ahead : now;
      ahead = from < 0 ? (by > 0 ? 0 : list.length - 1) : (from + by + list.length) % list.length;
      clearTimeout(timer);
      timer = setTimeout(() => { ahead = -1; }, 700);
      choose(ahead);
    }, false) : [];
    e.setAttribute("role", "group");
    e.setAttribute("aria-label", c.label ?? id);
    if (longest * 9 + 10 > (w * ctx.cell) / per) {
      const pick = el("select");
      pick.setAttribute("aria-label", c.label ?? id);
      names.forEach((n, i) => { const o = el("option", "", n); o.value = i; pick.append(o); });
      pick.disabled = !ctx.enabled;
      // Chosen with the mouse, the list must not keep the keyboard: the
      // panel's keys (PTT) would do nothing.
      let mouse = false;
      pick.addEventListener("pointerdown", () => { mouse = true; });
      pick.addEventListener("keydown", () => { mouse = false; });
      pick.addEventListener("change", () => { const i = pick.selectedIndex; pick.selectedIndex = now; choose(i); if (mouse) pick.blur(); });
      e.classList.add("listed");
      e.append(label, pick, ...keyTag(c));
      return { el: e, hotkeys, show(s) { now = s.choice ?? -1; pick.selectedIndex = now; } };
    }
    const box = el("div", "pc-choices");
    box.style.setProperty("--per", per);
    const all = names.map((n, i) => {
      const b = el("button", "", n);
      b.type = "button";
      b.disabled = !ctx.enabled;
      b.addEventListener("click", () => choose(i));
      box.append(b);
      return b;
    });
    e.title = c.label ?? id;
    if (w - per * 0.7 >= 1) e.append(label);
    e.append(box, ...keyTag(c));
    return {
      el: e,
      hotkeys,
      show(s) {
        now = s.choice ?? -1;
        all.forEach((b, i) => { b.classList.toggle("on", i === s.choice); b.setAttribute("aria-pressed", i === s.choice); });
      },
    };
  }

  // Edges of the filter beside the frequency, in Hz. In CW the frequency is
  // where the signal is, but Thetis gives the edges as tones: -850 to -350.
  function heardAt(low, high, mode, pitch) {
    const middle = (low + high) / 2;
    if (!/^CW/i.test(mode ?? "") || !(Math.abs(middle) >= 300)) return [low, high];
    const tone = pitch > 0 && low < Math.sign(middle) * pitch && Math.sign(middle) * pitch < high ? Math.sign(middle) * pitch : middle;
    return [low - tone, high - tone];
  }

  // The band the radio is on, with its segments: click or tap to tune.
  const USES = { cw: "CW", digital: "Digital", all: "All modes", beacon: "Beacons", satellite: "Satellite", fm: "FM" };
  const mhz = (khz) => (khz / 1000).toFixed(khz % 1 ? 4 : 3);
  let plan = null; // IARU region -> { source, bands }
  fetch("bandplan.json").then((r) => r.json()).then((p) => { plan = p.regions; for (const id of views.keys()) apply(id); }).catch(() => {});
  function bandMap(id, c, ctx) {
    const e = el("div", "pc pc-bandmap");
    const label = el("span", "pc-label", c.label ?? id), value = el("span", "pc-value", "–");
    const head = el("div", "pc-head"), track = el("div", "pc-band"), marks = el("div", "pc-ticks");
    head.append(label, value);
    e.append(head, track, marks);
    const needle = el("b");
    const region = app.profile?.iaru_region || 1;
    let band = null, at; // { name, lo, hi, segments }; kHz
    const find = (khz) => {
      for (const [name, segments] of Object.entries(plan?.[region]?.bands || {})) {
        const lo = segments[0][0], hi = segments[segments.length - 1][1];
        if (khz >= lo && khz <= hi) return { name, lo, hi, segments };
      }
      return null;
    };
    const part = (khz) => ((khz - band.lo) / (band.hi - band.lo)) * 100;
    const useOf = (khz) => USES[band.segments.find(([a, b]) => khz >= a && khz < b)?.[2]] ?? "";
    const say = (khz) => {
      value.textContent = khz === undefined ? "–"
        : band ? `${mhz(khz)} MHz ${useOf(khz)}` : `outside the bands of IARU region ${region}`;
    };
    function lay() {
      track.textContent = "";
      marks.textContent = "";
      e.classList.toggle("unknown", !band);
      label.textContent = [c.label ?? id, band?.name.replace(/(c?m)$/, " $1")].filter(Boolean).join(" ");
      if (!band) return;
      for (const [a, b, use] of band.segments) {
        const room = ((part(b) - part(a)) / 100) * (c.size?.[0] ?? 1) * ctx.cell;
        const s = el("i", use, USES[use].length * 7 + 4 < room ? USES[use] : "");
        s.style.left = part(a) + "%";
        s.style.width = part(b) - part(a) + "%";
        s.title = `${mhz(a)}–${mhz(b)} MHz: ${USES[use]}`;
        track.append(s);
      }
      for (const [name, m] of Object.entries(app.profile?.memories || {})) {
        const khz = m.freq / 1000;
        if (khz < band.lo || khz > band.hi) continue;
        const s = el("u");
        s.style.left = part(khz) + "%";
        s.dataset.khz = khz;
        s.title = `${name}: ${mhz(khz)} MHz`;
        track.append(s);
      }
      track.append(needle);
      const span = band.hi - band.lo, raw = span / Math.max(2, ((c.size?.[0] ?? 1) * ctx.cell) / 80);
      const ten = 10 ** Math.floor(Math.log10(raw)), step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw);
      for (let n = Math.ceil(band.lo / step - 1e-9); n * step <= band.hi + 1e-9; n++) {
        const t = el("span", "", String(+((n * step) / 1000).toFixed(4))), p = part(n * step);
        t.style.left = p + "%";
        if (p < 4) t.classList.add("first"); else if (p > 96) t.classList.add("last");
        marks.append(t);
      }
    }
    // The frequency under the pointer, as round as the pixels allow.
    const under = (ev) => {
      const spot = ev.target.closest?.("u");
      if (spot) return +spot.dataset.khz;
      const r = track.getBoundingClientRect(), per = (band.hi - band.lo) / r.width;
      const step = [0.01, 0.1, 0.5, 1, 5, 10, 50].find((s) => s >= per) ?? 100;
      const khz = band.lo + (ev.clientX - r.left) * per;
      return Math.max(band.lo, Math.min(band.hi, Math.round(khz / step) * step));
    };
    const tune = (khz) => input(id, { choose: String(Math.round(khz * 1000)) });
    if (ctx.enabled) {
      e.classList.add("works");
      track.tabIndex = 0;
      track.setAttribute("role", "slider");
      track.setAttribute("aria-label", (c.label ?? id) + ": tune within the band");
      track.addEventListener("pointermove", (ev) => { if (band && ev.pointerType === "mouse") say(under(ev)); });
      track.addEventListener("pointerleave", () => say(at));
      track.addEventListener("click", (ev) => { if (band) tune(under(ev)); });
      track.addEventListener("keydown", (ev) => {
        const n = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[ev.key];
        if (!n || !band) return;
        ev.preventDefault();
        tune(Math.max(band.lo, Math.min(band.hi, Math.round(at) + n)));
      });
    }
    return {
      el: e,
      show(s) {
        at = typeof s.value === "number" ? s.value / 1000 : undefined;
        const b = at === undefined ? null : find(at);
        if (b?.name !== band?.name || !track.firstChild) { band = b; lay(); }
        if (band) needle.style.left = part(at) + "%";
        track.setAttribute("aria-valuetext", at === undefined ? "" : mhz(at) + " MHz");
        if (!track.matches(":hover")) say(at);
      },
    };
  }

  // ---------------------------------------------------------- spectrum
  // Connections that bring rows, one per control. They outlast redrawing the
  // panel, but not looking away from it.
  const feeds = new Map(); // control -> { path, ws, seen, view, row, text }
  const spectra = new Set();
  function feed(id, path) {
    let f = feeds.get(id);
    if (f && f.path !== path) { f.ws.close(); f = null; }
    if (!f) {
      const url = new URL(path, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      const ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      const mine = f = { path, ws, ask() { if (ws.readyState === 1 && this.view) ws.send(this.view); } };
      ws.onopen = () => mine.ask();
      ws.onmessage = (e) => { if (typeof e.data === "string") mine.text?.(e.data); else mine.row?.(e.data); };
      // Tried again by the clock below, not at once.
      ws.onclose = () => setTimeout(() => { if (feeds.get(id) === mine) feeds.delete(id); }, 1500);
      feeds.set(id, f);
    }
    f.seen = Date.now();
    return f;
  }
  setInterval(() => {
    for (const s of spectra) {
      if (s.el.isConnected) s.drawn = true;
      else if (s.drawn) { spectra.delete(s); continue; }
      if (online && !document.hidden && s.el.offsetParent) s.tick();
    }
    for (const [id, f] of feeds) if (Date.now() - f.seen > 2500) { f.ws.close(); feeds.delete(id); }
  }, 500);

  // Spots from DX clusters, the latest last: one per cluster, call and band.
  const dx = new Map();
  let dxNews = 0;
  function spots(list, all) {
    if (all) dx.clear();
    for (const s of list) {
      const k = [s.cluster, s.call, s.band].join(" ");
      dx.delete(k);
      dx.set(k, { ...s, at: Date.now() - s.age * 1000 });
    }
    for (const k of dx.keys()) { if (dx.size <= 2000) break; dx.delete(k); }
    dxNews++;
  }
  // Stations a decoder on this page hears, by call. `tune` is where the radio
  // has to be to hear them.
  const near = new Map();
  const NEAR_MS = 90000;
  // Those within a piece of the spectrum, the latest first and each call once.
  function spotted([a, b]) {
    const p = app.profile || {}, off = new Set(p.disabled || []), now = Date.now(), found = new Map();
    for (const [k, s] of dx) {
      const c = p.endpoints?.[s.cluster], life = (c?.max_age_min ?? 30) * 60000;
      if (c?.kind !== "dx_cluster" || off.has(s.cluster)) continue;
      if (now - s.at > life) { dx.delete(k); continue; }
      const had = found.get(s.call);
      if (s.hz >= a && s.hz <= b && !(had?.at > s.at)) found.set(s.call, { ...s, old: (now - s.at) / life });
    }
    for (const [call, s] of near) {
      if (now - s.at > NEAR_MS) near.delete(call);
      else if (s.hz >= a && s.hz <= b) found.set(call, { ...s, old: (now - s.at) / NEAR_MS });
    }
    return [...found.values()].sort((x, y) => y.at - x.at);
  }

  // The signals around the radio's frequency, and how they were. Click to
  // tune.
  const zooms = {}; // control -> span in Hz, 0 = everything
  // The amateur bands, to find them in a wide picture (engine.rs has them too).
  const HAM = [[1.8, 2, "160"], [3.5, 4, "80"], [5.25, 5.45, "60"], [7, 7.3, "40"], [10.1, 10.15, "30"], [14, 14.35, "20"], [18.068, 18.168, "17"], [21, 21.45, "15"], [24.89, 24.99, "12"], [28, 29.7, "10"],
    [50, 54, "6"], [70, 71, "4"], [144, 148, "2"]].map(([a, b, m]) => [a * 1e6, b * 1e6, m + " m"]);
  function spectrum(id, c, ctx) {
    const works = ctx.enabled && ctx.maps.length > 0;
    const e = el("div", "pc pc-spectrum" + (works ? " works" : ""));
    const head = el("div", "pc-head"), value = el("span", "pc-value"), says = el("p", "pc-empty", "Waiting for the radio's signal");
    const zoomed = el("span", "pc-says"), tools = el("span", "pc-zoom");
    const box = el("div", "pc-scope"), line = el("canvas"), fall = el("canvas"), band = el("i"), needle = el("b"), marks = el("div", "pc-ticks"), heard = el("div", "pc-spots"), hams = el("div", "pc-hams");
    // A receiver of 8 bits gets more than it can take.
    const loud = el("span", "pc-says bad hidden", "Overload");
    loud.title = "Strong signals are too much for the receiver and hide weak ones. Turn its gain down, or use a filter or a smaller antenna.";
    // Left: everything the radio sends, right: 2 kHz.
    const slide = el("input");
    Object.assign(slide, { type: "range", min: 0, max: 100, step: 1, title: "Zoom" });
    slide.setAttribute("aria-label", "Zoom");
    slide.addEventListener("input", () => zoom(Number(slide.value)));
    slide.addEventListener("dblclick", () => { slide.value = 0; zoom(0); });
    // The radio keeps its signal data where they are and tunes within them.
    const still = el("button", "hidden", "CTUN");
    Object.assign(still, { type: "button", disabled: !works, title: "The spectrum stays where it is, only the tuned frequency moves" });
    const ctun = () => { const r = rx(); return r ? app.state.get(r[0] + "ctun") : undefined; };
    still.addEventListener("click", () => {
      const r = rx();
      if (editor || !r) return;
      api("PUT", "/api/state/" + encodeURIComponent(r[0] + "ctun"), ctun() !== true)
        .then((a) => { if (!a.ok) problem(a.data?.message || "CTUN could not be switched"); }, () => problem("No answer from ShackHub"));
    });
    tools.append(loud, still, zoomed, el("span", "pc-says word", "Zoom"), slide);
    head.append(el("span", "pc-label", c.label ?? id), value, tools);
    box.append(line, fall, hams, band, needle, heard, says);
    e.append(head, box, marks);
    const key = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const rx = () => key().match(/^radio\.([^.]+)\.rx(\d)\./);
    const mhz = (hz, d) => (hz / 1e6).toFixed(d);
    let at, view = null, full = null, smooth = null, floor = null, top = null, hover = null, colors = null, from = "", center;
    // A drag, and what the picture shall show since then. `reported` is
    // where the radio says it is, which comes late.
    let drag = null, goal = null, reported, held, rest = 0;

    const span = () => zooms[id] ?? 0;
    const NEAR = 2000;
    function zoom(v) {
      const all = full ? full[1] - full[0] : 192000;
      zooms[id] = v <= 0 || all <= NEAR ? 0 : all * (NEAR / all) ** (v / 100);
      center = at;
      ask();
    }
    // A middle for `w` Hz where the radio sends all of them.
    const inside = (hz, w) => Math.max(full[0] + w / 2, Math.min(full[1] - w / 2, hz));
    // Zoom in by `by`, and keep what is under the pointer there.
    function zoomAt(by, x) {
      if (!view || !full || drag?.moved) return;
      const all = full[1] - full[0], was = Math.min(all, span() || all), r = box.getBoundingClientRect(), p = (x - r.left) / r.width - 0.5;
      const hz = inside(span() ? center ?? at ?? 0 : 0, was) + p * was, w = Math.max(Math.min(NEAR, all), was / by);
      goal = null;
      place();
      zooms[id] = w >= all * 0.999 ? 0 : w;
      center = inside(hz - p * w, w);
      ask();
    }
    // Keep the picture still while the frequency is well inside of it.
    function ask() {
      const f = feeds.get(id);
      if (!f) return;
      const w = span();
      if (!goal && at !== undefined && (center === undefined || (at !== held && Math.abs(at - center) > w * (ctun() === true ? 0.5 : 0.4)))) center = at;
      held = at;
      const bins = Math.max(16, Math.min(2048, Math.round(box.clientWidth * Math.min(devicePixelRatio || 1, 2))));
      const v = JSON.stringify({ center: center ?? 0, span: w, bins, mirror: !!c.mirror });
      if (v !== f.view) { f.view = v; f.ask(); }
    }
    // Colors of the waterfall, from the stylesheet: --fall-0 (nothing) to
    // --fall-4 (strong).
    function palette() {
      const s = getComputedStyle(e), g = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
      const run = g.createLinearGradient(0, 0, 256, 0);
      for (let i = 0; i < 5; i++) run.addColorStop(i / 4, s.getPropertyValue("--fall-" + i).trim() || ["#000", "#124", "#28c", "#fd4", "#f42"][i]);
      g.canvas.width = 256; g.canvas.height = 1;
      g.fillStyle = run;
      g.fillRect(0, 0, 256, 1);
      colors = new Uint32Array(g.getImageData(0, 0, 256, 1).data.buffer);
    }
    // During a drag the picture moves at once; the radio's data follow.
    function place() {
      let px = 0;
      if (goal && view) {
        const w = view[1] - view[0], off = ((view[0] + view[1]) / 2 - goal.hz) / w;
        const there = !drag && reported === at && (Math.abs(off) < 0.005 || Date.now() - goal.at > 600);
        if (there || (!drag && Date.now() - goal.at > 2000)) {
          // The radio did not go there, or not all the way.
          const lost = reported !== at;
          goal = null;
          at = reported;
          if (lost && ctun() !== true) { center = at; ask(); }
          marker();
        } else px = off * box.clientWidth;
      }
      e.style.setProperty("--slide", px + "px");
    }
    const part = (hz) => ((hz - view[0]) / (view[1] - view[0])) * 100;
    function marker() {
      const on = view && at !== undefined, c = ctun();
      still.classList.toggle("hidden", c === undefined);
      loud.classList.toggle("hidden", app.state.get(`${rx()?.[0]}overload`) !== true);
      still.setAttribute("aria-pressed", c === true);
      box.setAttribute("aria-valuetext", at === undefined ? "" : mhz(at, 5) + " MHz");
      if (hover === null) say();
      needle.classList.toggle("hidden", !on || (!goal && (at < view[0] || at > view[1])));
      band.classList.toggle("hidden", !on);
      if (!on) return;
      needle.style.left = part(at) + "%";
      const r = rx(), lim = (k) => Number(app.state.get(`${r?.[0]}filter.${k}`));
      const cut = (p) => (goal ? p : Math.max(0, Math.min(100, p))), [low, high] = heardAt(lim("low"), lim("high"), app.state.get(`${r?.[0]}mode`), app.state.get(`radio.${r?.[1]}.cw.pitch`));
      const a = cut(part(at + low)), b = cut(part(at + high));
      band.classList.toggle("hidden", !(b > a));
      band.style.left = a + "%";
      band.style.width = b - a + "%";
    }
    function scale() {
      marks.textContent = hams.textContent = "";
      if (!view) return;
      const w = view[1] - view[0], raw = w / Math.max(2, box.clientWidth / 90), ten = 10 ** Math.floor(Math.log10(raw));
      const step = ten * [1, 2, 5, 10].find((k) => k * ten >= raw), digits = Math.max(0, Math.min(6, 6 - Math.floor(Math.log10(step))));
      for (let hz = Math.ceil(view[0] / step) * step; hz <= view[1]; hz += step) {
        const t = el("span", "", mhz(hz, Math.max(2, digits))), p = part(hz);
        if (p < 4 || p > 96) continue;
        t.style.left = p + "%";
        marks.append(t);
      }
      if (w > 3e6) for (const [a, b, name] of HAM) {
        const p = part(a), q = part(b);
        if (q < 0 || p > 100) continue;
        const t = el("s", "", name);
        t.style.left = p + "%";
        t.style.width = q - p + "%";
        hams.append(t);
      }
      zoomed.textContent = w >= 1e6 ? `${+(w / 1e6).toFixed(2)} MHz` : `${+(w / 1000).toFixed(1)} kHz`;
      const all = full ? full[1] - full[0] : w;
      slide.disabled = all <= NEAR;
      if (document.activeElement !== slide) slide.value = span() && all > NEAR ? Math.round(100 * Math.log(all / span()) / Math.log(all / NEAR)) : 0;
    }
    // Calls in as many rows as fit above the waterfall. Where there is no
    // room the latest win; the others are only a mark.
    let news = "";
    function calls() {
      if (c.hide_spots) return;
      const w = box.clientWidth, ROW = 16;
      const now = view ? [...view, w, line.clientHeight, dxNews, Date.now() / 10000 | 0].join() : "";
      if (now === news) return;
      news = now;
      heard.textContent = "";
      if (!view) return;
      const rows = Array.from({ length: Math.max(1, Math.floor((line.clientHeight - 6) / ROW)) }, () => []);
      for (const s of spotted(view).slice(0, 300)) {
        const x = (part(s.hz) / 100) * w, wide = s.call.length * 7.3 + 10, left = Math.max(0, Math.min(w - wide, x - wide / 2));
        const y = rows.findIndex((r) => r.every(([a, b]) => left > b + 2 || left + wide < a - 2));
        const m = el("u");
        m.style.left = x + "px";
        m.style.opacity = 1 - 0.6 * s.old;
        if (y < 0) { m.className = "bare"; m.spot = s; heard.append(m); continue; }
        rows[y].push([left, left + wide]);
        m.style.top = (y + 1) * ROW + "px";
        const t = el("span", "pc-spot", s.call);
        Object.assign(t.style, { left: left + "px", top: y * ROW + 1 + "px", width: wide + "px", opacity: m.style.opacity });
        t.spot = s;
        heard.append(m, t);
      }
    }
    heard.addEventListener("contextmenu", (ev) => {
      if (!ev.target.spot || editor) return;
      ev.preventDefault();
      lookUp(ev.target.spot.call, rx()?.[1] ?? "", ev.target);
    });
    const fits = (cv, w, h) => { if (cv.width === w && cv.height === h) return false; cv.width = w; cv.height = h; return true; };
    function row(data) {
      const [a, b, lo, hi] = new Float64Array(data, 0, 4), bins = new Uint8Array(data, 32), n = bins.length;
      full = [lo, hi];
      says.classList.add("hidden");
      const ratio = Math.min(devicePixelRatio || 1, 2), height = Math.max(1, Math.round(fall.clientHeight * ratio)), g = fall.getContext("2d");
      const moved = !view || view[0] !== a || view[1] !== b, fresh = fall.width !== n || fall.height !== height;
      if (moved || fresh) {
        // Take the past along to where it belongs now.
        const old = document.createElement("canvas"), was = view;
        if (was && fall.width && fall.height) { old.width = fall.width; old.height = fall.height; old.getContext("2d").drawImage(fall, 0, 0); }
        if (!fits(fall, n, height)) g.clearRect(0, 0, n, height);
        if (old.width && was) {
          const per = n / (b - a), same = old.width === n && Math.abs(was[1] - was[0] - (b - a)) < 1;
          // By whole points, or it would blur a little with every step.
          const to = (was[0] - a) * per + (same ? rest : 0), x = same ? Math.round(to) : to;
          rest = same ? to - x : 0;
          g.drawImage(old, 0, 0, old.width, old.height, x, 0, same ? n : (was[1] - was[0]) * per, old.height);
          smooth = same && smooth ? Float32Array.from(bins, (v, i) => smooth[i - x] ?? v) : null;
        } else { smooth = null; rest = 0; }
        view = [a, b];
        scale();
        marker();
        calls();
      }
      place();
      if (!smooth) smooth = Float32Array.from(bins);
      else for (let i = 0; i < n; i++) smooth[i] += (bins[i] - smooth[i]) * 0.4;
      // Noise in the dark, the strongest signals near the top; both slowly.
      const sorted = Uint8Array.from(bins).sort(), low = sorted[n * 0.3 | 0], high = Math.max(low + 55, sorted[n - 1] + 6);
      const first = floor === null;
      floor = first ? low : floor + (low - floor) * 0.05;
      top = first ? high : top + (high - top) * (high > top ? 0.3 : 0.02);
      if (!colors) palette();
      const down = Math.max(1, Math.round(ratio)), img = g.createImageData(n, down), px = new Uint32Array(img.data.buffer);
      for (let i = 0; i < n; i++) {
        const v = colors[Math.max(0, Math.min(255, ((bins[i] - floor + 2) / (top - floor) * 255) | 0))];
        for (let y = 0; y < down; y++) px[y * n + i] = v;
      }
      g.drawImage(fall, 0, 0, n, height - down, 0, down, n, height - down);
      g.putImageData(img, 0, 0);

      const h = Math.max(1, Math.round(line.clientHeight * ratio)), l = line.getContext("2d");
      if (!fits(line, n, h)) l.clearRect(0, 0, n, h);
      const y = (v) => h - 2 - Math.max(0, Math.min(1, (v - floor + 6) / (top - floor + 6))) * (h - 6);
      l.beginPath();
      for (let i = 0; i < n; i++) l.lineTo(i + 0.5, y(smooth[i]));
      l.strokeStyle = getComputedStyle(line).color;
      l.lineWidth = ratio;
      l.stroke();
      l.lineTo(n, h); l.lineTo(0, h);
      l.globalAlpha = 0.18; l.fillStyle = l.strokeStyle; l.fill(); l.globalAlpha = 1;
    }
    function text(t) {
      says.textContent = t;
      says.classList.toggle("hidden", !t);
      if (!t) return;
      view = full = smooth = floor = top = drag = goal = null;
      at = reported;
      place();
      line.width = line.width; fall.width = fall.width;
      marker(); scale(); calls();
    }
    // The step chosen on this panel; none, or "Auto": 0.
    const chosen = () => (ctx.steps && Number(app.state.get(STEP_KEY))) || 0;
    // To the chosen step, or as round as the pixels allow.
    const tidy = (per) => chosen() || ([10, 50, 100, 500, 1000, 5000].find((s) => s >= per) ?? 10000);
    const under = (ev) => {
      if (ev.target.spot) return ev.target.spot.tune ?? ev.target.spot.hz;
      const r = box.getBoundingClientRect(), per = (view[1] - view[0]) / r.width, step = tidy(per);
      return Math.round((view[0] + (ev.clientX - r.left) * per) / step) * step;
    };
    // What is under the mouse, or else where the radio is tuned.
    const say = (s) => {
      value.classList.toggle("tuned", hover === null);
      value.textContent = hover === null ? (at === undefined ? "" : mhz(at, 5) + " MHz") : `${s ? s.call + " " : ""}${mhz(hover, 5)} MHz`
        + (s ? ` · ${[s.text, s.by && "de " + s.by].filter(Boolean).join(" ")} · ${Math.round((Date.now() - s.at) / 60000)} min ago` : "");
    };
    box.addEventListener("wheel", (ev) => {
      if (Math.abs(ev.deltaY) <= Math.abs(ev.deltaX)) return;
      ev.preventDefault();
      zoomAt(Math.exp(-Math.max(-100, Math.min(100, ev.deltaY * (ev.deltaMode ? 30 : 1))) / 400), ev.clientX);
    }, { passive: false });
    // Two fingers zoom.
    const fingers = new Map();
    let apart = 0;
    const width = () => { const [a, b] = [...fingers.values()]; return Math.max(20, Math.abs(a - b)); };
    box.addEventListener("pointerdown", (ev) => {
      if (ev.pointerType !== "touch") return;
      if (ev.isPrimary) fingers.clear();
      fingers.set(ev.pointerId, ev.clientX);
      if (fingers.size === 2) apart = width();
    });
    box.addEventListener("pointermove", (ev) => {
      if (!fingers.has(ev.pointerId)) return;
      fingers.set(ev.pointerId, ev.clientX);
      if (fingers.size !== 2) return;
      const now = width(), [a, b] = [...fingers.values()];
      zoomAt(now / apart, (a + b) / 2);
      apart = now;
    });
    for (const n of ["pointerup", "pointercancel"]) box.addEventListener(n, (ev) => fingers.delete(ev.pointerId));
    box.addEventListener("pointermove", (ev) => { if (drag?.moved) return; hover = view && ev.pointerType === "mouse" ? ev.target.spot?.hz ?? under(ev) : null; say(ev.target.spot); });
    box.addEventListener("pointerleave", () => { hover = null; say(); });
    if (works) {
      const tune = (hz) => input(id, { choose: String(Math.round(hz)) });
      // Take the band along: what was under the pointer stays there, and the
      // radio tunes, but not more often than it can follow. With CTUN only
      // the frequency moves, or, away from it, the piece that is shown.
      let timer = 0, sent, swallow = false, pressed = 0;
      const busy = () => { const r = rx(); return !!r && ["ptt", "tune", "cw"].some((k) => app.state.get(`radio.${r[1]}.tx.${k}`) === true); };
      const go = () => { timer = 0; if (drag?.to !== undefined && drag.to !== sent) { sent = drag.to; tune(sent); } ask(); };
      function settle() {
        if (!drag) return;
        const d = drag;
        if (d.moved) {
          clearTimeout(timer);
          go();
          at = d.to ?? at;
          goal.at = Date.now();
          marker();
          setTimeout(place, 650);
          setTimeout(place, 2050);
        }
        drag = null;
        box.classList.remove("drags");
      }
      box.addEventListener("pointerdown", (ev) => {
        swallow = false;
        pressed = ev.clientX;
        if (!ev.isPrimary) { swallow = true; return settle(); }
        if (ev.button || !view || at === undefined || busy()) return;
        const near = [needle, band].some((n) => {
          const r = n.getBoundingClientRect(), more = ev.pointerType === "mouse" ? 8 : 22;
          return r.width && ev.clientX > r.left - more && ev.clientX < r.right + more;
        });
        drag = { id: ev.pointerId, x: ev.clientX, moved: false, how: ctun() !== true ? "band" : near ? "needle" : span() ? "view" : "jump" };
      });
      box.addEventListener("pointermove", (ev) => {
        if (!drag || ev.pointerId !== drag.id) return;
        if (!drag.moved) {
          if (Math.abs(ev.clientX - drag.x) < 6) return;
          // From here on, so that it does not jump by those few pixels.
          Object.assign(drag, { moved: true, x: ev.clientX, at, mid: goal?.hz ?? (view[0] + view[1]) / 2, per: (view[1] - view[0]) / box.clientWidth });
          swallow = true;
          sent = undefined;
          box.setPointerCapture(ev.pointerId);
          box.classList.add("drags");
        }
        if (busy()) return settle();
        const step = tidy(drag.per);
        let by = Math.max(1 - drag.at, (drag.x - ev.clientX) * drag.per);
        if (drag.how === "view") {
          by = inside(drag.mid + by, view[1] - view[0]) - drag.mid;
        } else {
          if (drag.how === "band") at = drag.at + by;
          else {
            const r = box.getBoundingClientRect(), x = ev.clientX - r.left;
            at = drag.how === "jump" ? view[0] + x * drag.per : drag.at - by;
            at = Math.max(view[0], Math.min(view[1], at));
            by = 0;
          }
          hover = drag.to = Math.max(step, Math.round(at / step) * step);
          say();
        }
        goal = { hz: drag.mid + by, at: Date.now() };
        if (span()) center = goal.hz;
        marker();
        place();
        if (!timer) timer = setTimeout(go, 80);
      });
      for (const n of ["pointerup", "pointercancel", "lostpointercapture"]) box.addEventListener(n, (ev) => {
        // A finger belongs to what it touched first; that loses it to the box.
        if (ev.pointerId === drag?.id && (n !== "lostpointercapture" || ev.target === box)) settle();
      });
      box.addEventListener("click", (ev) => {
        // Also where nothing was dragged, as during a transmission.
        if (view && !swallow && Math.abs(ev.clientX - pressed) < 6) {
          if (ev.target.spot) callChosen(ev.target.spot.call, rx()?.[1] ?? "");
          tune(under(ev));
        }
        swallow = false;
      });
      box.tabIndex = 0;
      box.setAttribute("role", "slider");
      box.setAttribute("aria-label", (c.label ?? id) + ": tune with the arrow keys");
      box.addEventListener("keydown", (ev) => {
        const n = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[ev.key];
        if (ev.key === "+" || ev.key === "-") { ev.preventDefault(); zoom(ev.key === "+" ? -1 : 1); }
        if (!n || at === undefined) return;
        ev.preventDefault();
        const step = chosen() || 100;
        tune(Math.round(at / step + n) * step);
      });
    }
    const self = {
      el: e,
      show(s) {
        const was = at;
        reported = typeof s.value === "number" ? s.value : undefined;
        if (goal) return place();
        at = reported;
        if (at === was) return;
        ask();
        marker();
      },
      watches: (k) => k.startsWith("var.") || k.includes(".filter.") || k.endsWith(".ctun") || k.endsWith(".overload"),
      again: marker,
      tick() {
        const r = rx();
        if (!r) return text("Choose which radio this shows");
        const path = `api/spectrum/${encodeURIComponent(r[1])}/${r[2]}`;
        if (from && from !== path) { center = undefined; text("Waiting for the radio's signal"); }
        from = path;
        const f = feed(id, path);
        f.row = row;
        f.text = text;
        ask();
        calls();
      },
    };
    spectra.add(self);
    return self;
  }

  // ---------------------------------------------------------- sound
  // Receive audio, one player per control. Unlike the spectrum it goes on
  // while you look at something else. AudioWorklet would need HTTPS, so
  // short buffers are lined up one after the other.
  const players = new Map(); // control -> player
  // Opus takes a tenth of the bandwidth. Browsers have it only over HTTPS;
  // on this computer itself there is no need to compress.
  const here = /^(localhost|127\.|\[::1\])/.test(location.hostname);
  const OPUS = { codec: "opus", sampleRate: 48000, numberOfChannels: 1 };
  async function opus(what, codec) {
    if (codec === "full" || (here && codec !== "opus")) return false;
    const can = !!window[what] && await window[what].isConfigSupported({ ...OPUS, bitrate: 24000 }).then((r) => !!r.supported, () => false);
    if (!can && codec === "opus") problem("This browser has no Opus here, so the sound is uncompressed. " + (isSecureContext ? "A newer browser may have it" : "It needs HTTPS"));
    return can;
  }
  const WAITING = "Waiting for the radio's sound";
  const loudness = {
    get(id) { try { return Number(localStorage.getItem("shackhub.audio." + name + "." + id) ?? 50); } catch { return 50; } },
    set(id, v) { try { localStorage.setItem("shackhub.audio." + name + "." + id, v); } catch { /* private mode */ } },
  };
  function player(id, source, codec, changed) {
    // Has to happen in the click, or the browser stays silent.
    const Context = window.AudioContext || window.webkitAudioContext;
    try { if (navigator.audioSession) navigator.audioSession.type = "playback"; } catch { /* only on Apple's */ }
    const tell = (t) => { const was = p.why; p.why = t; if (t !== was) changed(t); };
    const ctx = new Context({ latencyHint: "interactive" }), gain = ctx.createGain(), ear = ctx.createAnalyser();
    // The level bar shows what the radio sends, whatever the volume here.
    ear.fftSize = 2048;
    ear.connect(gain);
    gain.connect(ctx.destination);
    ctx.resume();
    let ws = null, path = "", timer = 0, over = false;
    let end = 0, lead = 0.12, calm = 0, slow = 0, phase = 0, last = 0;
    // The radio's clock is never quite this computer's: play a touch faster
    // or slower, so that the delay stays the same.
    let decoder = null, stamp = 0;
    function unpack(data) {
      const rate = new DataView(data).getUint32(0, true);
      if (rate) return play(rate, Float32Array.from(new Int16Array(data, 4), (v) => v / 32768));
      if (decoder?.state !== "configured") {
        decoder = new AudioDecoder({
          output(a) {
            const s = new Float32Array(a.numberOfFrames);
            a.copyTo(s, { planeIndex: 0, format: "f32-planar" });
            a.close();
            if (!over) play(a.sampleRate || OPUS.sampleRate, s);
          },
          error() { decoder = null; },
        });
        decoder.configure(OPUS);
      }
      decoder.decode(new EncodedAudioChunk({ type: "key", timestamp: stamp, data: new Uint8Array(data, 4) }));
      stamp += 20000;
    }
    function play(rate, s) {
      const sr = ctx.sampleRate;
      if (ctx.state !== "running") { end = 0; return; }
      const now = ctx.currentTime;
      let ahead = end - now;
      if (ahead < 0.005) { // ran dry: start again with a little more in hand
        if (end) { lead = Math.min(0.6, lead * 1.5); calm = now; }
        end = Math.ceil((now + lead) * sr) / sr;
        ahead = lead;
        slow = lead;
        phase = 0; last = 0;
      } else if (ahead > lead + 0.5) return; // far too much after a hiccup
      if (now - calm > 30 && lead > 0.12) { lead = Math.max(0.12, lead * 0.85); calm = now; }
      slow += (ahead - slow) * 0.05;
      const step = (rate / sr) * (1 + Math.max(-0.005, Math.min(0.005, (slow - lead) * 0.05)));
      const out = new Float32Array(Math.max(0, Math.ceil((s.length - phase) / step)));
      let n = 0;
      // `phase` counts from the last sample of the packet before.
      for (; phase < s.length; phase += step) {
        const i = Math.floor(phase), a = i ? s[i - 1] : last;
        out[n++] = a + (s[i] - a) * (phase - i);
      }
      phase -= s.length;
      last = s[s.length - 1];
      if (!n) return;
      const b = ctx.createBuffer(1, n, sr), src = ctx.createBufferSource();
      b.getChannelData(0).set(out.subarray(0, n));
      src.buffer = b;
      src.connect(ear);
      src.start(end);
      end = Math.round((end + n / sr) * sr) / sr;
    }
    async function connect() {
      clearTimeout(timer);
      if (over) return;
      if (ws) { ws.onclose = ws.onmessage = null; ws.close(); ws = null; }
      const to = source();
      path = to;
      if (!to) return tell("Choose which radio this plays");
      const url = new URL(to, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      if (await opus("AudioDecoder", codec)) url.searchParams.set("codec", "opus");
      if (over || path !== to || ws) return;
      ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      ws.onmessage = (e) => { if (typeof e.data === "string") tell(e.data); else unpack(e.data); };
      // Keep the reason if there was one.
      ws.onclose = () => { tell(p.why || "No connection to ShackHub"); timer = setTimeout(connect, 1500); };
    }
    const p = {
      why: WAITING, // why it is silent, if it is
      // 50 % is as the radio sends it; the ear wants a curve.
      volume(v, mute) { gain.gain.setTargetAtTime(mute ? 0 : (v / 50) ** 2, ctx.currentTime, 0.015); },
      check() { if (source() !== path) connect(); },
      stop() { over = true; clearTimeout(timer); clearInterval(meter); if (ws) { ws.onclose = ws.onmessage = null; ws.close(); } if (decoder?.state === "configured") decoder.close(); ctx.close(); players.delete(id); },
    };
    const wave = new Float32Array(ear.fftSize);
    let top = 0;
    const meter = setInterval(() => {
      if (ctx.state !== "running") return;
      ear.getFloatTimeDomainData(wave);
      top = wave.reduce((m, v) => Math.max(m, Math.abs(v)), top * 0.8);
      views.get(id)?.level?.(top);
    }, 50);
    players.set(id, p);
    connect();
  }
  const silence = (keep = () => false) => {
    for (const [id, p] of [...players]) if (!keep(id)) p.stop();
    if (mic && !keep(mic.id)) mic.stop();
    for (const [id, d] of [...decoders]) if (!keep(id)) d.stop();
    for (const [id, d] of [...recordings]) if (!keep(id)) d.stop();
    if (![...views.values()].some((v) => v.tapes)) deck?.stop();
  };

  // -50 dB to full scale.
  const bar = (i, top) => {
    i.style.width = Math.max(0, Math.min(100, 100 + 40 * Math.log10(top || 1e-9))) + "%";
    i.classList.toggle("over", top > 0.97);
  };

  function audio(id, c, ctx) {
    const e = el("div", "pc pc-audio"), b = el("button", "", "Listen"), info = el("span", "pc-value"), vol = el("input");
    const head = el("div", "pc-head"), row = el("div", "pc-sound"), side = el("div", "pc-gain"), level = el("i");
    b.type = "button";
    Object.assign(vol, { type: "range", min: 0, max: 100, step: 1 });
    vol.setAttribute("aria-label", (c.label ?? id) + ": volume in this browser");
    vol.title = "Volume in this browser";
    vol.value = loudness.get(id);
    head.append(el("span", "pc-label", c.label ?? id), info);
    side.append(vol, level);
    row.append(b, side);
    e.append(head, row);
    const rx = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\.rx(\d)\./);
    const source = () => { const r = rx(); return r ? `api/audio/${encodeURIComponent(r[1])}/${r[2]}` : ""; };
    // The receiver is silent then, or you would hear yourself.
    const sending = () => { const r = rx(); return !!r && ["ptt", "tune"].some((k) => app.state.get(`radio.${r[1]}.tx.${k}`) === true); };
    function draw() {
      const p = players.get(id), why = p?.why, tx = sending();
      p?.volume(Number(vol.value), tx);
      e.classList.toggle("on", !!p && !why);
      b.textContent = p ? "Stop" : "Listen";
      b.setAttribute("aria-pressed", !!p);
      info.textContent = !p ? "" : why ? "…" : tx ? "TX" : "On";
      info.title = why || "";
      if (!p || tx) bar(level, 0);
    }
    b.addEventListener("click", () => {
      if (editor) return;
      const p = players.get(id);
      // The control may have been drawn anew by the time it changes.
      if (p) p.stop(); else player(id, source, c.codec, (why) => views.get(id)?.changed?.(why));
      draw();
    });
    vol.addEventListener("input", () => { loudness.set(id, vol.value); draw(); });
    return {
      el: e,
      level(top) { bar(level, sending() ? 0 : top); },
      changed(why) { if (why && !why.startsWith("Waiting")) problem(why); draw(); },
      show() { players.get(id)?.check(); draw(); },
      watches: (k) => k.startsWith("var.") || /\.tx\.(ptt|tune)$/.test(k),
      again() { players.get(id)?.check(); draw(); },
    };
  }

  // Tunes a radio, and changes its mode if one is given.
  async function tuneTo(set, state, hz, mode) {
    // First the frequency: a radio may bring a mode of its own along.
    const a = await set("vfo.a.freq", hz);
    if (!a.ok || !mode) return a;
    await set("mode", mode);
    // Between CW and other modes some radios move by the pitch, such as Thetis.
    await new Promise((done) => setTimeout(done, 600));
    const off = Math.abs(Number(state("vfo.a.freq")) - hz);
    return off && off <= 1200 ? set("vfo.a.freq", hz) : a;
  }

  // ---------------------------------------------------------- FT8 and FT4
  // ShackHub decodes while a page asks for it. Like the sound it goes on
  // while you look at something else.
  // Where the stations are, in kHz: the list of WSJT-X 3.0.2. `only` is the
  // IARU region, `dx` where expeditions call.
  const UPPER = /^(USB|DIGU|DATA-U|USB-D|PKTUSB)$/i;
  const FT8_DIALS = {
    ft8: [["160 m", 1840], ["80 m", 3573], ["60 m", 5357], ["40 m", 7074], ["30 m", 10136], ["20 m", 14074], ["17 m", 18100], ["15 m", 21074], ["12 m", 24915], ["10 m", 28074],
      ["6 m", 50313], ["4 m", 70154, { only: 1 }], ["2 m", 144174], ["1.25 m", 222174, { only: 2 }], ["70 cm", 432174], ["23 cm", 1296174],
      ["80 m", 3567, { dx: true }], ["40 m", 7056, { dx: true }], ["30 m", 10131, { dx: true }], ["20 m", 14090, { dx: true }], ["17 m", 18095, { dx: true }],
      ["15 m", 21091, { dx: true }], ["12 m", 24911, { dx: true }], ["10 m", 28091, { dx: true }], ["6 m", 50323, { dx: true }]],
    ft4: [["80 m", 3575], ["80 m", 3568, { only: 3 }], ["60 m", 5357], ["40 m", 7047.5], ["30 m", 10140], ["20 m", 14080], ["17 m", 18104], ["15 m", 21140], ["12 m", 24919], ["10 m", 28180], ["6 m", 50318], ["2 m", 144170]],
  };
  const FT8_ROWS = 400;
  const ft8Lists = new Map(); // panel/control -> what was heard
  const ft8Asked = new Set(); // QSOs the log window was opened for
  const ft8Told = new Map(); // QSOs a message was shown for -> the message
  let ft8Ask = null; // the open one
  const ft8Worked = new Map(); // call, band and mode -> worked, known or new
  const ft8Kept = {
    get(k) { try { return JSON.parse(localStorage.getItem("shackhub.ft8." + k)) || {}; } catch { return {}; } },
    set(k, v) { try { localStorage.setItem("shackhub.ft8." + k, JSON.stringify(v)); } catch { /* private mode */ } },
  };
  // Runs until stopped. `source` tells what to decode, `news` that something
  // changed.
  // ShackHub sends the last 400 characters again and again, of whichever
  // signal is the best one now. After "Clear" only what came since is shown,
  // of all of them; a word that is still going on stays.
  function clearHeard(d, heard) {
    d.ends = heard?.from?.ends;
    d.cleared = heard && !heard.from ? heard.text.replace(/\S+$/, "") : "";
  }
  function heardSince(d, heard) {
    const { from, text } = heard;
    if (from) return text.slice(Math.max(0, (d.ends?.[from.signal] ?? 0) - from.start));
    return newPart(d.cleared, text) ?? ((d.cleared = ""), text);
  }
  // What `text` has after the end of `old`; null if all of it is new.
  function newPart(old = "", text) {
    for (let k = Math.min(old.length, text.length); k > 0 && k >= Math.min(12, old.length); k--) if (text.startsWith(old.slice(-k))) return text.slice(k);
    return null;
  }
  function ft8Decoder(id, source, got, news, sent) {
    let ws = null, path = "", timer = 0, over = false;
    const d = {
      says: "",
      qso: null, // what is sent, see ft8_qso.rs
      psk: null, // what went to PSK Reporter
      send(m) { if (ws?.readyState === 1) ws.send(JSON.stringify(m)); },
      check() { if (source() !== path) connect(); },
      // Whoever ends it at the button does not want to transmit any more.
      // Closed at once, the connection could lose the message.
      halt() {
        d.send({ t: "halt" });
        const w = ws;
        ws = null;
        if (w) { w.onclose = w.onmessage = null; setTimeout(() => w.close(), 1000); }
        d.stop();
      },
      stop() { over = true; clearTimeout(timer); drop(); decoders.delete(id); },
    };
    const drop = () => { if (ws) { ws.onclose = ws.onmessage = null; ws.close(); ws = null; } };
    const tell = (t) => { if (d.says !== t) { d.says = t; news(); } };
    function connect() {
      clearTimeout(timer);
      drop();
      d.qso = null;
      if (over) return;
      path = source();
      if (!path) return tell("Choose which radio this decodes");
      const url = new URL(path, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      ws = new WebSocket(url);
      ws.onmessage = (e) => { const m = JSON.parse(e.data); if (m.says !== undefined) tell(m.says); else if (m.psk) { d.psk = m.psk; news(); } else if (m.level) { d.level = m.level; d.loud?.(m.level); } else if (m.qso) { d.qso = m.qso; d.ends = m.qso.left ? Date.now() + m.qso.left : 0; news(); sent(m.qso); } else got(m); };
      ws.onopen = () => news(true);
      // Keep the reason if there was one.
      ws.onclose = () => { tell(d.says || "No connection to ShackHub"); timer = setTimeout(connect, 1500); };
    }
    decoders.set(id, d);
    connect();
  }
  function ft8(id, c, ctx) {
    const key = `${name}/${id}`, kept = { mode: "ft8", ...ft8Kept.get(key) };
    const heard = ft8Lists.get(key) || ft8Lists.set(key, { rows: [], off: [] }).get(key);
    const e = el("div", "pc pc-ft8"), head = el("div", "pc-head"), dial = el("span", "pc-value"), tools = el("div", "ft8-tools");
    const run = el("button"), mode = el("select"), only = el("input"), just = el("label", "", "CQ only"), clear = el("button", "", "Clear");
    const list = el("div", "ft8-list"), past = el("div", "ft8-time"), done = el("i"), says = el("p", "pc-says");
    run.type = clear.type = "button";
    // ------------------------------------------------ transmit
    const send = el("div", "ft8-tools ft8-send"), now = el("div", "ft8-now"), logs = el("div", "ft8-done");
    const btn = (text, title, act) => { const b = el("button", "", text); b.type = "button"; b.title = title; b.addEventListener("click", () => { if (!editor) act(); }); return b; };
    const tell = (m) => decoders.get(id)?.send(m);
    const hz = el("input"), most = el("select"), alone = el("select"), calls = el("select"), slot = el("select"), boxes = {};
    Object.assign(hz, { type: "number", min: 200, max: 2900, step: 10, value: kept.hz ?? 1500, title: "Audio frequency to transmit on, in Hz" });
    for (const n of [1, 2, 3, 4]) { const o = el("option", "", n > 1 ? `${n} QSOs at once, each −${Math.round(20 * Math.log10(n))} dB` : "1 QSO, full power"); o.value = n; most.append(o); }
    most.value = kept.most ?? 1;
    most.title = "Each QSO is a signal of its own. They share the power: with 100 W, two at once have 25 W each, and four have 6 W. Weak stations then hear you no longer";
    const via = el("span", "ft8-via hidden"), own = el("label", "", "TX"), cq = btn("Call CQ", "Calls CQ until someone answers, at most 10 times", () => { settings(); tell({ t: "cq" }); });
    own.append(hz, "Hz");
    const free = btn("Free", "Look for a free frequency", () => { hz.value = quiet(); settings(); });
    for (const [n, t] of [[30, "30 min"], [60, "1 hour"], [120, "2 hours"], [240, "4 hours"]]) alone.append(new Option(`Stop after ${t}`, n));
    alone.value = kept.alone ?? 30;
    alone.title = "Auto CQ and Auto call stop so long after you last did something here. Your licence may ask you to stay at the radio";
    for (const n of [1, 2, 3, 4, 6, 10, 15]) calls.append(new Option(`Give up after ${n} ${n > 1 ? "tries" : "try"}`, n));
    calls.value = kept.calls ?? 6;
    calls.title = "So often each message is sent when no answer comes: calls, reports and RR73. A CQ is sent up to 10 times";
    slot.append(new Option("CQ slot: Auto", ""), new Option("CQ in even slots", 0), new Option("CQ in odd slots", 1));
    slot.value = kept.slot ?? "";
    const drawSlot = () => {
      const t = kept.mode === "ft4" ? ["00, 15, 30 and 45", "07.5, 22.5, 37.5 and 52.5"] : ["00 and 30", "15 and 45"];
      slot.title = `When to call CQ. Even slots begin at ${t[0]} seconds, odd ones at ${t[1]}. Auto takes whichever comes first. Two stations close to each other on a band should use the same. An answer always goes into the slot after the station you call`;
    };
    drawSlot();
    // Contest messages. The rules allow one signal, and nothing automatic.
    const race = el("select");
    race.append(new Option("No contest", ""), ...Object.entries(FT8_CONTESTS).map(([k, t]) => new Option(t, k)));
    race.title = "Sends CQ TEST or CQ WW, and the locator instead of a report. Auto CQ and Auto call are off then: the rules want an operator who starts each QSO";
    const inContest = () => contest.on && contest.name in FT8_CONTESTS;
    race.addEventListener("change", async () => {
      if (race.value) { auto.auto_cq = auto.auto_call = false; settings(); }
      const no = await contestSet(race.value ? { on: true, name: race.value } : { on: false });
      if (no) toast("down", "The contest was not switched", no);
    });
    function drawContest() {
      race.value = inContest() ? contest.name : "";
      for (const k of ["auto_cq", "auto_call"]) boxes[k].disabled = inContest();
      most.disabled = inContest();
    }
    const halt = btn("Halt TX", "Stops at once, and switches PTT off in any case", () => tell({ t: "halt" }));
    halt.classList.add("danger");
    const left = btn("", "Then Auto CQ and Auto call stop. Click to start the time again", () => settings());
    left.classList.add("ft8-left");
    function drawLeft() {
      const ends = decoders.get(id)?.ends, s = Math.max(0, Math.ceil((ends - Date.now()) / 1000));
      left.classList.toggle("hidden", !ends || !target());
      left.classList.toggle("bad", s < 300);
      const two = (n) => String(n).padStart(2, "0"), h = Math.floor(s / 3600);
      left.textContent = `Stops in ${h ? h + ":" + two(Math.floor(s / 60) % 60) : Math.floor(s / 60)}:${two(s % 60)} ↻`;
    }
    // The automatic ones are never kept: they are off when the page opens.
    const auto = { auto_cq: false, auto_call: false };
    for (const [k, text, title] of [
      ["auto_cq", "Auto CQ", "Calls CQ again after each QSO"],
      ["auto_call", "Auto call", "Answers CQ calls by itself, the strongest first, but no station worked before on this band"],
      ["auto_log", "Auto log", "Logs each complete QSO without asking"],
    ]) {
      const l = el("label", "", text), b = boxes[k] = el("input");
      b.type = "checkbox";
      b.checked = !(k in auto) && (kept[k] ?? true);
      l.title = title;
      l.prepend(b);
      b.addEventListener("change", () => {
        if (k in auto) auto[k] = b.checked; else { kept[k] = b.checked; ft8Kept.set(key, kept); }
        settings();
      });
    }
    send.append(via, own, free, cq, slot, race, most, calls, ...Object.values(boxes).map((b) => b.parentElement), alone, left, halt);
    drawContest();
    // ------------------------------------------------ levels
    // What comes from the radio, on the scale of WSJT-X, and how loud the
    // sound for it is. The radio's own meters say whether that is right.
    const levels = el("div", "ft8-levels"), heardBox = el("div", "ft8-level"), sentBox = el("label", "ft8-level", "TX level");
    const heardBar = el("i"), heardText = el("span"), loud = el("input"), loudText = el("span"), meters = el("span", "ft8-meters"), track = el("div", "ft8-bar");
    Object.assign(loud, { type: "range", min: -40, max: 0, step: 1 });
    loud.title = "How loud the sound for the radio is, kept for each radio and band. Turn it down until the ALC stays near 0";
    heardBox.title = "The sound of the radio, on the scale of WSJT-X. About 30 dB without strong signals is good, 15 to 80 dB works";
    track.append(heardBar);
    heardBox.append("RX level", track, heardText);
    sentBox.append(loud, loudText);
    levels.append(heardBox, sentBox, meters);
    let hot = 0, held = 0, waiting = 0;
    const band = () => state("band") ?? "";
    const onAir = () => app.state.get(`radio.${sender()}.tx.ptt`) === true;
    function drawHeard() {
      const d = decoders.get(id), l = d?.level;
      if (d) d.loud = () => { if (e.isConnected) drawHeard(); };
      if (l?.clips && !onAir()) hot = Date.now();
      const what = !l || onAir() ? "" : Date.now() - hot < 3000 ? "too loud" : l.db < 15 ? "too low" : "good";
      heardBar.style.width = what ? Math.min(100, l.db / 0.9) + "%" : 0;
      heardBar.className = what === "good" || !what ? "" : "over";
      heardText.textContent = !d ? "" : onAir() ? "transmitting" : l ? `${Math.round(l.db)} dB, ${what}` : "–";
      heardText.className = what && what !== "good" ? "bad" : "";
    }
    const say = () => { loudText.textContent = `${String(loud.value).replace("-", "−")} dB`; };
    const sendLevel = () => { clearTimeout(waiting); waiting = 0; tell({ t: "level", band: band(), db: +loud.value }); };
    loud.addEventListener("input", () => { held = Date.now(); say(); if (!waiting) waiting = setTimeout(sendLevel, 150); });
    loud.addEventListener("change", () => { held = Date.now(); say(); sendLevel(); });
    function drawLevels() {
      const d = decoders.get(id), q = d?.qso, can = target() && !!d, on = can && onAir(), at = (k) => app.state.get(`radio.${sender()}.tx.meter.${k}`);
      levels.classList.toggle("hidden", !d);
      sentBox.classList.toggle("hidden", !can || !q);
      if (q && Date.now() - held > 1000) { loud.value = q.levels?.[band()] ?? q.levels?.[""] ?? -6; say(); }
      const alc = at("alc"), w = at("power"), swr = at("swr");
      const parts = [];
      if (on && w !== undefined) parts.push(`${(+w).toFixed(w < 10 ? 1 : 0)} W`);
      if (on && alc !== undefined) parts.push(`ALC ${Math.round(alc)} %`);
      if (on && swr !== undefined) parts.push(`SWR ${(+swr).toFixed(1)}`);
      meters.textContent = parts.join(" · ");
      meters.classList.toggle("bad", alc > 30);
      drawHeard();
    }
    // A stick only listens, and always in the upper sideband. The radio it
    // goes along with answers what it hears.
    const isStick = () => OWN_RECEIVERS.includes(app.profile?.endpoints?.[rx()?.[1]]?.kind);
    const sender = () => {
      const r = rx()?.[1], to = isStick() ? app.profile.endpoints[r].follow : r;
      return to && app.profile?.endpoints?.[to] && !app.profile.disabled?.includes(to) ? to : undefined;
    };
    const target = () => rx()?.[2] === "1" && !!sender() && ctx.enabled && app.me?.tx !== false && app.me?.role !== "viewer";
    function settings(t = "set") {
      kept.hz = Math.min(2900, Math.max(200, Math.round(+hz.value) || 1500));
      kept.most = +most.value;
      kept.alone = +alone.value;
      kept.calls = +calls.value;
      kept.slot = slot.value;
      ft8Kept.set(key, kept);
      tell({ t, set: { hz: kept.hz, most: kept.most, alone: kept.alone, calls: kept.calls, cq_slot: slot.value === "" ? null : +slot.value, ...auto, auto_log: kept.auto_log ?? true, to: logTargets(sender() ?? "") } });
    }
    hz.addEventListener("change", () => { settings(); hz.value = kept.hz; });
    for (const s of [most, alone, calls, slot]) s.addEventListener("change", () => settings());
    // The middle of the widest gap between what was heard last.
    function quiet() {
      const last = heard.rows.at(-1)?.start ?? 0, used = heard.rows.filter((r) => !r.sent && last - r.start < 60000).map((r) => r.hz);
      const all = [250, ...used.filter((f) => f > 250 && f < 2600).sort((a, b) => a - b), 2600];
      let best = [0, 1500];
      for (let i = 1; i < all.length; i++) if (all[i] - all[i - 1] > best[0]) best = [all[i] - all[i - 1], (all[i] + all[i - 1]) / 2];
      return Math.round(best[1] / 10) * 10;
    }
    function drawQso() {
      const q = decoders.get(id)?.qso, can = target() && decoders.has(id);
      // What goes out belongs into the list as well, once.
      const out = (q?.sending || []).filter((t) => !heard.rows.some((r) => r.sent && r.start === q.start && r.text === t));
      if (out.length) {
        heard.rows.push(...out.map((text) => ({ sent: true, start: q.start, text, hz: q.qsos.find((x) => x.text === text)?.hz ?? kept.hz })));
        fill();
      }
      send.classList.toggle("hidden", !can);
      via.textContent = can && isStick() ? `${sender()} transmits` : "";
      via.classList.toggle("hidden", !via.textContent);
      list.classList.toggle("can", !!can);
      for (const k of Object.keys(auto)) {
        // ShackHub may have switched them off.
        if (q && !q.active) auto[k] = false; else if (q) auto[k] = q[k];
        boxes[k].checked = auto[k];
      }
      e.classList.toggle("sending", !!q?.sending.length);
      drawLeft();
      // Red as long as anything may go out.
      send.classList.toggle("on", !!q?.active || onAir());
      now.replaceChildren(...(q?.qsos || []).map((x) => {
        const row = el("div", q.sending.includes(x.text) ? "on" : ""), drop = btn("×", "Give up this station", () => tell({ t: "drop", call: x.call }));
        row.append(el("span", "", `${q.sending.includes(x.text) ? "Sending" : "Next"} · ${Math.round(x.hz)} Hz · ${Math.min(x.tries + 1, x.of)} of ${x.of}${q.slot == null ? "" : q.slot ? " · odd slot" : " · even slot"}`), el("b", "", x.text), whoButton(x.call, who));
        if (can) row.append(drop);
        return row;
      }));
      if (q?.says) {
        const p = el("p", !q.active && /^(Stopped|Halted|Not sent)/.test(q.says) ? "bad" : "", q.says);
        if (q.said) p.prepend(el("small", "", new Date(q.said).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) + " "));
        now.append(p);
      }
      logs.replaceChildren(...(q?.done || []).map((x) => {
        const row = el("div"), n = (v) => (v < 0 ? "−" : "+") + String(Math.abs(v)).padStart(2, "0");
        row.append(el("b", "", x.call), whoButton(x.call, who), el("span", x.why ? "bad" : "", [x.grid, x.locators ? "locators exchanged" : `sent ${n(x.sent)}, received ${n(x.rcvd)}`, x.busy ? "logging…" : x.why ? `not logged: ${x.why}` : "not logged yet"].filter(Boolean).join(" · ")));
        if (can && !x.busy) row.append(
          btn("Log", "Log this QSO", () => tell({ t: "log", id: x.id, to: logTargets(sender() ?? "") })),
          btn("×", "Do not log it", () => tell({ t: "forget", id: x.id })));
        return row;
      }));
      if (can) {
        const r = sender(), late = logbooks(r).reduce((sum, n) => sum + (Number(app.state.get(`radio.${n}.qso.waiting`)) || 0), 0);
        if (!logTargets(r).length) now.append(el("p", "bad", logbooks(r).length ? "QSOs can't be logged: no station location from Wavelog yet"
          : `QSOs can't be logged: “${r}” does not report to a logbook. Choose it under Devices`));
        const wrong = notMine(logPlace(r));
        if (wrong) now.append(el("p", "bad", wrong + ". Choose another in Log QSO"));
        if (late) {
          const row = el("div");
          row.append(el("span", "bad", `${late} QSO${late > 1 ? "s are" : " is"} not in Wavelog yet`), btn("Show", "Why, and try again", waitingQsos));
          now.append(row);
        }
      }
      now.classList.toggle("hidden", !now.childElementCount);
      logs.classList.toggle("hidden", !logs.childElementCount);
    }
    // Tells about each complete QSO, and what became of it. What was there
    // when the page came is no news.
    function tellDone(q) {
      const old = !heard.told;
      heard.told = true;
      const r = sender() ?? "", n = (v) => (v < 0 ? "−" : "+") + String(Math.abs(v)).padStart(2, "0");
      const about = (x) => `${(x.freq / 1e6).toFixed(3)} MHz · ${x.mode.toUpperCase()} · ${x.locators ? "locators exchanged" : `sent ${n(x.sent)}, received ${n(x.rcvd)}`}`;
      const show = (x, stage, cls, title, detail, ms) => {
        const k = `${r} ${x.id} ${x.began}`, was = ft8Told.get(k);
        if (was?.stage === stage) return false;
        const t = { stage };
        ft8Told.set(k, t);
        if (old) return false;
        was?.close?.();
        if (cls) t.close = qsoToast(cls, title, detail, ms);
        return true;
      };
      for (const x of q.done) {
        if (x.why) show(x, "bad " + x.why, "down", `QSO with ${x.call} is not logged`, x.why, 15000);
        else show(x, "done", "up", `QSO with ${x.call} complete`, `${about(x)}${x.busy ? " · logging…" : ""}`, 15000);
      }
      for (const x of q.logged || []) {
        const title = x.ok ? `QSO with ${x.call} logged` : `QSO with ${x.call} is not in the logbook yet`;
        if (!show(x, "logged", x.ok ? "up" : "down", title, `${about(x)} · ${x.says}`, x.ok ? 8000 : 15000)) continue;
        heard.rows.push({ sent: true, over: true, ok: x.ok, start: x.ended, text: `QSO with ${x.call} complete, ${x.says}` });
        fill();
      }
    }
    // A window for each complete QSO that is not logged by itself, wherever
    // on the page you are. It leaves the rest usable, above all Halt TX.
    function askLog(q) {
      const same = (a, b) => a.id === b.id && a.began === b.began;
      if (ft8Ask) {
        const x = q.done.find((x) => same(x, ft8Ask.x));
        if (x) ft8Ask.show(x); else ft8Ask.close();
      }
      if (ft8Ask || !target()) return;
      const next = q.done.find((x) => !x.busy && !ft8Asked.has(`${x.id} ${x.began}`) && (x.why || !(kept.auto_log ?? true)));
      if (next) logWindow(next);
    }
    function logWindow(x) {
      const box = el("dialog", "voice ft8-ask"), form = el("form", "form-grid"), says = el("p", "muted"), foot = el("div", "voice-foot"), f = {};
      const r = sender() ?? "", to = logTargets(r), utc = (ms) => time(ms).slice(0, 5);
      ft8Asked.add(`${x.id} ${x.began}`);
      for (const [k, label, type] of [["grid", "Locator", "text"], ["name", "Name", "text"], ["sent", "Report sent", "number"], ["rcvd", "Report received", "number"], ["comment", "Comment", "text"]]) {
        const l = el("label", "", label), i = f[k] = el("input");
        Object.assign(i, { type, value: x[k] ?? "", maxLength: k === "comment" ? 200 : 60, autocomplete: "off", spellcheck: false });
        l.append(i);
        if (!(k === "rcvd" && x.locators)) form.append(l);
      }
      const log = btn("Log QSO", "", () => form.requestSubmit()), later = btn("Later", "It stays below the message list", () => ft8Ask.close());
      log.className = "primary";
      const drop = btn("Don't log", "Deletes this QSO", () => {
        if (!drop.dataset.sure) { drop.dataset.sure = 1; drop.textContent = "Really delete?"; return; }
        tell({ t: "forget", id: x.id });
        ft8Ask.close();
      });
      drop.className = "danger";
      foot.append(log, later, drop);
      form.addEventListener("submit", (ev) => {
        ev.preventDefault();
        log.disabled = true;
        says.className = "muted";
        says.textContent = "Logging…";
        const v = (k) => f[k].value.trim(), n = (k) => Math.min(50, Math.max(-50, Math.round(+v(k)) || 0));
        tell({ t: "log", id: x.id, to: logTargets(r), edit: { grid: v("grid"), sent: n("sent"), rcvd: n("rcvd"), name: v("name"), comment: v("comment") } });
      });
      const where = to.map((t) => t.endpoint).join(", ");
      says.textContent = where ? `Goes to ${where}` : "No logbook is set up for this radio, see Devices";
      const title = el("h2", "", `Log QSO with ${x.call} `);
      title.append(whoButton(x.call, who));
      box.append(title, el("p", "", `${(x.freq / 1e6).toFixed(6)} MHz · ${x.mode.toUpperCase()} · ${utc(x.began)} to ${utc(x.ended)} UTC`), form, says, foot);
      ft8Ask = {
        x,
        show(now) {
          if (now.busy) return;
          log.disabled = false;
          if (now.why) { says.textContent = "Not logged: " + now.why; says.className = "bad"; }
        },
        close() { ft8Ask = null; box.remove(); const q = decoders.get(id)?.qso; if (q) askLog(q); },
      };
      if (x.why) ft8Ask.show(x);
      box.addEventListener("keydown", (ev) => { if (ev.key === "Escape") ft8Ask?.close(); });
      document.body.append(box);
      box.show();
      log.focus();
      // Name and locator, if the logbook or its callbook knows them.
      const t = to.find((t) => t.station);
      if (!t) return;
      const q = new URLSearchParams({ account: t.account, radio: r, mode: x.mode.toUpperCase(), call: x.call, callbook: true });
      api("GET", `/api/qsos/${encodeURIComponent(t.endpoint)}/lookup?${q}`).then((a) => {
        for (const k of ["name", "grid"]) if (a.ok && !f[k].value) f[k].value = a.data[k] || "";
      }).catch(() => {});
    }
    // ------------------------------------------------ frequencies
    const went = el("select");
    went.setAttribute("aria-label", "Band");
    went.title = "Tunes the radio to where the stations are, in DIGU";
    // Those of the region, and memories with the mode in their name.
    function dials() {
      const region = app.profile?.iaru_region || 1, all = FT8_DIALS[kept.mode].filter(([, , m]) => !m?.only || m.only === region);
      const own = Object.entries(app.profile?.memories || {}).filter(([n]) => n.toLowerCase().includes(kept.mode)).map(([n, m]) => [n, m.freq / 1000]);
      return [["", all.filter(([, , m]) => !m?.dx)], ["Expeditions, long distance", all.filter(([, , m]) => m?.dx)], ["Your memories", own]];
    }
    let filled = "";
    function drawDials() {
      const all = dials(), now = JSON.stringify(all), hz = Number(state("vfo.a.freq")) || 0;
      if (now !== filled) {
        filled = now;
        went.replaceChildren(new Option("Other frequency", ""));
        went.options[0].disabled = true;
        for (const [title, list] of all) {
          if (!list.length) continue;
          const to = title ? el("optgroup") : went;
          if (title) { to.label = title; went.append(to); }
          for (const [n, khz] of list) to.append(new Option(`${n} · ${(khz / 1000).toFixed(khz % 1 ? 4 : 3)}`, Math.round(khz * 1000)));
        }
      }
      const v = [...went.options].some((o) => hz && +o.value === hz) ? String(hz) : "";
      if (went.value !== v) went.value = v;
      went.disabled = !ctx.enabled || !!decoders.get(id)?.qso?.active || app.state.get(`radio.${sender()}.tx.ptt`) === true;
    }
    async function goTo(hz) {
      const r = rx();
      if (!r || !hz) return;
      const set = (k, v) => api("PUT", "/api/state/" + encodeURIComponent(`radio.${r[1]}.rx${r[2]}.${k}`), v);
      try {
        const a = await tuneTo(set, state, hz, UPPER.test(state("mode") ?? "") ? "" : "DIGU");
        if (!a.ok) return problem(a.data?.message || "The radio could not be tuned");
        await new Promise((done) => setTimeout(done, 700));
        // A filter for speech or one signal would hide most of them.
        const width = Number(state("filter.width"));
        if (width && width < 2500 && Number(state("vfo.a.freq")) === hz) await set("filter.width", 3000);
      } catch { problem("No answer from ShackHub"); }
    }
    went.addEventListener("change", () => { if (!editor) goTo(+went.value); });
    // Which stations that call CQ were worked before, from the logbook.
    async function worked(rows) {
      const r = sender(), t = logTargets(r).find((x) => x.station), band = state("band") ?? "";
      if (!t || !target()) return;
      for (const x of rows) {
        const k = `${x.call} ${band} ${kept.mode}`;
        if (!x.cq || ft8Worked.has(k)) continue;
        ft8Worked.set(k, "");
        const q = new URLSearchParams({ account: t.account, radio: r, mode: kept.mode.toUpperCase(), call: x.call, callbook: false });
        const a = await api("GET", `/api/qsos/${encodeURIComponent(t.endpoint)}/lookup?${q}`).catch(() => null);
        if (!a?.ok) { ft8Worked.delete(k); return; } // not reachable now
        ft8Worked.set(k, a.data.worked_band_mode ? "worked" : a.data.worked ? "known" : "new");
        views.get(id)?.fresh?.();
      }
    }
    for (const m of ["ft8", "ft4"]) { const o = el("option", "", m.toUpperCase()); o.value = m; mode.append(o); }
    mode.value = kept.mode;
    mode.setAttribute("aria-label", "Mode");
    Object.assign(only, { type: "checkbox", checked: !!kept.cq });
    just.prepend(only);
    list.tabIndex = 0;
    list.setAttribute("aria-label", "Decoded messages");
    past.append(done);
    const psk = el("span", "ft8-psk hidden", "PSK Reporter");
    head.append(el("span", "pc-label", c.label ?? id), psk, dial);
    tools.append(run, mode, went, just, clear);
    e.append(head, tools, past, list, says, now, logs, levels, send);
    const rx = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\.rx(\d)\./);
    const state = (k) => { const r = rx(); return r && app.state.get(`radio.${r[1]}.rx${r[2]}.${k}`); };
    const source = () => { const r = rx(); return r ? `api/ft8/${encodeURIComponent(r[1])}/${r[2]}?mode=${kept.mode}` : ""; };
    const two = (n) => String(n).padStart(2, "0");
    const time = (ms) => { const t = new Date(ms); return [t.getUTCHours(), t.getUTCMinutes(), t.getUTCSeconds()].map(two).join(":"); };

    const who = () => sender() ?? rx()?.[1] ?? "";
    function line(r) {
      const mine = app.profile?.station?.call, seen = r.cq && ft8Worked.get(`${r.call} ${state("band") ?? ""} ${kept.mode}`);
      if (r.over) {
        const d = el("div", "ft8-row over" + (r.ok ? "" : " bad") + (r.first ? " first" : ""));
        d.title = r.text;
        d.append(el("span", "t", time(r.start)), el("span", "", r.ok ? "✓" : "!"), el("b", "", r.text));
        return d;
      }
      if (r.sent) {
        const d = el("div", "ft8-row sent" + (r.first ? " first" : "")), text = el("b", "", r.text);
        d.append(el("span", "t", time(r.start)), el("span", "", "TX"), el("span", "dt"), el("span", "", Math.round(r.hz)), text);
        return d;
      }
      const d = el("div", "ft8-row" + (r.cq ? " cq" : "") + (r.first ? " first" : "") + (mine && r.to === mine ? " mine" : "") + (seen === "worked" ? " worked" : "")), text = el("b");
      text.append(r.text);
      if (seen === "worked") d.title = "Worked before on this band in this mode";
      if (r.call) d.addEventListener("click", () => {
        if (editor || !target() || String(getSelection())) return;
        settings();
        tell({ t: "answer", text: r.text, snr: r.snr, start: r.start });
      });
      d.append(el("span", "t", time(r.start)), el("span", "", (r.snr > 0 ? "+" : "") + r.snr), el("span", "dt", (Math.round(r.dt * 10) / 10 || 0).toFixed(1)), el("span", "", Math.round(r.hz)), text);
      if (r.call && r.call !== mine) d.append(whoButton(r.call, who));
      return d;
    }
    // Follows the latest, unless you have scrolled back to read.
    let follow = true;
    list.addEventListener("scroll", () => { follow = list.scrollHeight - list.scrollTop - list.clientHeight < 30; });
    // The lines below it come and go.
    new ResizeObserver(() => { if (follow) list.scrollTop = list.scrollHeight; }).observe(list);
    function fill(all) {
      const low = all || follow, was = list.scrollTop;
      const rows = heard.rows.filter((r) => !kept.cq || r.cq || r.sent);
      list.replaceChildren(rows.length ? line({ ...rows[0], first: false }) : el("p", "", decoders.has(id) ? "Nothing yet. Messages appear at the end of each period." : ""));
      for (const [i, r] of rows.entries()) if (i) list.append(line({ ...r, first: r.start !== rows[i - 1].start }));
      list.scrollTop = low ? list.scrollHeight : was;
    }
    function got(p) {
      for (const d of p.list) {
        heard.rows.push({ ...d, start: p.start });
        if (d.call && p.dial) hear({ call: d.call, hz: p.dial + d.hz, tune: p.dial, text: d.text, mode: "FT", at: p.start });
      }
      heard.rows.splice(0, heard.rows.length - FT8_ROWS);
      heard.off = [...heard.off, ...p.list.map((d) => d.dt)].slice(-60);
      dxNews++;
      views.get(id)?.fresh?.();
      worked(p.list);
    }
    // Every station's clock is a little off, but not all the same way.
    function clock() {
      const o = [...heard.off].sort((a, b) => a - b), m = o[o.length >> 1];
      return o.length >= 8 && Math.abs(m) >= 0.7 ? `Signals seem ${Math.abs(m).toFixed(1)} s ${m > 0 ? "late" : "early"}: check the clock of the computer ShackHub runs on` : "";
    }
    function draw() {
      const d = decoders.get(id), hz = state("vfo.a.freq"), m = state("mode");
      e.classList.toggle("on", !!d);
      run.textContent = d ? "Stop" : "Decode";
      run.setAttribute("aria-pressed", !!d);
      dial.textContent = [hz && fmtFreq(hz), m].filter(Boolean).join(" ");
      const side = m && !isStick() && !UPPER.test(m) ? `${kept.mode.toUpperCase()} needs USB or DIGU, the radio is on ${m}` : "";
      // The receiver is paused then, that is right.
      const bad = d ? (isStick() && onAir() ? "" : d.says) || side || clock() : "";
      says.textContent = says.title = bad;
      says.classList.toggle("bad", !!bad);
      const p = d?.psk;
      psk.classList.toggle("hidden", !p || !(p.on || p.why));
      psk.classList.toggle("bad", !!p?.why);
      if (p) {
        psk.textContent = p.why ? "PSK Reporter: not sent" : `PSK Reporter: ${p.sent}`;
        psk.title = p.why || `${p.sent} reports sent, ${p.waiting} waiting. They go out every five minutes`;
      }
      drawQso();
      drawDials();
      drawLevels();
    }
    const start = () => ft8Decoder(id, source, got, (opened) => { if (opened) views.get(id)?.opened?.(); views.get(id)?.changed?.(); }, (q) => { tellDone(q); askLog(q); });
    run.addEventListener("click", () => {
      if (editor) return;
      const d = decoders.get(id);
      if (d) { if (target()) d.halt(); else d.stop(); } else start();
      kept.on = !d;
      ft8Kept.set(key, kept);
      draw();
      fill();
    });
    mode.addEventListener("change", () => {
      // From a usual frequency of the old mode to that of the new one.
      const hz = Number(state("vfo.a.freq")), at = FT8_DIALS[kept.mode].find((d) => Math.round(d[1] * 1000) === hz);
      const to = at && ctx.enabled && !went.disabled && FT8_DIALS[mode.value].find((d) => d[0] === at[0]);
      if (to) goTo(Math.round(to[1] * 1000));
      kept.mode = mode.value;
      drawSlot();
      heard.off = [];
      ft8Kept.set(key, kept);
      // The running decoder may have been started by an earlier drawing.
      const d = decoders.get(id);
      if (d) { if (d.qso?.active && target()) d.halt(); else d.stop(); start(); }
      draw();
    });
    only.addEventListener("change", () => { kept.cq = only.checked; ft8Kept.set(key, kept); fill(true); });
    clear.addEventListener("click", () => { heard.rows = []; near.clear(); dxNews++; fill(true); });
    // How much of the period has passed, by this browser's clock.
    const timer = setInterval(() => {
      if (e.isConnected) e.drawn = true; else if (e.drawn) return clearInterval(timer);
      const long = kept.mode === "ft4" ? 7500 : 15000;
      done.style.width = decoders.has(id) ? (Date.now() % long) / long * 100 + "%" : 0;
      drawLeft();
    }, 250);
    if (kept.on && !editor && !decoders.has(id)) start();
    fill(true);
    draw();
    return {
      el: e,
      contest: drawContest,
      // Auto log uses the new station location from now on.
      placed() { if (target() && decoders.has(id)) settings(); draw(); },
      fresh() { fill(); draw(); },
      opened() {
        // A new connection knows no settings. What runs keeps its own: this
        // page or another one may have started it.
        if (target()) loadPlaces(sender() ?? "").then(() => settings("open"));
      },
      changed: draw,
      show() { decoders.get(id)?.check(); draw(); },
      watches: (k) => k.startsWith("var.") || /\.rx\d\.(mode|vfo\.a\.freq)$|\.qso\.waiting$|\.tx\.(ptt|meter\.(alc|power|swr))$|\.rx\d\.band$/.test(k),
      again() { decoders.get(id)?.check(); draw(); },
    };
  }

  // ---------------------------------------------------------- skimmers
  // Who sends CW or RTTY on the band, read by ShackHub from the radio's signal data.
  function skimmer(id, c, ctx) {
    const rtty = c.type === "rtty_skimmer";
    const key = `${name}/${id}`, kept = { ...ft8Kept.get(key) }, seen = ft8Lists.get(key) || ft8Lists.set(key, { rows: [], signals: 0 }).get(key);
    const e = el("div", "pc pc-ft8 pc-cw" + (rtty ? " pc-rtty" : "")), head = el("div", "pc-head"), dial = el("span", "pc-value"), tools = el("div", "ft8-tools");
    const run = el("button"), only = el("input"), just = el("label", "", "CQ only"), order = el("select"), others = el("input"), more = el("label", "", "Other speeds"), calls = el("input"), named = el("label", "", "With callsign"), count = el("span", "muted"), clear = el("button", "", "Clear");
    const list = el("div", "ft8-list"), says = el("p", "pc-says");
    run.type = clear.type = "button";
    only.type = "checkbox";
    only.checked = !!kept.cq;
    just.prepend(only);
    order.setAttribute("aria-label", "Order");
    for (const [v, t] of [["hz", "By frequency"], ["new", "Newest first"], ["snr", "Strongest first"]]) order.append(new Option(t, v));
    order.value = kept.order || "hz";
    head.append(el("span", "pc-label", c.label ?? id), dial);
    others.type = "checkbox";
    others.checked = !!kept.others;
    more.title = "Also look for 50 and 75 baud, and for 425 and 850 Hz between the tones. Takes about three times the computing power. Hardly anyone sends like that";
    more.prepend(others);
    calls.type = "checkbox";
    calls.checked = !!kept.calls;
    named.title = "Leave out signals whose callsign was not heard yet";
    named.prepend(calls);
    tools.append(run, order, just, named, ...(rtty ? [more] : []), count, clear);
    // What the tuned station sends, from a radio's receive sound.
    const along = el("div", "cw-along hidden"), alongText = el("bdo"), alongInfo = el("span");
    alongText.dir = "ltr";
    along.append(alongText, alongInfo);
    e.append(head, tools, along, list, says);
    const rx = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\.rx(\d)\./);
    const state = (k) => { const r = rx(); return r && app.state.get(`radio.${r[1]}.rx${r[2]}.${k}`); };
    const source = () => { const r = rx(); return r ? `api/${rtty ? "rtty" : "cw"}/${encodeURIComponent(r[1])}/${r[2]}?mirror=${!!c.mirror}${rtty && kept.others ? "&others=true" : ""}` : ""; };
    // Radios with a mode for RTTY show the upper tone. In LSB it has to be
    // heard at 2125 Hz, as programs for RTTY expect it.
    const lsb = () => /^LSB|DIGL|DATA-L/i.test(state("mode") ?? ""), own = () => (rtty ? /RTTY|FSK/i : /^CW/i).test(state("mode") ?? "");
    // With reversed tones the other one is the upper tone on air.
    const place = (s, low) => Math.round((s.hz + (rtty && low ? (s.rtty?.reverse ? s.rtty.shift : 0) + rttySetup(rx()?.[1]).tone : 0)) / 10) * 10;
    // Heard with a second radio, or while sending.
    const mine = (s) => s.call === app.profile?.station?.call?.toUpperCase();
    async function tune(s) {
      const r = rx();
      if (editor || !ctx.enabled || !r || String(getSelection())) return;
      const set = (k, v) => api("PUT", "/api/state/" + encodeURIComponent(`radio.${r[1]}.rx${r[2]}.${k}`), v);
      if (s.call) callChosen(s.call, r[1]);
      try {
        // It is answered the way it sends.
        const now = rttySetup(r[1]);
        if (rtty && !s.unreadable) for (const k of ["baud", "shift", "reverse"]) if (s.rtty && s.rtty[k] !== now[k]) await api("PUT", "/api/state/" + encodeURIComponent(`radio.${r[1]}.rtty.${k}`), s.rtty[k]);
        const a = await tuneTo(set, state, place(s, !own()), own() || (rtty && lsb()) ? "" : rtty ? "DIGL" : "CWU");
        if (!a.ok) return problem(a.data?.message || "The radio could not be tuned");
      } catch { problem("No answer from ShackHub"); }
    }
    function fill() {
      const by = { hz: (a, b) => a.hz - b.hz, new: (a, b) => a.age - b.age || a.hz - b.hz, snr: (a, b) => b.snr - a.snr }[order.value], hz = Number(state("vfo.a.freq"));
      const rows = seen.rows.filter((s) => (!kept.cq || s.cq) && (!kept.calls || s.call)).sort(by), was = list.scrollTop;
      list.replaceChildren(...rows.map((s) => {
        const d = el("div", "cw-row" + (s.cq ? " cq" : "") + (Math.abs(place(s, lsb()) - hz) < 100 ? " on" : ""));
        d.style.opacity = 1 - Math.min(0.55, s.age / 180);
        const how = [mine(s) && "you", rtty && !s.unreadable && rttyName(s.rtty)].filter(Boolean).join(", ");
        d.title = `${s.call || "No callsign heard yet"}${how && `, ${how}`}, last heard ${s.age} s ago: ${s.unreadable ? noText : s.text.trim()}`;
        // The end of what was sent is the news.
        const text = el("i"), last = el("bdo", "", s.unreadable ? "not readable" : s.text.trim());
        last.dir = "ltr";
        text.append(last);
        d.append(el("span", "", (s.hz / 1000).toFixed(2)), el("b", s.call ? "" : "none", s.call || "no call"), ...(rtty ? [] : [el("span", "", `${s.wpm}`)]), el("span", "", `${s.snr}`), text);
        if (how) d.append(el("em", "", how));
        if (s.call && !mine(s)) d.children[1].append(whoButton(s.call, () => rx()?.[1] ?? ""));
        if (mine(s)) d.classList.add("mine"); else d.addEventListener("click", () => tune(s));
        return d;
      }));
      if (rows.length) list.prepend(titles);
      else list.append(el("p", "", decoders.has(id) ? `Listening. A signal appears once its text can be read, with its callsign once that was heard twice.` : ""));
      list.scrollTop = was;
    }
    const titles = el("div", "cw-row top");
    titles.append(el("span", "", "kHz"), el("b", "", "Call"), ...(rtty ? [] : [el("span", "", "WPM")]), el("span", "", "dB"), el("i", "", "Heard"));
    list.classList.toggle("can", ctx.enabled);
    function got(p) {
      const now = Date.now();
      // After "Clear" only those that were heard since. Ages are whole seconds.
      seen.rows = p.stations.filter((s) => now - s.age * 1000 > (seen.at ?? 0) + 1000);
      seen.parts = p.parts;
      seen.said = new Map(p.stations.map((s) => [s.call, s.text]));
      for (const s of seen.rows) s.text = newPart(seen.old?.get(s.call), s.text) ?? s.text;
      // Those without a callsign are told apart by their frequency.
      seen.unnamed = p.unnamed;
      for (const s of p.unnamed) {
        const old = seen.oldUnnamed?.find((o) => Math.abs(o.hz - s.hz) < 60), text = newPart(old?.text, s.text) ?? s.text;
        if (s.unreadable || text.trim()) seen.rows.push({ ...s, text });
      }
      seen.signals = p.signals;
      seen.reading = rtty ? p.reading ?? tunedTo(p) : own() ? p.reading : null;
      for (const s of seen.rows) if (s.call && !mine(s)) hear({ call: s.call, hz: s.hz, tune: place(s, lsb()), text: `${rtty ? `RTTY ${rttyName(s.rtty)}`.trim() : `CW ${s.wpm} WPM`}${s.cq ? ", CQ" : ""}`, mode: rtty ? "RTTY" : "CW", at: now - s.age * 1000 });
      dxNews++;
      views.get(id)?.fresh?.();
    }
    // What the radio is tuned to, of all that is read in its signal data: the
    // one at the tone that was set, or else the strongest that it can hear.
    function tunedTo(p) {
      const hz = Number(state("vfo.a.freq"));
      if (!hz || !p.parts.some(([a, b]) => hz >= a && hz <= b)) return null;
      const mode = state("mode") ?? "", [from, to] = own() ? [-300, 300] : lsb() ? [-3300, 0] : /^USB|DIGU|DATA-U/i.test(mode) ? [0, 3300] : [-1500, 1500];
      const all = [...p.stations.filter((s) => s.age < 20), ...p.unnamed].filter((s) => s.hz >= hz + from && s.hz <= hz + to);
      const exact = (s) => Math.abs(place(s, lsb()) - hz) < 100;
      const s = all.sort((a, b) => exact(b) - exact(a) || !!a.unreadable - !!b.unreadable || b.snr - a.snr)[0];
      return { text: s?.text ?? "", snr: s?.snr, unreadable: s?.unreadable };
    }
    function draw() {
      const d = decoders.get(id), hz = state("vfo.a.freq");
      e.classList.toggle("on", !!d);
      run.textContent = d ? "Stop" : "Listen";
      run.setAttribute("aria-pressed", !!d);
      dial.textContent = [hz && fmtFreq(hz), state("mode")].filter(Boolean).join(" ");
      count.textContent = d && !d.says ? `${seen.rows.filter((s) => s.call).length} stations, ${seen.signals} signals` : "";
      const parts = (d && !d.says && seen.parts) || [], out = parts.length && hz && !parts.some(([a, b]) => hz >= a - 3000 && hz <= b + 3000);
      const where = parts.map(([a, b]) => `${Math.ceil(a / 1000)}–${Math.floor(b / 1000)} kHz`).join(", ");
      // What the radio doesn't send can't be read: then the list is short.
      if (where && count.textContent) count.textContent += `, ${where}`;
      count.title = where && `It looks for signals on ${where}. That is the part of the band that the radio sends`;
      says.textContent = d?.says || (out ? `Your frequency is outside of what it searches: ${where}` : "");
      says.classList.toggle("bad", !!d?.says);
      const now = d && !d.says ? seen.reading : null, text = now ? heardSince(seen, now).trimEnd() : "";
      along.classList.toggle("hidden", !now);
      if (now) {
        alongText.textContent = text || (now.unreadable ? noText + (kept.others ? "" : ". Try Other speeds") : "Nothing readable on the tuned frequency yet");
        along.classList.toggle("empty", !text);
        alongInfo.textContent = text ? [now.wpm && `${now.wpm} WPM`, `${now.snr} dB`].filter(Boolean).join(" · ") : "";
        along.scrollTop = along.scrollHeight;
      }
    }
    const start = () => ft8Decoder(id, source, got, () => views.get(id)?.changed?.(), () => {});
    run.addEventListener("click", () => {
      if (editor) return;
      const d = decoders.get(id);
      if (d) d.stop(); else { seen.rows = []; seen.reading = null; start(); }
      kept.on = !d;
      ft8Kept.set(key, kept);
      draw();
      fill();
    });
    only.addEventListener("change", () => { kept.cq = only.checked; ft8Kept.set(key, kept); fill(); });
    calls.addEventListener("change", () => { kept.calls = calls.checked; ft8Kept.set(key, kept); fill(); });
    others.addEventListener("change", () => { kept.others = others.checked; ft8Kept.set(key, kept); if (!editor) decoders.get(id)?.check(); });
    order.addEventListener("change", () => { kept.order = order.value; ft8Kept.set(key, kept); fill(); });
    clear.addEventListener("click", () => {
      if (editor) return;
      for (const s of seen.rows) near.delete(s.call);
      seen.old = seen.said;
      seen.oldUnnamed = seen.unnamed;
      clearHeard(seen, seen.reading);
      seen.rows = [];
      seen.at = Date.now();
      dxNews++;
      fill();
      draw();
    });
    if (kept.on && !editor && !decoders.has(id)) start();
    fill();
    draw();
    return {
      el: e,
      fresh() { fill(); draw(); },
      changed: draw,
      show() { decoders.get(id)?.check(); draw(); },
      watches: (k) => k.startsWith("var.") || /\.rx\d\.(mode|vfo\.a\.freq)$/.test(k),
      again() { decoders.get(id)?.check(); fill(); draw(); },
    };
  }

  // How RTTY is sent and read with a radio, and what is unusual about it.
  const noText = "Sounds like RTTY, but it is no readable text: encrypted, or sent in another way";
  const rttyUsual = { baud: 45.45, shift: 170, tone: 2125, reverse: false };
  const rttySetup = (radio) => Object.fromEntries(Object.entries(rttyUsual).map(([k, v]) => [k, app.state.get(`radio.${radio}.rtty.${k}`) ?? v]));
  const rttyName = (s) => (s ? [s.baud !== rttyUsual.baud && `${s.baud} baud`, s.shift !== rttyUsual.shift && `${s.shift} Hz`, s.reverse && "reversed"].filter(Boolean).join(", ") : "");
  // A station was clicked: its callsign goes into the other controls.
  // Heard with a stick that follows a radio, it is for that radio.
  const callChosen = (call, radio) => {
    const to = app.profile?.endpoints?.[radio]?.follow ?? radio;
    for (const v of views.values()) v.take?.(call, to);
  };

  // ---------------------------------------------------------- CW and RTTY
  // CW: the radio makes the code. RTTY: ShackHub makes the sound, and shows
  // what the tuned station sends. ShackHub checks that it may transmit.
  const cwMessages = [
    { name: "CQ", text: "CQ CQ DE {mycall} {mycall} K" },
    { name: "My call", text: "{mycall}" },
    { name: "Report", text: "{call} DE {mycall} UR {rst} {rst} BK" },
    { name: "TU 73", text: "R TU 73 {call} DE {mycall}" },
    { name: "Again?", text: "AGN?" },
    { name: "Call?", text: "{call}?" },
  ];
  const rttyMessages = [
    { name: "CQ", text: "CQ CQ DE {mycall} {mycall} {mycall} K" },
    { name: "CQ test", text: "CQ TEST {mycall} {mycall} CQ" },
    { name: "My call", text: "{mycall} {mycall}" },
    { name: "Report", text: "{call} DE {mycall} UR {rst} {rst} BK" },
    { name: "Rst + nr", text: "{call} {rst} {nr} {nr} {call}" },
    { name: "TU 73", text: "{call} TU 73 DE {mycall}" },
    { name: "TU CQ", text: "{call} TU {mycall} CQ" },
    { name: "Again?", text: "AGN AGN" },
  ];
  const cwKept = new Map(); // what was typed, for when the panel is drawn anew
  function cwKeyer(id, c, ctx) {
    const key = `${name}/${id}`, d = cwKept.get(key) || cwKept.set(key, { call: "", rst: "599", text: "" }).get(key), rtty = c.type === "rtty_keyer";
    const e = el("form", "pc pc-qso pc-keyer" + (rtty ? " pc-teletype" : "")), head = el("div", "pc-head"), dial = el("span", "pc-value"), air = el("b", "cw-air", "Sending");
    const row = el("div", "cw-row1"), tools = el("div", "cw-messages"), line = el("div", "cw-line"), says = el("p", "pc-says");
    const box = (k, title, max) => {
      const l = el("label", "cw-" + k, title), i = el("input");
      Object.assign(i, { type: "text", value: d[k], maxLength: max, autocomplete: "off", spellcheck: false, disabled: !ctx.enabled });
      i.setAttribute("autocapitalize", "characters");
      i.addEventListener("input", () => { d[k] = i.value; if (k === "call") d.began = i.value ? d.began ?? performance.now() : undefined; });
      l.append(i);
      return [l, i];
    };
    const [callBox, call] = box("call", "Call", 20), [rstBox, rst] = box("rst", "RST", 6), [nrBox, nr] = box("nr", "Exch", 30), [textBox, text] = box("text", "Text", 200);
    const wpmBox = el("label", "cw-wpm", "WPM"), wpm = el("input"), stop = el("button", "danger", "Stop"), send = el("button", "primary", "Send"), log = el("button", "", "Log QSO…");
    Object.assign(wpm, { type: "number", min: 5, max: 50, step: 1, disabled: !ctx.enabled });
    wpmBox.append(wpm);
    stop.type = log.type = "button";
    stop.title = "Escape does the same";
    send.disabled = stop.disabled = log.disabled = !ctx.enabled;
    nr.title = "The exchange you send in a contest, {nr} in a message. A number goes up with each logged QSO";
    nr.value = contest.sent;
    nr.addEventListener("change", async () => { const no = await contestSet({ sent: nr.value.trim().toUpperCase() }); if (no) tell(no, true); });
    const ask = el("button", "", "Look up");
    Object.assign(ask, { type: "button", title: "Who is this station?" });
    row.append(callBox, ask, rstBox, nrBox, ...(rtty ? [] : [wpmBox]), log, stop);
    line.append(textBox, send);
    const past = el("div", "cw-past");
    past.setAttribute("aria-label", "Sent before");
    // Below the rest where there is room, else over it, on request.
    const more = el("button", "cw-more", "History");
    Object.assign(more, { type: "button", disabled: !ctx.enabled, title: "Texts sent before; the arrow keys in the text field go through them too" });
    const open = (on) => { e.classList.toggle("past", on); more.setAttribute("aria-expanded", on); };
    open(false);
    more.addEventListener("click", () => { if (!editor) open(!e.classList.contains("past")); });
    new ResizeObserver(() => {
      const roomy = e.clientHeight - line.offsetTop - line.offsetHeight > 120;
      e.classList.toggle("roomy", roomy);
      if (roomy) open(false);
    }).observe(e);
    line.append(more);
    head.append(el("span", "pc-label", c.label ?? id), air, dial);
    e.append(head, row, tools, line, says, past);
    const radio = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const state = (k) => app.state.get(`radio.${radio()}.${k}`);
    const kind = () => app.profile?.endpoints?.[radio()];
    const speed = () => (kind()?.kind === "tci" ? "cw.macro_speed" : "cw.speed");
    const tell = (t, bad = false) => { says.textContent = t; says.classList.toggle("bad", bad); };
    const set = (k, v) => api("PUT", "/api/state/" + encodeURIComponent(`radio.${radio()}.${k}`), v).catch(() => null);
    // The received text; for RTTY also how it is sent, and how loud.
    function teletype() {
      const box = el("div", "cw-along"), info = el("span"), words = el("bdo"), level = el("label", "ft8-level", "TX level");
      const loud = el("input"), loudText = el("span"), meters = el("span", "ft8-meters");
      words.dir = "ltr";
      box.append(words, info);
      Object.assign(loud, { type: "range", min: -40, max: 0, step: 1, disabled: !ctx.enabled, title: "How loud the sound for the radio is, kept for each radio and band, together with FT8. Turn it down until the ALC stays near 0" });
      level.append(loud, loudText, meters);
      // How it is sent and read.
      const setup = el("div", "rtty-setup"), fields = {};
      for (const [k, title, unit, values, hint] of [
        ["baud", "Speed", "baud", [45.45, 50, 75], "Nearly everyone sends with 45.45 baud"],
        ["shift", "Shift", "Hz", [170, 200, 425, 450, 850], "Between the two tones. Nearly everyone uses 170 Hz. A wide shift needs a wide filter in the radio, for receiving and transmitting"],
        ["tone", "Tones from", "Hz", [2125, 1275], "The lower one of the two tones in the sound. 1275 Hz helps if a wide shift does not fit through the filter"],
      ]) {
        const l = el("label", "", title), s = fields[k] = el("select");
        for (const v of values) s.append(new Option(`${v} ${unit}`, v));
        s.addEventListener("change", () => choose({ [k]: +s.value }));
        l.title = hint;
        l.append(s);
        setup.append(l);
      }
      const turned = el("label", "rtty-turned", "Reversed"), usual = el("button", "", "Defaults");
      fields.reverse = el("input");
      fields.reverse.type = "checkbox";
      fields.reverse.addEventListener("change", () => choose({ reverse: fields.reverse.checked }));
      turned.title = "The two tones are the wrong way round";
      turned.prepend(fields.reverse);
      usual.type = "button";
      usual.title = "45.45 baud, 170 Hz, tones from 2125 Hz, not reversed";
      usual.addEventListener("click", () => choose(rttyUsual));
      setup.append(turned, usual);
      async function choose(what) {
        if (editor || !ctx.enabled || !radio()) return;
        for (const [k, v] of Object.entries(what)) {
          if (rttySetup(radio())[k] === v) continue;
          const r = await set("rtty." + k, v);
          if (!r?.ok) { tell("Not changed: " + why(r), true); break; }
        }
        views.get(id)?.changed?.();
      }
      let held = 0, waiting = 0;
      const band = () => state("rx1.band") ?? "", say = () => { loudText.textContent = `${String(loud.value).replace("-", "−")} dB`; };
      const sendLevel = () => { clearTimeout(waiting); waiting = 0; decoders.get(id)?.send({ band: band(), db: +loud.value }); };
      loud.addEventListener("input", () => { held = Date.now(); say(); if (!waiting) waiting = setTimeout(sendLevel, 150); });
      loud.addEventListener("change", () => { held = Date.now(); say(); sendLevel(); });
      const source = () => (radio() ? `api/${rtty ? "rtty" : "cw"}/${encodeURIComponent(radio())}/1?sound=true${swapped() ? "&mirror=true" : ""}` : "");
      // A skimmer or spectrum of the same radio knows if left and right are swapped.
      const swapped = () => !rtty && Object.values(all()[name]?.surface.controls || {}).some((x) => x.mirror);
      function got(m) {
        if (m.levels) d.levels = m.levels; else d.heard = m.reading;
        views.get(id)?.changed?.();
      }
      const clear = el("button", "rtty-clear", "Clear");
      Object.assign(clear, { type: "button", title: "Clears the received text" });
      clear.addEventListener("click", () => {
        if (editor || !d.heard) return;
        clearHeard(d, d.heard);
        views.get(id)?.changed?.();
      });
      let shown = null;
      function show() {
        const x = decoders.get(id), now = d.heard && { ...d.heard, text: heardSince(d, d.heard) }, levels = d.levels, text = x?.says ? "" : now?.text.trimEnd() ?? "", how = rttySetup(radio()), says = x?.says || (now?.unreadable ? noText : rtty ? `Received text appears here. Tune a station so that its tones are at ${how.tone} and ${how.tone + how.shift} Hz` : "What the tuned station sends appears here");
        const low = box.scrollHeight - box.scrollTop - box.clientHeight < 30;
        // The last word may still be going on: half a callsign is no callsign.
        const whole = /\s$/.test(now?.text ?? ""), look = text ? text + (whole ? " " : "") : says;
        // Drawn anew only if it changed: it can be selected.
        if (shown !== look && !(shown && String(getSelection()) && box.contains(getSelection().anchorNode))) {
          shown = look;
          words.replaceChildren(...(text ? text.split(" ").flatMap((w, i, all) => {
            if (!whole && i === all.length - 1) return [w + " "];
            const call = w.replace(/[^A-Z0-9/]/g, "");
            // At least a letter and a digit with a letter after it.
            if (!ctx.enabled || !/^(?=.*[A-Z])[A-Z0-9]+\d[A-Z]+(\/[A-Z0-9]+)?$|^[A-Z0-9]+\/[A-Z0-9]*\d[A-Z]+$/.test(call) || call.length < 3) return [w + " "];
            const b = el("b", "", w);
            b.title = `Take ${call} as the callsign`;
            b.addEventListener("click", () => { if (!editor) callChosen(call, radio()); });
            return [b, " "];
          }) : [says]));
          if (low) box.scrollTop = box.scrollHeight;
        }
        box.classList.toggle("empty", !text);
        if (!rtty) {
          info.textContent = text ? [now.wpm && `${now.wpm} WPM`, `${now.snr} dB`].filter(Boolean).join(" · ") : "";
          return;
        }
        const busy = !!state("rtty.sending");
        for (const [k, f] of Object.entries(fields)) {
          if (document.activeElement !== f || f.type === "checkbox") f[f.type === "checkbox" ? "checked" : "value"] = how[k];
          f.disabled = !ctx.enabled || busy;
        }
        const odd = Object.keys(rttyUsual).some((k) => how[k] !== rttyUsual[k]);
        setup.classList.toggle("odd", odd);
        usual.classList.toggle("hidden", !odd);
        usual.disabled = !ctx.enabled || busy;
        // It is read either way, but it would not read our answer.
        info.textContent = text ? [`${now.snr} dB`, now.reverse !== undefined && now.reverse !== how.reverse && `sends ${now.reverse ? "reversed" : "not reversed"}`].filter(Boolean).join(" · ") : "";
        if (levels && Date.now() - held > 1000) { loud.value = levels[band()] ?? levels[""] ?? -6; say(); }
        const at = (k) => state("tx.meter." + k), parts = [], alc = at("alc"), w = at("power"), swr = at("swr");
        if (state("tx.ptt") === true) {
          if (w !== undefined) parts.push(`${(+w).toFixed(w < 10 ? 1 : 0)} W`);
          if (alc !== undefined) parts.push(`ALC ${Math.round(alc)} %`);
          if (swr !== undefined) parts.push(`SWR ${(+swr).toFixed(1)}`);
        }
        meters.textContent = parts.join(" · ");
        meters.classList.toggle("bad", alc > 30);
      }
      if (!editor && !decoders.has(id)) ft8Decoder(id, source, got, () => views.get(id)?.changed?.(), () => {});
      return { el: box, clear, level, setup, show };
    }
    const heard = teletype();
    dial.before(heard.clear);
    head.after(heard.el);
    if (rtty) tools.after(heard.level, heard.setup);
    const why = (r) => (r?.status === 403 ? "Your account may not transmit" : r?.data?.message || "No answer from ShackHub");
    const his = () => call.value.trim().toUpperCase();
    ask.addEventListener("click", () => { if (editor) return; if (his()) return lookUp(his(), radio(), ask); tell("Type a callsign first", true); call.focus(); });

    // What was sent, the latest first, each text once. Kept in this browser.
    const PAST = "shackhub.cw." + key;
    let sent = [], back = -1, typed = "";
    try { sent = JSON.parse(localStorage.getItem(PAST)) ?? []; } catch { /* private mode */ }
    if (!Array.isArray(sent)) sent = [];
    function keep(list) {
      sent = list;
      back = -1;
      try { localStorage.setItem(PAST, JSON.stringify(sent)); } catch { /* private mode */ }
      showPast();
    }
    // Into the text field, where it can be changed. Sends nothing.
    function put(t) { text.value = d.text = t; text.setSelectionRange(t.length, t.length); }
    function showPast() {
      past.replaceChildren(...sent.map((s) => {
        const b = el("button", "", s.text);
        Object.assign(b, { type: "button", disabled: !ctx.enabled, title: "Copy into the text field: " + s.text });
        b.prepend(el("small", "", new Date(s.at).toISOString().slice(11, 16)));
        b.addEventListener("click", () => { if (editor) return; open(false); put(s.text); text.focus(); });
        return b;
      }));
      more.classList.toggle("hidden", !sent.length);
      if (!sent.length) return;
      const all = el("button", "cw-forget", "Clear the list");
      Object.assign(all, { type: "button", disabled: !ctx.enabled });
      all.addEventListener("click", () => { if (!editor) { open(false); keep([]); } });
      past.append(all);
    }
    text.addEventListener("input", () => { back = -1; });
    text.addEventListener("keydown", (ev) => {
      const n = { ArrowUp: 1, ArrowDown: -1 }[ev.key];
      if (!n || ev.ctrlKey || ev.altKey || ev.metaKey) return;
      ev.preventDefault();
      const to = Math.max(-1, Math.min(sent.length - 1, back + n));
      if (to === back) return;
      if (back < 0) typed = text.value;
      back = to;
      put(back < 0 ? typed : sent[back].text);
    });

    async function out(what) {
      if (editor || !ctx.enabled || !radio()) return false;
      if (/\{call\}/.test(what) && !his()) { tell("Type a callsign first", true); call.focus(); return false; }
      const t = what.replaceAll("{call}", his()).replaceAll("{rst}", rst.value.trim()).replaceAll("{nr}", nr.value.trim());
      const r = await set(rtty ? "rtty.send" : "cw.send", t);
      if (!r?.ok) { tell("Not sent: " + why(r), true); return false; }
      const all = t.replaceAll("{mycall}", app.profile?.station?.call ?? "").trim().toUpperCase();
      tell(rtty ? "" : "Sent to the radio: " + all);
      keep([{ text: all, at: Date.now() }, ...sent.filter((s) => s.text !== all)].slice(0, 20));
      return true;
    }
    async function halt() {
      if (editor || !ctx.enabled) return;
      const r = await (rtty ? set("rtty.halt", true) : set("tx.cw", false));
      tell(r?.ok ? "Stopped" : "Not stopped: " + why(r), !r?.ok);
    }
    const list = c.messages?.length ? c.messages : rtty ? rttyMessages : cwMessages;
    // In CW only where it is of use.
    function showNr() {
      nrBox.classList.toggle("hidden", !rtty && !contest.on && !list.some((m) => m.text.includes("{nr}")));
      if (document.activeElement !== nr) nr.value = contest.sent;
    }
    showNr();
    tools.append(...list.map((m, i) => {
      const b = el("button", "", m.name);
      b.type = "button";
      b.title = m.text;
      b.disabled = !ctx.enabled;
      if (i < 12) b.append(el("small", "", `F${i + 1}`));
      b.addEventListener("click", () => out(m.text));
      return b;
    }));
    stop.addEventListener("click", halt);
    e.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const t = text.value;
      if (!t.trim()) return;
      if (await out(t) && text.value === t) text.value = d.text = "";
    });
    // Like in logging programs, while something in here has the focus.
    e.addEventListener("keydown", (ev) => {
      if (ev.ctrlKey || ev.altKey || ev.metaKey) return;
      const n = /^F(\d+)$/.exec(ev.key)?.[1];
      if (ev.key === "Escape") { ev.preventDefault(); halt(); }
      else if (n && list[n - 1]) { ev.preventDefault(); if (!ev.repeat) out(list[n - 1].text); }
      else if (ev.key === "Enter" && [call, rst].includes(ev.target)) ev.preventDefault();
    });
    wpm.addEventListener("change", async () => {
      const v = Math.round(Number(wpm.value));
      if (!(v >= 5 && v <= 50)) return draw();
      const r = await set(speed(), v);
      if (!r?.ok) tell("The speed was not set: " + why(r), true);
    });
    log.addEventListener("click", () => {
      if (editor) return;
      if (!his()) { tell("Type a callsign first", true); return call.focus(); }
      const r = rst.value.trim().toUpperCase().replaceAll("N", "9");
      logDialog(radio(), { call: his(), rst_sent: r, ...(rtty && { mode: "RTTY" }) }, d.began, () => {
        call.value = d.call = "";
        d.began = undefined;
        if (!contest.on) contestCount(); // else ShackHub has counted
      });
    });
    let noted = "";
    function draw() {
      const hz = state("rx1.vfo.a.freq"), mode = state("rx1.mode"), x = kind(), out = state("rtty.sending") || "", on = rtty ? !!out : String(state("tx.cw") ?? "") === "true" || state("tx.cw") === true;
      dial.textContent = [hz && fmtFreq(hz), mode].filter(Boolean).join(" ");
      e.classList.toggle("on", on);
      if (document.activeElement !== wpm) wpm.value = state(speed()) ?? "";
      const can = x?.kind === "tci" || (rtty ? !!x?.audio_out : x?.kind === "kenwood" && x.dialect === "yaesu");
      const note = rtty ? out || state("rtty.note") || "" : state("cw.note") || "";
      if (note !== noted) { if (note || says.textContent === noted) tell(note, !!note && !out); noted = note; }
      if (radio() && !can) tell(rtty ? "This radio has no sound device for transmit audio yet. Choose one under Devices" : "ShackHub cannot send CW text with this radio", true);
      heard.show();
    }
    draw();
    showPast();
    return {
      el: e,
      show() { decoders.get(id)?.check(); draw(); },
      contest: showNr,
      changed: draw,
      take(s, r) { if (r !== radio()) return; call.value = d.call = s; d.began = performance.now(); },
      watches: (k) => k.startsWith("var.") || /\.(tx\.(cw|ptt|meter\.\w+)|rtty\.\w+|cw\.(note|(macro_)?speed)|rx1\.(mode|band|vfo\.a\.freq))$/.test(k),
      again() { decoders.get(id)?.check(); draw(); },
    };
  }
  // The form for a QSO, filled in as far as known.
  function logDialog(radio, typed, began, done) {
    const id = "cw log", key = `${name}/${id}`;
    const own = Object.fromEntries(Object.keys(typed).map((k) => [k, true]));
    const d = { typed: { ...typed }, own, began };
    drafts.set(key, d);
    const box = el("dialog", "voice qsos"), form = logQso(id, { label: "QSO" }, { key: `radio.${radio}.rx1.vfo.a.freq`, enabled: true });
    const foot = el("div", "voice-foot"), close = el("button", "", "Close"), timer = setInterval(form.show, 500);
    close.type = "button";
    close.addEventListener("click", () => box.close());
    foot.append(close);
    box.append(el("h2", "", "Log QSO"), form.el, foot);
    box.addEventListener("close", () => { clearInterval(timer); windows.delete(form); drafts.delete(key); box.remove(); if (d.last) done(); });
    document.body.append(box);
    windows.add(form);
    box.showModal();
    form.el.querySelector(".q-call input").dispatchEvent(new Event("change")); // name and locator
    if (contest.on) form.el.querySelector(".q-exch_rcvd input").focus();
  }

  // ---------------------------------------------------------- microphone
  // One for the page. Its sound leaves the browser only while ShackHub says
  // that it is on air; in between go signs of life.
  let mic = null;
  const CUT = `registerProcessor("cut", class extends AudioWorkletProcessor {
    constructor() { super(); this.part = new Float32Array(960); this.n = this.phase = this.last = 0; }
    process([[one]]) {
      const len = one ? one.length : 128, step = sampleRate / 48000;
      for (let i = 0; i < len; i++) {
        const v = one ? one[i] : 0;
        for (; this.phase < 1; this.phase += step) {
          this.part[this.n++] = step === 1 ? v : this.last + (v - this.last) * this.phase;
          if (this.n === 960) { this.port.postMessage(this.part.slice()); this.n = 0; }
        }
        this.phase--;
        this.last = v;
      }
      return true;
    }
  })`; // 20 ms at 48 kHz, whatever the microphone has
  // How the microphone is processed. Kept in this browser: it belongs to the
  // microphone, not to the panel.
  const VOICE = { device: "", noise: true, bass: -3, middle: 0, treble: 5, compress: 40 };
  const voice = { ...VOICE };
  try { Object.assign(voice, JSON.parse(localStorage.getItem("shackhub.microphone") || "{}")); } catch { /* private mode, or damaged */ }
  // Level, low cut, three bands, compressor and a limiter against clipping.
  function shaper(ctx) {
    const filter = (type, hz, q = 0.7) => { const f = ctx.createBiquadFilter(); f.type = type; f.frequency.value = hz; f.Q.value = q; return f; };
    const level = ctx.createGain(), bass = filter("lowshelf", 300), middle = filter("peaking", 1000), treble = filter("highshelf", 1800);
    const squeeze = ctx.createDynamicsCompressor(), louder = ctx.createGain(), limit = ctx.createDynamicsCompressor();
    Object.entries({ knee: 10, attack: 0.004, release: 0.15 }).forEach(([k, v]) => { squeeze[k].value = v; });
    Object.entries({ threshold: -4, knee: 0, ratio: 20, attack: 0.001, release: 0.06 }).forEach(([k, v]) => { limit[k].value = v; });
    const all = [level, filter("highpass", 90), filter("highpass", 90), bass, middle, treble, squeeze, louder, limit];
    all.reduce((a, b) => a.connect(b));
    const set = (v) => {
      bass.gain.value = v.bass; middle.gain.value = v.middle; treble.gain.value = v.treble;
      squeeze.threshold.value = -10 - 0.3 * v.compress;
      squeeze.ratio.value = 1 + 0.07 * v.compress;
      louder.gain.value = 10 ** (0.003 * v.compress); // up to 6 dB
    };
    set(voice);
    return { level, in: level, out: limit, set };
  }
  const NO_MIC = {
    NotAllowedError: "The browser may not use the microphone. Allow it for this page, and in the computer's privacy settings",
    NotFoundError: "This device has no microphone",
    NotReadableError: "The microphone can't be opened. Does another program use it?",
  };
  const noMic = () => !navigator.mediaDevices?.getUserMedia && "Browsers allow the microphone only over HTTPS, or on the computer ShackHub runs on (http://localhost)";
  // The sound of the microphone, shaped, 20 ms at a time. `gone` is told why
  // it ended; whoever started it then calls `stop`.
  function capture(each, gone) {
    const Context = window.AudioContext || window.webkitAudioContext;
    const ctx = new Context({ latencyHint: "interactive" }), shape = shaper(ctx);
    let stream = null, over = false, slow = 0;
    const c = {
      ctx, shape,
      stop() {
        if (over) return;
        over = true;
        clearTimeout(slow);
        stream?.getTracks().forEach((t) => { t.onended = null; t.stop(); });
        ctx.close();
      },
    };
    async function open() {
      ctx.resume();
      const want = { echoCancellation: false, noiseSuppression: voice.noise, autoGainControl: false };
      if (voice.device) want.deviceId = { ideal: voice.device };
      const got = await navigator.mediaDevices.getUserMedia({ audio: want });
      if (over) return got.getTracks().forEach((t) => t.stop());
      stream = got;
      stream.getTracks().forEach((t) => { t.onended = () => gone("The microphone is gone"); });
      // The question for the permission, or the start of the microphone, can
      // put the audio on hold.
      const wake = () => { if (!over && ctx.state !== "running") ctx.resume().catch(() => {}); };
      ctx.onstatechange = wake;
      wake();
      slow = setTimeout(() => gone("The microphone delivers no sound. Try another one, or allow it in the computer's privacy settings"), 8000);
      const url = URL.createObjectURL(new Blob([CUT], { type: "text/javascript" }));
      await ctx.audioWorklet.addModule(url).finally(() => URL.revokeObjectURL(url));
      if (over) return;
      const cut = new AudioWorkletNode(ctx, "cut", { numberOfOutputs: 0, channelCount: 1, channelCountMode: "explicit" });
      ctx.createMediaStreamSource(stream).connect(shape.in);
      shape.out.connect(cut);
      cut.port.onmessage = ({ data }) => { if (over) return; clearTimeout(slow); each(data); };
    }
    c.ready = open().catch((e) => { if (!over) gone(NO_MIC[e.name] || "The microphone does not work: " + e.message); });
    return c;
  }
  // Sound on its way to ShackHub, compressed if `small()`. Each message
  // stands for itself, so it may `end` and start again at any time.
  function packer(small, post) {
    let encoder = null, stamp = 0;
    const out = (rate, bytes) => {
      const b = new Uint8Array(4 + bytes.byteLength);
      new DataView(b.buffer).setUint32(0, rate, true);
      b.set(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength), 4);
      post(b);
    };
    const compress = () => {
      const e = new AudioEncoder({
        output(c) { if (e !== encoder) return; const b = new Uint8Array(c.byteLength); c.copyTo(b); out(0, b); },
        error() { if (e === encoder) encoder = null; },
      });
      e.configure({ ...OPUS, bitrate: 24000 });
      return e;
    };
    return {
      push(data) {
        if (!small()) return out(48000, Int16Array.from(data, (v) => Math.max(-1, Math.min(1, v)) * 32767));
        encoder ||= compress();
        const a = new AudioData({ format: "f32-planar", sampleRate: 48000, numberOfFrames: data.length, numberOfChannels: 1, timestamp: stamp, data });
        stamp += 20000;
        encoder.encode(a);
        a.close();
      },
      end() { if (encoder?.state === "configured") encoder.close(); encoder = null; },
    };
  }
  // Recordings of the microphone, while it may be in use for transmitting. A
  // second capture would silence the first on an iPhone, so they share it.
  const taps = new Set();
  function tap(each, gone) {
    let own = null;
    const end = () => { own?.stop(); own = null; };
    const t = {
      hear(data) { end(); each(data); },
      check() { if (!mic && !own && taps.has(t)) own = capture(each, gone); },
      stop() { taps.delete(t); end(); },
    };
    taps.add(t);
    t.check();
    return t;
  }

  async function microphoneOn(id, radio, codec, changed) {
    if (noMic()) return problem(noMic());
    let heard = false, quiet = 0, over = false, small = false;
    const m = mic = {
      id, radio: radio(), on: false, live: false, level: 0,
      volume(v) { cap.shape.level.gain.value = (v / 50) ** 2; },
      shape: () => cap.shape.set(voice),
      again() { m.stop(); return microphoneOn(id, radio, codec, changed); },
      // Hear yourself as the radio would, without transmitting.
      test: null,
      play(parts) {
        const b = cap.ctx.createBuffer(1, parts.length * 960, 48000), s = cap.ctx.createBufferSource();
        parts.forEach((p, i) => b.copyToChannel(p, 0, i * 960));
        s.buffer = b;
        s.connect(cap.ctx.destination);
        s.start();
        return s;
      },
      check() {
        const to = radio();
        if (to === m.radio) return;
        Object.assign(m, { radio: to, on: false, live: false });
        if (!heard) return;
        if (to) send({ t: "mic", radio: to }); else m.stop();
      },
      stop(why) {
        if (over) return;
        over = true;
        mic = null;
        if (heard) send({ t: "mic" });
        out.end();
        cap.stop();
        if (why) problem(why);
        changed();
        for (const t of [...taps]) t.check();
      },
    };
    const out = packer(() => small, (b) => {
      // A slow network: a gap is better than a late release of PTT.
      if (m.live && app.ws?.readyState === 1 && app.ws.bufferedAmount < 30000) app.ws.send(b);
    });
    const cap = capture((data) => {
      // Only now is it really on: before, ShackHub would miss the sound
      // and switch it off again.
      if (!heard) {
        heard = true;
        if (m.radio) send({ t: "mic", radio: m.radio });
      }
      let top = 0;
      for (const v of data) top = Math.max(top, Math.abs(v));
      m.level = Math.max(top, m.level * 0.9);
      m.test?.(data);
      for (const t of [...taps]) t.hear(data);
      if (over) return;
      const ws = app.ws;
      if (!m.live) out.end();
      if (ws?.readyState === 1 && m.live) out.push(data);
      else if (ws?.readyState === 1 && m.on && ++quiet % 10 === 0) ws.send(new ArrayBuffer(0));
      changed(true);
    }, (why) => m.stop(why));
    changed();
    small = await opus("AudioEncoder", codec);
    await cap.ready;
  }

  // The settings of the microphone. `start` switches it on.
  function voiceSetup(start) {
    const d = el("dialog", "voice"), rows = el("div", "voice-rows"), foot = el("div", "voice-foot"), says = el("p", "muted");
    const keep = () => { try { localStorage.setItem("shackhub.microphone", JSON.stringify(voice)); } catch { /* private mode */ } };
    const line = (label, input, show) => { const l = el("label"); l.append(el("span", "", label), input, show || el("span")); rows.append(l); };
    const restart = () => { end(); if (mic && !mic.live) mic.again(); };
    const pick = el("select"), sliders = [];
    // Their names are known only once the microphone was allowed.
    const fill = () => navigator.mediaDevices?.enumerateDevices?.().then((all) => {
      pick.textContent = "";
      const list = all.filter((x) => x.kind === "audioinput" && x.deviceId && x.deviceId !== "default");
      for (const [v, t] of [["", "The browser's choice"], ...list.map((x) => [x.deviceId, x.label || "Microphone"])]) {
        const o = el("option", "", t);
        o.value = v;
        pick.append(o);
      }
      pick.value = list.some((x) => x.deviceId === voice.device) ? voice.device : "";
    });
    fill();
    pick.addEventListener("change", () => { voice.device = pick.value; keep(); restart(); });
    line("Microphone", pick);
    const noise = el("input");
    noise.type = "checkbox";
    noise.checked = voice.noise;
    noise.addEventListener("change", () => { voice.noise = noise.checked; keep(); restart(); });
    line("Noise reduction", noise);
    for (const [k, label, min, max, unit] of [["bass", "Bass", -12, 12, "dB"], ["middle", "Middle", -12, 12, "dB"], ["treble", "Treble", -12, 12, "dB"], ["compress", "Compressor", 0, 100, "%"]]) {
      const i = el("input"), v = el("span", "pc-says");
      Object.assign(i, { type: "range", min, max, step: 1 });
      const show = () => { i.value = voice[k]; v.textContent = `${unit === "dB" && voice[k] > 0 ? "+" : ""}${voice[k]} ${unit}`; };
      i.addEventListener("input", () => { voice[k] = Number(i.value); keep(); show(); mic?.shape(); });
      sliders.push(show);
      show();
      line(label, i, v);
    }
    let timer = 0, sound = null, mine = false, closed = false;
    const button = (text, run, cls = "") => { const b = el("button", cls, text); b.type = "button"; b.addEventListener("click", run); foot.append(b); return b; };
    const end = (text = "") => {
      clearTimeout(timer);
      try { sound?.stop(); } catch { /* over already */ }
      sound = null;
      if (mic) mic.test = null;
      if (mine) mic?.stop();
      mine = false;
      test.disabled = false;
      says.textContent = text;
    };
    const test = button("Test recording", async () => {
      if (mic?.live) { says.textContent = "Not while you transmit."; return; }
      test.disabled = true;
      if (!mic) { mine = true; says.textContent = "The microphone starts…"; await start(); }
      const m = mic, parts = [];
      if (!m || closed) return end("The microphone does not start.");
      fill();
      m.test = (part) => {
        if (m.live) return end("Stopped: you are on air.");
        if (!parts.length) says.textContent = "Speak now, for 5 seconds…";
        parts.push(part);
        if (parts.length < 250) return;
        m.test = () => { if (m.live) end("Stopped: you are on air."); };
        says.textContent = "This is how the radio gets it.";
        sound = m.play(parts);
        sound.onended = () => end();
      };
      timer = setTimeout(() => { if (!sound) end("The microphone delivers no sound."); }, 15000);
    }, "primary");
    button("Reset", () => {
      const again = voice.noise !== VOICE.noise || voice.device !== VOICE.device;
      Object.assign(voice, VOICE);
      keep();
      noise.checked = voice.noise;
      pick.value = "";
      sliders.forEach((s) => s());
      mic?.shape();
      if (again) restart();
    });
    button("Close", () => d.close());
    d.addEventListener("close", () => { closed = true; end(); d.remove(); });
    says.setAttribute("aria-live", "polite");
    d.append(el("h2", "", "Microphone sound"), rows, says, foot);
    document.body.append(d);
    d.showModal();
  }

  function microphone(id, c, ctx) {
    const e = el("div", "pc pc-audio pc-mic"), b = el("button", "", "Turn on"), info = el("span", "pc-value"), vol = el("input");
    const head = el("div", "pc-head"), row = el("div", "pc-sound"), side = el("div", "pc-gain"), level = el("i");
    b.type = "button";
    Object.assign(vol, { type: "range", min: 0, max: 100, step: 1 });
    vol.setAttribute("aria-label", (c.label ?? id) + ": level");
    vol.title = "Level of the microphone";
    vol.value = loudness.get("mic." + id);
    const setup = el("button", "pc-setup");
    // Drawn here: as a character it is small, and another one on each system.
    setup.innerHTML = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" aria-hidden="true"><circle cx="12" cy="12" r="5.6" stroke-width="3.4"/><circle cx="12" cy="12" r="9" stroke-width="4" stroke-dasharray="3.53" stroke-dashoffset="1.77"/></svg>`;
    setup.type = "button";
    setup.title = "Sound: noise reduction, equalizer, compressor and test recording";
    setup.setAttribute("aria-label", setup.title);
    head.append(el("span", "pc-label", c.label ?? id), info);
    side.append(vol, level);
    row.append(b, side, setup);
    e.append(head, row);
    const radio = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const mine = () => (mic?.id === id ? mic : null);
    function draw(justLevel) {
      const m = mine(), top = m?.level ?? 0;
      bar(level, top);
      if (justLevel) return;
      m?.volume(Number(vol.value));
      e.classList.toggle("on", !!m?.on);
      e.classList.toggle("live", !!m?.live);
      b.textContent = !m ? "Turn on" : m.on ? "Turn off" : "Cancel";
      b.setAttribute("aria-pressed", !!m);
      info.textContent = !m ? "" : m.live ? "On air" : m.on ? "Ready" : "Starting…";
    }
    function start() {
      mic?.stop();
      if (!radio()) return problem("Choose the radio for this microphone");
      return microphoneOn(id, radio, c.codec, (l) => views.get(id)?.changed?.(l));
    }
    b.addEventListener("click", () => {
      if (editor) return;
      const m = mine();
      if (m) m.stop(); else start();
    });
    setup.addEventListener("click", () => { if (!editor) voiceSetup(start); });
    vol.addEventListener("input", () => { loudness.set("mic." + id, vol.value); draw(); });
    draw();
    return {
      el: e,
      changed: draw,
      show() { mine()?.check(); draw(); },
      watches: (k) => k.startsWith("var."),
      again() { mine()?.check(); draw(); },
    };
  }

  // ---------------------------------------------------------- recordings
  // ShackHub has them, for all pages alike.
  const tapes = { list: null, folder: "", why: "", asked: false };
  const tapeName = (n) => "api/recordings/" + encodeURIComponent(n);
  const recorders = () => [...views.values()].filter((v) => v.tapes);
  async function loadTapes() {
    tapes.asked = true;
    const r = await api("GET", "/api/recordings").catch(() => null);
    if (r?.ok) Object.assign(tapes, { list: r.data.recordings, folder: r.data.folder, why: "" });
    else tapes.why = r?.data?.message || "The recordings can't be loaded";
    for (const v of recorders()) v.tapes();
    editor?.tapes?.();
  }
  // The one that plays in this browser: one at a time for the page.
  let deck = null;
  function playHere(name, seconds, volume, changed) {
    deck?.stop();
    const Context = window.AudioContext || window.webkitAudioContext;
    try { if (navigator.audioSession) navigator.audioSession.type = "playback"; } catch { /* only on Apple's */ }
    const ctx = new Context(), gain = ctx.createGain(), a = new Audio(new URL(tapeName(name), document.baseURI).href);
    // Radio on the left and microphone on the right: both ears get both.
    Object.assign(gain, { channelCount: 1, channelCountMode: "explicit" });
    ctx.createMediaElementSource(a).connect(gain);
    gain.connect(ctx.destination);
    ctx.resume();
    const both = tapes.list?.find((t) => t.name === name)?.sides.length === 2 ? 2 : 1;
    let over = false;
    const d = deck = {
      name, seconds,
      at: () => a.currentTime,
      seek(t) { a.currentTime = t; },
      volume(v) { gain.gain.value = both * (v / 50) ** 2; },
      stop(why) {
        if (over) return;
        over = true;
        a.pause();
        a.removeAttribute("src");
        ctx.close();
        if (deck === d) deck = null;
        if (why) problem(why);
        changed();
      },
    };
    d.volume(volume);
    a.onended = () => d.stop();
    a.onerror = () => d.stop(`“${name}” can't be played`);
    a.ontimeupdate = changed;
    a.play().catch((e) => d.stop(`“${name}” can't be played: ${e.message}`));
    changed();
  }
  // Any sound file the browser can read, as a WAV file with 16 bit.
  async function toWav(file) {
    const Offline = window.OfflineAudioContext || window.webkitOfflineAudioContext;
    const b = await new Offline(1, 1, 48000).decodeAudioData(await file.arrayBuffer());
    const all = Array.from({ length: Math.min(2, b.numberOfChannels) }, (_, i) => b.getChannelData(i)), n = b.length;
    const v = new DataView(new ArrayBuffer(44 + 2 * n)), text = (at, t) => [...t].forEach((c, i) => v.setUint8(at + i, c.charCodeAt(0)));
    text(0, "RIFF"); v.setUint32(4, 36 + 2 * n, true); text(8, "WAVEfmt "); v.setUint32(16, 16, true);
    v.setUint16(20, 1, true); v.setUint16(22, 1, true); v.setUint32(24, 48000, true); v.setUint32(28, 96000, true); v.setUint16(32, 2, true); v.setUint16(34, 16, true);
    text(36, "data"); v.setUint32(40, 2 * n, true);
    for (let i = 0; i < n; i++) v.setInt16(44 + 2 * i, Math.max(-1, Math.min(1, all.reduce((m, c) => m + c[i], 0) / all.length)) * 32767, true);
    return new Blob([v.buffer], { type: "audio/wav" });
  }
  async function importTape(file) {
    const put = async (name, body) => {
      const r = await fetch(tapeName(name), { method: "PUT", body }).catch(() => null);
      return { ok: r?.ok, why: (await r?.json().catch(() => null))?.message || "ShackHub does not answer" };
    };
    const name = file.name.replace(/\.[^.]+$/, "") || "Recording";
    if (/\.wav$/i.test(file.name)) {
      const r = await put(name, file);
      if (r.ok || !/16 bit/.test(r.why)) return r;
    }
    const wav = await toWav(file).catch(() => null);
    return wav ? put(name, wav) : { ok: false, why: "This browser can't read the file. WAV, MP3 and M4A usually work" };
  }

  const recordings = new Map(); // control -> what is being recorded
  const clock = (t) => { t = Math.max(0, Math.floor(t)); const h = Math.floor(t / 3600), m = Math.floor(t / 60) % 60, s = String(t % 60).padStart(2, "0"); return h ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`; };
  // Records until stopped, or until the page is gone. `to` is the receiver.
  function startRecording(id, to, sides, codec, changed) {
    let ws = null, ear = null, small = false, over = false, last = false;
    const out = packer(() => small, (b) => { if (ws?.readyState === 1 && ws.bufferedAmount < 500000) ws.send(b); });
    const d = {
      sides, seconds: 0, radio: 0, microphone: 0, says: "", waiting: true,
      stop(why) {
        if (over) return;
        over = true;
        ear?.stop();
        out.end();
        if (ws?.readyState === 1) ws.send("stop"); else ws?.close();
        recordings.delete(id);
        if (why) problem(why);
        changed();
      },
    };
    recordings.set(id, d);
    function connect() {
      const url = new URL(`api/record/${encodeURIComponent(to[1])}/${to[2]}`, document.baseURI);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      for (const s of sides) url.searchParams.set(s, "true");
      ws = new WebSocket(url);
      ws.onmessage = (e) => {
        const m = JSON.parse(e.data);
        if ("done" in m) {
          last = true;
          ws.close();
          if (m.why) problem(m.why);
          else if (!m.done) problem("Nothing was recorded: no sound came");
          return d.stop();
        }
        if ("says" in m) { d.says = m.says; if (m.says && !m.says.startsWith("Waiting")) problem(m.says); } else Object.assign(d, m, { waiting: !m.seconds });
        changed();
      };
      ws.onclose = () => { if (!last) d.stop("The connection to ShackHub was lost. What was recorded until then is kept"); };
    }
    if (sides.includes("microphone")) {
      opus("AudioEncoder", codec).then((v) => { small = v; });
      // First the microphone: the browser may ask whether it may be used.
      ear = tap((data) => { if (over) return; if (!ws) connect(); out.push(data); }, (why) => d.stop(why));
    } else connect();
    changed();
  }

  const recorderKept = {
    get() { try { return JSON.parse(localStorage.getItem("shackhub.recorder")) || {}; } catch { return {}; } },
    set(v) { try { localStorage.setItem("shackhub.recorder", JSON.stringify({ ...recorderKept.get(), ...v })); } catch { /* private mode */ } },
  };
  function recorder(id, c, ctx) {
    const e = el("div", "pc pc-recorder"), info = el("span", "pc-value"), head = el("div", "pc-head"), list = el("div", "pc-list"), says = el("p", "pc-says");
    const kept = recorderKept.get(), may = ctx.enabled, mayTx = may && (!app.me?.auth || app.me.tx);
    const button = (text, run, cls = "", title = "") => { const b = el("button", cls, text); Object.assign(b, { type: "button", title, disabled: !may }); if (title) b.setAttribute("aria-label", title); b.addEventListener("click", () => { if (!editor) run(b); }); return b; };
    const check = (text, on, run, title) => {
      const l = el("label", "", text), i = el("input");
      Object.assign(i, { type: "checkbox", checked: on, disabled: !may });
      l.title = title;
      i.addEventListener("change", () => run(i));
      l.prepend(i);
      return [l, i];
    };
    head.append(el("span", "pc-label", c.label ?? id), info);
    says.setAttribute("aria-live", "polite");
    const rx = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\.rx(\d)\./);
    const state = (k) => app.state.get(`radio.${rx()?.[1]}.${k}`);
    const set = (k, v) => api("PUT", "/api/state/" + encodeURIComponent(`radio.${rx()?.[1]}.${k}`), v).catch(() => null);
    const tell = (t, bad = false) => { says.textContent = t; says.classList.toggle("bad", bad); says.classList.toggle("hidden", !t); };
    const refused = (r, what) => tell(`${what}: ${r?.data?.message || (r?.status === 403 ? "your account may not do this" : "ShackHub does not answer")}`, true);

    // ---- recording
    const rec = button("● Record", () => {
      const d = recordings.get(id);
      if (d) return d.stop();
      const sides = [["radio", radio], ["microphone", voiceOn]].filter(([, i]) => i.checked).map(([s]) => s);
      if (!sides.length) return tell("Choose what to record: the radio, the microphone or both", true);
      if (!rx()) return tell("Choose the receiver for this recorder in the panel editor", true);
      if (sides.includes("microphone") && noMic()) return tell(noMic(), true);
      tell("");
      startRecording(id, rx(), sides, c.codec, () => views.get(id)?.changed?.());
    }, "rec-start");
    const keep = () => recorderKept.set({ radio: radio.checked, microphone: voiceOn.checked });
    const [radioBox, radio] = check("Radio", kept.radio ?? true, keep, "What the receiver hears");
    const [voiceBox, voiceOn] = check("Microphone", kept.microphone ?? true, keep, "The microphone of this browser, also while you don't transmit");
    const meters = { radio: el("i"), microphone: el("i") };
    radioBox.append(meters.radio);
    voiceBox.append(meters.microphone);
    const row = el("div", "rec-tools");
    row.append(rec, radioBox, voiceBox);

    // ---- playing
    const out = el("div", "rec-tools"), vol = el("input"), level = el("input");
    const [hereBox, here] = check("Play here", kept.here ?? true, () => { recorderKept.set({ here: here.checked }); draw(); }, "Play in this browser");
    // Not kept: whoever opens the page should not transmit by accident.
    const [airBox, air] = check("On air", false, () => draw(), "Transmit it: PTT goes on for as long as it plays");
    air.disabled = !mayTx;
    if (!mayTx) airBox.title = "Your account may not transmit";
    Object.assign(vol, { type: "range", min: 0, max: 100, step: 1, value: loudness.get("tape." + id), title: "Volume in this browser" });
    Object.assign(level, { type: "range", min: -30, max: 0, step: 1, disabled: !mayTx });
    vol.setAttribute("aria-label", vol.title);
    vol.addEventListener("input", () => { loudness.set("tape." + id, vol.value); deck?.volume(+vol.value); });
    let waiting = 0;
    const sendLevel = () => { clearTimeout(waiting); waiting = 0; set("sound.level", +level.value); };
    level.addEventListener("input", () => { showLevel(); waiting ||= setTimeout(sendLevel, 150); });
    level.addEventListener("change", sendLevel);
    const showLevel = () => { level.title = `Level on air: ${level.value} dB`; level.setAttribute("aria-label", level.title); };
    const file = el("input", "hidden");
    Object.assign(file, { type: "file", accept: "audio/*,.wav,.mp3,.m4a,.ogg,.flac", multiple: true });
    const bring = async (files) => {
      for (const f of files) {
        tell(`Importing “${f.name}”…`);
        const r = await importTape(f);
        if (!r.ok) return tell(`“${f.name}” was not imported: ${r.why}`, true);
      }
      tell("");
    };
    file.addEventListener("change", async () => { await bring([...file.files]); file.value = ""; });
    const load = button("Import", () => file.click(), "", "Add sound files: WAV, MP3 and others");
    hereBox.append(vol);
    airBox.append(level);
    out.append(hereBox, airBox, load, file);
    if (may) {
      e.addEventListener("dragover", (ev) => { if (!editor && ev.dataTransfer?.types.includes("Files")) ev.preventDefault(); });
      e.addEventListener("drop", (ev) => { if (editor || !ev.dataTransfer?.files.length) return; ev.preventDefault(); bring([...ev.dataTransfer.files]); });
    }
    e.append(head, row, out, says, list);

    async function play(t) {
      if (deck?.name === t.name || state("sound.playing") === t.name) return stop(t);
      if (!here.checked && !air.checked) return tell("Choose where to play it: here, on air or both", true);
      tell("");
      const start = () => playHere(t.name, t.seconds, +vol.value, () => views.get(id)?.changed?.());
      if (!air.checked) return start();
      // The browser wants to be asked for sound in the click.
      if (here.checked) start();
      const r = await set("sound.play", t.name);
      if (!r?.ok) { deck?.stop(); refused(r, "Not transmitted"); }
    }
    function stop(t) {
      if (deck?.name === t.name) deck.stop();
      if (state("sound.playing") === t.name) set("tx.stop", true);
    }

    // ---- the list
    const rows = new Map(); // name -> what changes in its row
    const about = (t) => [new Date(t.time * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" }), clock(t.seconds), t.sides.map((s) => (s === "radio" ? "radio" : "mic")).join(" + "), ...(/^\d{4}-\d\d-\d\d \d{4}Z /.test(t.name) ? [] : [t.hz && fmtFreq(t.hz), t.mode, t.radio])].filter(Boolean).join(" · ");
    function rename(t, box) {
      const i = el("input");
      Object.assign(i, { value: t.name, maxLength: 90, autocomplete: "off", spellcheck: false });
      i.setAttribute("aria-label", "New name");
      let over = false;
      const end = async (save) => {
        if (over) return;
        over = true;
        const to = i.value.trim();
        if (save && to && to !== t.name) {
          const r = await api("POST", "/" + tapeName(t.name), { name: to }).catch(() => null);
          if (r?.ok) return; // the new list draws it
          refused(r, "Not renamed");
        }
        show(true);
      };
      i.addEventListener("keydown", (ev) => { if (ev.key === "Enter") end(true); else if (ev.key === "Escape") end(false); });
      i.addEventListener("blur", () => end(true));
      box.replaceChildren(i);
      i.focus();
      i.select();
    }
    let shown = null;
    function show(again) {
      if (!again && shown === tapes.list && !tapes.why) return;
      // Not while a name is typed.
      if (!again && list.contains(document.activeElement) && document.activeElement.matches("input:not([type=range])")) return;
      shown = tapes.list;
      rows.clear();
      list.textContent = "";
      list.title = tapes.folder && "The files are in " + tapes.folder;
      if (tapes.why) return list.append(el("p", "bad", tapes.why));
      if (!tapes.list) return;
      if (!tapes.list.length) return list.append(el("p", "muted", "No recordings yet. Press Record, or import a sound file."));
      for (const t of tapes.list) {
        const r = el("div", "rec-row"), b = button("▶", () => play(t), "rec-play", `Play “${t.name}”`), text = el("div", "rec-text"), title = el("b", "", t.name), more = el("small", "muted", about(t)), seek = el("input", "hidden");
        title.title = t.name;
        Object.assign(seek, { type: "range", min: 0, max: Math.ceil(t.seconds), step: 0.1 });
        seek.setAttribute("aria-label", "Position");
        seek.addEventListener("input", () => { if (deck?.name === t.name) deck.seek(+seek.value); });
        text.append(title, more, seek);
        const save = el("a", "button", "⤓");
        Object.assign(save, { href: tapeName(t.name), download: t.name + ".wav", title: "Export: save as a WAV file" });
        save.setAttribute("aria-label", save.title);
        save.addEventListener("click", (ev) => { if (editor) ev.preventDefault(); });
        const edit = button("✎", () => rename(t, text), "", "Rename");
        const gone = button("✕", async () => {
          if (gone.textContent !== "Delete?") {
            gone.textContent = "Delete?";
            gone.classList.add("danger");
            return setTimeout(() => { gone.textContent = "✕"; gone.classList.remove("danger"); }, 3000);
          }
          stop(t);
          const x = await api("DELETE", "/" + tapeName(t.name)).catch(() => null);
          if (!x?.ok) refused(x, "Not deleted");
        }, "", "Delete");
        r.append(b, text, edit, save, gone);
        list.append(r);
        rows.set(t.name, { r, b, more, seek, t });
      }
    }
    let noted = "", airName = "";
    function draw() {
      const d = recordings.get(id), airs = state("sound.playing") || "";
      e.classList.toggle("on", !!d);
      rec.textContent = d ? "■ Stop" : "● Record";
      radio.disabled = voiceOn.disabled = !!d || !may;
      for (const k of ["radio", "microphone"]) bar(meters[k], d?.[k] || 0);
      info.textContent = d ? (d.waiting ? "Waiting for sound" : "● " + clock(d.seconds)) : airs ? "On air" : "";
      info.classList.toggle("bad", !d && !!airs);
      vol.classList.toggle("hidden", !here.checked);
      level.classList.toggle("hidden", !air.checked);
      if (document.activeElement !== level && !waiting) level.value = state("sound.level") ?? -6;
      showLevel();
      e.classList.toggle("airs", air.checked);
      for (const [n, x] of rows) {
        const mine = deck?.name === n, sent = airs === n;
        x.b.textContent = mine || sent ? "■" : "▶";
        x.r.classList.toggle("on", mine || sent);
        x.r.classList.toggle("sent", sent);
        x.seek.classList.toggle("hidden", !mine || sent);
        if (mine) { if (!x.seek.matches(":active")) x.seek.value = deck.at(); x.more.textContent = `${sent ? "On air · " : ""}${clock(deck.at())} of ${clock(x.t.seconds)}`; }
        else x.more.textContent = sent ? `On air · ${clock(x.t.seconds)}` : about(x.t);
      }
      const note = state("sound.note") || "";
      if (note !== noted) { noted = note; if (note) { deck?.stop(); tell("Not transmitted: " + note, true); } }
    }
    noted = state("sound.note") || "";
    tell("");
    if (!editor && !tapes.asked) loadTapes();
    show(true);
    draw();
    return {
      el: e,
      show() { show(); draw(); },
      changed: draw,
      tapes() { show(true); draw(); },
      watches: (k) => k.startsWith("var.") || /\.sound\.(playing|note|level)$/.test(k),
      again(k) {
        // Stopped on air: here as well.
        if (/\.sound\.playing$/.test(k || "") && airName && !state("sound.playing") && deck?.name === airName) deck.stop();
        airName = state("sound.playing") || "";
        draw();
      },
    };
  }

  // Send a spot to DX clusters: the call and comment typed here, the
  // frequency of the radio. `radio` and `more` are functions.
  const spotTo = () => Object.entries(app.profile?.endpoints || {})
    .filter(([n, x]) => x.kind === "dx_cluster" && x.send_spots && !(app.profile.disabled || []).includes(n)).map(([n]) => n);
  function spotForm(d, radio, enabled) {
    const e = el("form", "pc-spotting"), rows = el("div", "q-rows"), says = el("p", "pc-says"), line = el("code");
    const box = (cls, title, more) => {
      const l = el("label", cls, title), i = el("input");
      Object.assign(i, { type: "text", autocomplete: "off", spellcheck: false, disabled: !enabled, ...more });
      l.append(i);
      rows.append(l);
      return i;
    };
    const who = box("q-call", "Call", { maxLength: 20, enterKeyHint: "send", value: d.call ?? "" });
    const text = box("q-text", "Comment", { maxLength: 30, enterKeyHint: "send", value: d.text ?? "", placeholder: "CW up 2" });
    who.setAttribute("autocapitalize", "characters");
    const to = el("div", "q-also"), foot = el("div", "pc-actions"), send = el("button", "primary", "Send spot");
    send.disabled = !enabled;
    foot.append(send);
    rows.append(to);
    e.append(rows, line, says, foot);
    const tell = (t, bad = false) => { says.textContent = says.title = t; says.classList.toggle("bad", bad); };
    const call = () => who.value.trim().toUpperCase();
    const hz = () => Number(app.state.get(`radio.${radio()}.rx1.vfo.a.freq`)) || 0;
    const khz = (f) => (Math.round(f / 100) / 10).toFixed(1);
    let drawn = null, busy = false;
    function draw() {
      const all = spotTo();
      if (all.join() !== drawn) {
        drawn = all.join();
        to.replaceChildren(...all.map((n, i) => {
          const l = el("label"), b = el("input");
          Object.assign(b, { type: "checkbox", value: n, disabled: !enabled, checked: keep.get("spot." + n) ?? i === 0 });
          b.addEventListener("input", () => keep.set("spot." + n, b.checked));
          l.append(b, n);
          return l;
        }));
        if (!all.length) tell("No DX cluster takes spots yet: allow it under Devices", true);
      }
      // What goes out, before it does.
      line.textContent = hz() ? ["dx", khz(hz()), call() || "…", text.value.trim()].filter(Boolean).join(" ") : "The radio has not reported its frequency yet";
    }
    for (const [k, i] of [["call", who], ["text", text]]) i.addEventListener("input", () => { d[k] = i.value; tell(""); draw(); });
    e.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (editor || !enabled || busy) return;
      const list = [...to.querySelectorAll("input:checked")].map((b) => b.value), spot = { call: call(), hz: hz(), comment: text.value.trim() };
      if (!spot.call) { tell("Type a callsign first", true); return who.focus(); }
      if (!spot.hz) return tell("The radio has not reported its frequency yet", true);
      if (!list.length) return tell("Tick where the spot goes", true);
      busy = send.disabled = true;
      tell("Sending…");
      const out = await Promise.all(list.map(async (n) => {
        const r = await api("POST", "/api/spots/" + encodeURIComponent(n), spot).catch(() => null);
        if (!r?.ok) return [false, `${n}: not sent. ${r?.data?.message || "ShackHub does not answer"}`];
        return [true, r.data.confirmed ? `${n}: spotted` : `${n}: sent, ${r.data.answer ? "it says: " + r.data.answer : "but the cluster has not shown it yet"}`, r.data.confirmed];
      }));
      busy = send.disabled = false;
      tell(`${spot.call} ${khz(spot.hz)} · ${out.map((o) => o[1]).join(" · ")}`, out.some((o) => !o[0]));
      // Keep what was typed until every cluster has it.
      if (out.every((o) => o[2]) && call() === spot.call) { d.call = d.text = who.value = text.value = ""; draw(); }
    });
    draw();
    return { el: e, draw, who };
  }
  function sendSpot(id, c, ctx) {
    const e = el("div", "pc pc-qso"), head = el("div", "pc-head"), now = el("span", "pc-value"), key = `${name}/${id}`;
    const radio = () => ctx.key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const form = spotForm(drafts.get(key) || drafts.set(key, {}).get(key), radio, ctx.enabled);
    head.append(el("span", "pc-label", c.label ?? id), now);
    e.append(head, form.el);
    const draw = () => {
      const f = app.state.get(`radio.${radio()}.rx1.vfo.a.freq`);
      now.textContent = f ? fmtFreq(f) : "–";
      form.draw();
    };
    draw();
    return { el: e, show: draw, watches: (k) => k.startsWith("var.") || k.endsWith(".rx1.vfo.a.freq"), again: draw };
  }
  // The same from the QSO form.
  // ------------------------------------------------------- who is that?
  // The page of a station abroad or portable is the one of its own callsign.
  const homeCall = (call) => {
    const parts = call.split("/"), own = parts.filter((p) => /\d[A-Z]+$/.test(p));
    return (own.length ? own : parts).reduce((a, b) => (b.length > a.length ? b : a));
  };
  // The middle of a locator, as [latitude, longitude].
  function gridPlace(grid) {
    const m = /^([A-R])([A-R])(\d)(\d)(?:([A-X])([A-X]))?/.exec(String(grid ?? "").toUpperCase());
    if (!m) return null;
    const n = (c, from) => c.charCodeAt(0) - from.charCodeAt(0);
    const lon = n(m[1], "A") * 20 + +m[3] * 2 - 180 + (m[5] ? (n(m[5], "A") + 0.5) / 12 : 1);
    const lat = n(m[2], "A") * 10 + +m[4] - 90 + (m[6] ? (n(m[6], "A") + 0.5) / 24 : 0.5);
    return [lat, lon];
  }
  // The short way from the own station to [latitude, longitude].
  function bearing(b) {
    const a = gridPlace(app.profile?.station?.grid), r = Math.PI / 180;
    if (!a || !b) return null;
    const [f, g, l] = [a[0] * r, b[0] * r, (b[1] - a[1]) * r];
    const h = Math.sin((g - f) / 2) ** 2 + Math.cos(f) * Math.cos(g) * Math.sin(l / 2) ** 2, km = Math.round(2 * 6371 * Math.asin(Math.min(1, Math.sqrt(h))));
    const at = Math.round(Math.atan2(Math.sin(l) * Math.cos(g), Math.cos(f) * Math.sin(g) - Math.sin(f) * Math.cos(g) * Math.cos(l)) / r + 360) % 360;
    return { km, at };
  }
  // "1234 km, 87°"
  function wayTo(grid) {
    const w = bearing(gridPlace(grid));
    return w?.km ? `${w.km} km, ${w.at}°` : "";
  }

  // ---------------------------------------------------------- places
  // Countries and cities by their English and German names, loaded when they
  // are needed.
  let atlas = null;
  const plain = (s) => s.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/ß/g, "ss").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
  // München is also typed as Muenchen.
  const typed = (s) => plain(s.toLowerCase().replace(/[äöü]/g, (c) => ({ ä: "ae", ö: "oe", ü: "ue" })[c]));
  const loadAtlas = () => atlas ??= fetch("places.json").then((r) => r.json()).then(({ countries, places: all }) => {
    const words = (...n) => [...new Set(n.filter(Boolean).flatMap((x) => [plain(x), typed(x)]))];
    const c = countries.map(([en, de, lat, lon, also = ""]) => ({ name: de && de !== en ? `${en} (${de})` : en, at: [lat, lon], names: words(en, de, ...also.split(" ")), in: [] }));
    return [...c, ...all.map(([en, de, region, n, lat, lon]) => ({
      name: `${de ? `${en} (${de})` : en}, ${region && plain(region) !== plain(en) ? region + ", " : ""}${countries[n][0]}`, at: [lat, lon], names: words(en, de), in: [...words(region), ...c[n].names],
    }))];
  }).catch((e) => { atlas = null; throw e; });
  // The best ones for what was typed: "paris", "paris, texas", "jn58".
  function findPlaces(all, text) {
    const grid = /^[A-R]{2}\d\d([A-X]{2})?$/i.test(text.trim()) && gridPlace(text.trim());
    if (grid) return [{ name: `Locator ${text.trim().slice(0, 4).toUpperCase()}${text.trim().slice(4).toLowerCase()}`, at: grid }];
    const [what, ...rest] = text.split(",").map(plain).filter(Boolean), found = [];
    if (!what) return [];
    const within = (names, w) => names.some((n) => n.startsWith(w) || n.includes(" " + w));
    for (const p of all) {
      if (!rest.every((w) => within(p.in, w))) continue;
      const how = p.names.includes(what) ? 0 : p.names.some((n) => n.startsWith(what)) ? 1 : within(p.names, what) ? 2 : p.in.some((n) => n.startsWith(what)) ? 3 : 4;
      if (how < 4) found.push([how, p]);
    }
    return found.sort((a, b) => a[0] - b[0]).slice(0, 6).map(([, p]) => p);
  }
  // ------------------------------------------------- where a callsign is from
  // Countries by prefix, loaded when they are needed. The call areas of the
  // large ones have a middle of their own.
  const AREAS = {
    "United States": { 1: [43.5, -71.5], 2: [42.5, -75], 3: [40.5, -77], 4: [34.5, -83], 5: [32.5, -95], 6: [37, -120], 7: [43, -113], 8: [40.5, -82.5], 9: [41, -88.5], 0: [42, -97] },
    Canada: { 1: [45, -63], 2: [47, -72], 3: [45, -79], 4: [50, -97], 5: [51, -106], 6: [52, -114], 7: [50, -122], 8: [65, -120], 9: [46.5, -66], VO1: [48, -54], VO2: [53, -62], VY0: [64, -70], VY1: [61, -135], VY2: [46.3, -63] },
    Australia: { 1: [-35.3, 149.1], 2: [-33, 149], 3: [-37.5, 145], 4: [-23, 148], 5: [-34, 138], 6: [-32, 117], 7: [-42, 147], 8: [-15, 132] },
    "Asiatic Russia": { 8: [57, 65], 9: [56, 75], 0: [54, 115] },
  };
  let prefixes = null;
  const loadPrefixes = () => prefixes ??= fetch("prefixes.json").then((r) => r.json())
    .then(({ countries }) => new Map(countries.flatMap(([name, lat, lon, all]) => all.split(" ").map((p) => [p, { name, at: [lat, lon] }]))))
    .catch((e) => { prefixes = null; throw e; });
  const isCall = (t) => t.length < 16 && /^([A-Z0-9]{1,4}\/)?([A-Z]{1,2}|[A-Z]\d|\d[A-Z]{1,2})\d{1,4}[A-Z]{1,6}(\/[A-Z0-9]{1,4}){0,2}$/i.test(t);
  // { name, at } of the country, or of the call area: EA8/DL1ABC is on the
  // Canary Islands. Nothing for a ship or an aircraft.
  function countryOf(all, call) {
    const parts = call.toUpperCase().split("/");
    let home = homeCall(call.toUpperCase());
    if (all.has(home)) home = parts.find((p) => isCall(p) && !all.has(p)) ?? home; // VP2E/K1AA
    const rest = parts.filter((p) => p !== home);
    if (rest.some((p) => /^(MM|AM)$/.test(p))) return null;
    const abroad = rest.find((p, i) => /^[A-Z0-9]*[A-Z][A-Z0-9]*$/.test(p) && !(p === parts.at(-1) && /^([A-Z]|QRPP?|LH|LGT|PM)$/.test(p)));
    const area = rest.find((p) => /^\d$/.test(p));
    const sign = abroad ?? (area ? home.replace(/\d(?=\D*$)/, area) : home);
    if (!abroad && /^KG4([A-Z]|[A-Z]{3})$/.test(sign)) return { name: "United States, area 4", at: AREAS["United States"][4] };
    for (let n = sign.length; n; n--) {
      const c = all.get(sign.slice(0, n));
      if (!c) continue;
      const own = AREAS[c.name], digit = /^[A-Z]+(\d)/.exec(sign)?.[1], at = own?.[sign.slice(0, 3)] ?? own?.[digit];
      return at ? { name: `${c.name}, area ${digit}`, at } : c;
    }
    return null;
  }
  // What Wavelog and QRZ.com know about a station, as far as they are set up.
  async function whoIs(call, radio, tell) {
    const place = logPlace(radio), band = String(app.state.get(`radio.${radio}.rx1.band`) ?? ""), found = {};
    const ask = async (to) => (await api("GET", to).catch(() => null)) ?? { data: { message: "No answer from ShackHub" } };
    tell?.(found, place || app.profile?.qrz);
    if (place) {
      const q = new URLSearchParams({ account: place.account, radio, mode: "", call, callbook: true });
      const a = await ask(`/api/qsos/${encodeURIComponent(place.endpoint)}/lookup?${q}`), k = a.data;
      if (a.ok) Object.assign(found, { name: k.name, grid: k.grid, country: k.country && country(k.country),
        worked: k.worked_band ? `worked on ${band}` : k.worked ? `worked before, new on ${band || "this band"}` : "not worked yet" });
      else found.bad = k?.message ?? "";
    }
    if (app.profile?.qrz && !(found.name && found.grid)) {
      const a = await ask("/api/callbook?call=" + encodeURIComponent(call));
      if (a.ok) for (const k of ["name", "grid", "country"]) found[k] ||= a.data[k];
      else found.bad = [found.bad, a.data?.message].filter(Boolean).join(" · ");
    }
    return found;
  }
  // Away from home the locator of the callbook is the wrong one.
  const gridOf = (call, found) => (call.includes("/") || !gridPlace(found.grid) ? null : found.grid);

  // The compasses of this page that can turn: { el, rotator, name, reaches, turn }.
  const compasses = new Set();

  // A card about a station, with links to its pages. It leaves the rest of the
  // page usable, above all what stops the transmitter. It does not close by a
  // click beside it: that click could call a station.
  let whoCard = null;
  function lookUp(call, radio, from) {
    whoCard?.close();
    const box = el("dialog", "who-card"), about = el("p", "", ""), more = el("p", "muted", ""), links = el("div", "who-links"), close = el("button", "", "×");
    Object.assign(close, { type: "button", title: "Close" });
    close.setAttribute("aria-label", "Close");
    const top = el("div", "who-top"), home = encodeURIComponent(homeCall(call));
    top.append(el("b", "", call), close);
    const place = logPlace(radio), url = app.profile?.endpoints?.[place?.endpoint]?.url;
    for (const [name, to] of [["QRZ.com", "https://www.qrz.com/db/" + home], ["HamQTH", "https://www.hamqth.com/" + home],
      ...(/^https?:\/\//.test(url ?? "") ? [["Wavelog", wavelogPage(url) + "qso/log_qso?callsign=" + encodeURIComponent(call)]] : [])]) {
      const a = el("a", "button", name);
      Object.assign(a, { href: to, target: "_blank", rel: "noopener noreferrer" });
      links.append(a);
    }
    box.append(top, about, more, links);
    const had = document.activeElement, away = (ev) => { if (ev.key === "Escape") box.close(); };
    // Over a dialog that blocks the page only what is in it can be used.
    (from?.closest("dialog") ?? document.body).append(box);
    box.show();
    had?.focus?.({ preventScroll: true });
    const r = from?.getBoundingClientRect() ?? { left: 0, bottom: 0, top: 0 }, fit = (v, size, room) => Math.max(8, Math.min(v, room - size - 8)) + "px";
    const put = () => {
      const below = r.bottom + 6 + box.offsetHeight < innerHeight;
      box.style.left = fit(r.left, box.offsetWidth, innerWidth);
      box.style.top = fit(below ? r.bottom + 6 : r.top - 6 - box.offsetHeight, box.offsetHeight, innerHeight);
    };
    put();
    whoCard = box;
    document.addEventListener("keydown", away);
    addEventListener("resize", put);
    close.addEventListener("click", () => box.close());
    box.addEventListener("close", () => { document.removeEventListener("keydown", away); removeEventListener("resize", put); if (whoCard === box) whoCard = null; box.remove(); });
    (async () => {
      const say = (found, wait, rough) => {
        const grid = gridOf(call, found), w = !grid && rough && bearing(rough.at);
        const away = grid ? wayTo(grid) : w ? `about ${w.at}°, ${w.km} km (middle of ${rough.name})` : "";
        about.textContent = [found.name, found.country, found.grid].filter(Boolean).join(" · ") || (wait ? "Looking…" : "");
        more.textContent = [away, found.worked, found.bad].filter(Boolean).join(" · ");
        for (const p of [about, more]) p.classList.toggle("hidden", !p.textContent);
        if (!wait) {
          const at = grid ? bearing(gridPlace(grid)) : w, here = [...compasses].filter((c) => c.el.isConnected);
          const ready = at ? here.filter((c, i) => here.findIndex((x) => x.rotator === c.rotator) === i) : [];
          for (const c of ready) {
            const b = el("button", "", `Turn ${ready.length > 1 ? c.name + " " : ""}to ${at.at}°`);
            Object.assign(b, { type: "button", disabled: !c.reaches(at.at) });
            if (b.disabled) b.title = "The rotator can't point there";
            b.addEventListener("click", () => { c.turn(at.at); box.close(); });
            links.append(b);
          }
        }
        put();
      };
      const found = await whoIs(call, radio, say), all = await loadPrefixes().catch(() => null);
      if (box.isConnected) say(found, false, all && countryOf(all, call));
    })();
  }
  // Beside a callsign in a list, where a click on the line does something else.
  function whoButton(call, radio) {
    const b = el("button", "who-ask", "i");
    Object.assign(b, { type: "button", title: `Who is ${call}?` });
    b.setAttribute("aria-label", b.title);
    b.addEventListener("click", (ev) => { ev.stopPropagation(); if (!editor) lookUp(call, radio(), b); });
    return b;
  }

  function spotDialog(call, radio) {
    const box = el("dialog", "voice qsos"), close = el("button", "", "Close"), form = spotForm({ call }, () => radio, true);
    close.type = "button";
    close.addEventListener("click", () => box.close());
    form.el.lastChild.append(close);
    const timer = setInterval(form.draw, 300); // the radio may be tuned meanwhile
    box.append(el("h2", "", "Send a spot"), form.el);
    box.addEventListener("close", () => { clearInterval(timer); box.remove(); });
    document.body.append(box);
    box.showModal();
    form.who.focus();
  }

  // Log a QSO to Wavelog. ShackHub takes frequency, band, power and time from
  // the radio and its own clock, and keeps the QSO until Wavelog has it.
  const QSO_MODES = ["SSB", "CW", "AM", "FM", "FT8", "FT4", "RTTY", "PSK31", "PSK63", "JS8", "OLIVIA", "SSTV", "C4FM", "DMR", "DSTAR", "FREEDV"];
  const drafts = new Map(); // what was typed, for when the panel is drawn anew
  const keep = {
    get(k) { try { return JSON.parse(localStorage.getItem("shackhub.qso." + k)); } catch { return null; } },
    set(k, v) { try { localStorage.setItem("shackhub.qso." + k, JSON.stringify(v)); } catch { /* private mode */ } },
  };
  // Each operator has their own station location for a radio: the one chosen
  // last, else one with their callsign.
  const myCall = () => app.profile?.station?.call?.toUpperCase() ?? "";
  const isMine = (s) => !!myCall() && s.call?.toUpperCase() === myCall();
  // Worth a warning: the QSOs would go into the log of somebody else.
  const notMine = (s) => (myCall() && s?.call && !isMine(s) ? `This station location is for ${s.call.toUpperCase()}, but the operator is ${myCall()}` : "");
  const placeKept = (radio) => keep.get(`place.${radio}.${myCall()}`);
  const keepPlace = (radio, v) => keep.set(`place.${radio}.${myCall()}`, v);
  // Where the QSOs of a radio go: as chosen in a Log QSO form, else the active
  // station location.
  const logbooks = (radio) => Object.entries(app.profile?.endpoints || {})
    .filter(([n, x]) => x.kind === "wavelog" && x.radios?.[radio] && !(app.profile.disabled || []).includes(n)).map(([n]) => n);
  function logPlace(radio) {
    const all = logbooks(radio)
      .flatMap((n) => (keep.get("places." + n) || []).flatMap((p) => p.stations.map((s) => ({ endpoint: n, account: p.account, station: s.id, active: s.active, call: s.call, me: isMine(s) }))));
    const last = placeKept(radio), own = all.filter((x) => x.me);
    const mine = (own.length ? own : all).filter((x) => String(app.state.get(`radio.${x.endpoint}.assign.${radio}`) ?? "").split(",").includes(x.account));
    return all.find((x) => JSON.stringify([x.endpoint, x.account, x.station]) === last) ?? mine.find((x) => x.active) ?? mine[0] ?? own.find((x) => x.active) ?? own[0] ?? all.find((x) => x.active) ?? all[0];
  }
  function logTargets(radio) {
    const eps = Object.entries(app.profile?.endpoints || {}).filter(([n]) => !(app.profile.disabled || []).includes(n));
    const pick = logPlace(radio), others = eps.filter(([n, x]) => x.kind === "logger" && x.send_to && (keep.get("send." + n) ?? true)).map(([endpoint]) => ({ endpoint }));
    return [...others, ...(pick ? [{ endpoint: pick.endpoint, account: pick.account, station: pick.station }] : [])];
  }
  // An account that can't be asked now keeps the locations known before.
  function keepPlaces(n, data) {
    const old = keep.get("places." + n) || [];
    keep.set("places." + n, data.map((p) => ({ account: p.account,
      stations: p.stations.length ? p.stations : old.find((o) => o.account === p.account)?.stations ?? [] })));
  }
  // Ask for the station locations, unless one of the operator is known.
  async function loadPlaces(radio) {
    for (const [n, x] of Object.entries(app.profile?.endpoints || {})) {
      if (x.kind !== "wavelog" || !x.radios?.[radio] || keep.get("places." + n)?.some((p) => p.stations.some((s) => !myCall() || isMine(s)))) continue;
      const r = await api("GET", `/api/qsos/${encodeURIComponent(n)}/stations`).catch(() => null);
      if (r?.ok) keepPlaces(n, r.data);
    }
  }
  const wavelogPage = (url) => url.trim().replace(/\/+$/, "").replace(/\/index\.php$/, "") + "/index.php/";
  // GERMANY, from Wavelog, as it is written.
  const country = (t) => t.toLowerCase().replace(/(^|[\s(\-.])(?!(?:of|and|the)\b)\p{L}/gu, (m) => m.toUpperCase());
  // The contest and its number. ShackHub keeps them, the same for every page,
  // and counts when it logs a QSO.
  const FT8_CONTESTS = { "ARRL-DIGI": "ARRL Digital Contest", "WW-DIGI": "WW Digi Contest" }; // with the locator as the exchange
  const CONTESTS = [...Object.keys(FT8_CONTESTS), "ARRL-RTTY", "ARRL-DX-CW", "ARRL-DX-SSB", "BARTG-RTTY", "CQ-WPX-CW", "CQ-WPX-RTTY", "CQ-WPX-SSB", "CQ-WW-CW", "CQ-WW-RTTY", "CQ-WW-SSB", "DARC-WAEDC-CW", "DARC-WAEDC-RTTY", "DARC-WAEDC-SSB", "IARU-HF"];
  const contest = { on: false, name: "", sent: "001", count: true };
  const windows = new Set(); // Log QSO in a window is none of the views
  function contestShow(now) {
    for (const k of Object.keys(contest)) if (k in now) contest[k] = now[k];
    for (const v of [...views.values(), ...windows]) v.contest?.();
  }
  // Says why it did not work.
  let contestSaved = Promise.resolve();
  function contestSet(what) {
    const old = { ...contest };
    contestShow(what);
    return contestSaved = contestSaved.then(async () => {
      const r = await api("PUT", "/api/contest", what).catch(() => null);
      if (r?.ok) return "";
      contestShow(Object.fromEntries(Object.keys(what).map((k) => [k, old[k]])));
      return "Not changed: " + (r?.data?.message || "ShackHub does not answer");
    });
  }
  const contestCount = () => { if (contest.count && /^\d+$/.test(contest.sent)) contestSet({ sent: String(+contest.sent + 1).padStart(contest.sent.length, "0") }); };
  function logQso(id, c, ctx) {
    const e = el("form", "pc pc-qso"), says = el("p", "pc-says"), now = el("span", "pc-value");
    const head = el("div", "pc-head"), foot = el("div", "pc-actions");
    const key = `${name}/${id}`;
    const d = drafts.get(key) || drafts.set(key, { typed: {}, own: {} }).get(key);
    const resolve = (k) => k.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const radio = () => resolve(ctx.key).match(/^radio\.([^.]+)\./)?.[1] ?? "";
    const state = (k) => app.state.get(`radio.${radio()}.${k}`);
    // The Wavelog entries that know this radio.
    const logs = () => Object.entries(app.profile?.endpoints || {})
      .filter(([n, x]) => x.kind === "wavelog" && x.radios?.[radio()] && !(app.profile.disabled || []).includes(n));

    // Other logging programs that take QSOs, such as N1MM; for any radio.
    const others = () => Object.entries(app.profile?.endpoints || {})
      .filter(([n, x]) => x.kind === "logger" && x.send_to && !(app.profile.disabled || []).includes(n)).map(([n]) => n);

    const fields = {};
    const field = (k, title, input, more = {}) => {
      const l = el("label", "q-" + k, title);
      Object.assign(input, { disabled: !ctx.enabled, ...more });
      if (input.tagName === "INPUT") Object.assign(input, { autocomplete: "off", spellcheck: false, type: "text" });
      l.append(input);
      fields[k] = input;
      input.addEventListener("input", () => {
        d.own[k] = input.value !== "";
        d.typed[k] = input.value;
        if (k === "call") anew();
      });
      return l;
    };
    // The same QSO, as long as it is not logged everywhere: it keeps its number.
    const anew = () => { if (d.id) { d.id = ""; d.has = []; showContest(); } };
    const mode = el("select"), place = el("select");
    const rows = el("div", "q-rows");
    rows.append(
      field("call", "Call", el("input"), { maxLength: 20, enterKeyHint: "send" }),
      field("rst_sent", "RST sent", el("input"), { maxLength: 10 }),
      field("rst_rcvd", "RST rcvd", el("input"), { maxLength: 10 }),
      field("mode", "Mode", mode),
      field("name", "Name", el("input"), { maxLength: 60 }),
      field("grid", "Locator", el("input"), { maxLength: 8 }),
      field("place", "Station location", place),
      field("comment", "Comment", el("input"), { maxLength: 200 }),
    );
    const race = el("div", "q-race"), names = el("datalist"), counts = el("input"), counting = el("label", "q-counts", "Counts up");
    names.id = "contests-" + id.replace(/\W/g, "-");
    names.append(...CONTESTS.map((n) => new Option(n, n)));
    Object.assign(counts, { type: "checkbox", disabled: !ctx.enabled });
    counting.prepend(counts);
    counting.title = "Off for an exchange that stays the same, such as an age or a zone";
    race.append(
      field("contest", "Contest", el("input"), { maxLength: 40 }),
      field("exch_sent", "Exchange sent", el("input"), { maxLength: 30 }),
      counting,
      field("exch_rcvd", "Exchange rcvd", el("input"), { maxLength: 30 }),
      names,
    );
    fields.contest.setAttribute("list", names.id);
    fields.contest.title = "The name Wavelog and ADIF use, such as ARRL-RTTY";
    for (const k of ["contest", "exch_sent", "exch_rcvd"]) fields[k].setAttribute("autocapitalize", "characters");
    fields.contest.addEventListener("change", () => contestHere({ name: fields.contest.value.trim().toUpperCase() }));
    fields.exch_sent.addEventListener("change", () => contestHere({ sent: fields.exch_sent.value.trim().toUpperCase() }));
    counts.addEventListener("change", () => contestHere({ count: counts.checked }));
    rows.append(race);
    const also = el("div", "q-also"); // which of the other programs get it
    rows.append(also);
    fields.call.setAttribute("autocapitalize", "characters");
    const send = el("button", "primary", "Log QSO"), clear = el("button", "", "Clear"), late = el("button", "", "");
    clear.type = late.type = "button";
    send.disabled = clear.disabled = !ctx.enabled;
    late.disabled = !ctx.enabled;
    const open = el("a", "button", "Open Wavelog");
    open.target = "_blank";
    open.rel = "noopener";
    // For the call typed here, or the one just logged.
    const spot = el("button", "", "Spot");
    spot.type = "button";
    spot.title = "Send this station to a DX cluster";
    spot.disabled = !ctx.enabled;
    spot.addEventListener("click", () => { if (!editor) spotDialog(call() || d.last || "", radio()); });
    const ask = el("button", "", "Look up");
    Object.assign(ask, { type: "button", title: "Who is this station?" });
    ask.addEventListener("click", () => { const who = call() || d.last; if (editor) return; if (who) return lookUp(who, radio(), ask); tell("Type a callsign first", true); fields.call.focus(); });
    const compete = el("button", "", "Contest");
    Object.assign(compete, { type: "button", disabled: !ctx.enabled, title: "Fields for a contest: its name and the exchange" });
    compete.addEventListener("click", () => { if (!editor) contestHere({ on: !contest.on }); });
    const contestHere = async (what) => { const no = await contestSet(what); if (no) tell(no, true); };
    function showContest() {
      race.classList.toggle("hidden", !contest.on);
      compete.setAttribute("aria-pressed", contest.on);
      compete.classList.toggle("on", contest.on);
      counts.checked = contest.count;
      for (const [k, v] of [["contest", contest.name], ["exch_sent", contest.sent]]) if (document.activeElement !== fields[k] && !(d.id && k === "exch_sent")) fields[k].value = v;
    }
    foot.append(send, clear, ask, spot, compete, open, late);
    head.append(el("span", "pc-label", c.label ?? id), now);
    e.append(head, rows, says, foot);
    const tell = (text, bad = false) => { says.textContent = says.title = text; says.classList.toggle("bad", bad); };

    // ------------------------------------------------ mode and reports
    const RADIO_MODES = { USB: "SSB", LSB: "SSB", SSB: "SSB", CW: "CW", CWU: "CW", CWL: "CW", CWR: "CW", "CW-R": "CW", "CW-U": "CW", "CW-L": "CW", AM: "AM", SAM: "AM", DSB: "AM", AMN: "AM",
      FM: "FM", NFM: "FM", FMN: "FM", WFM: "FM", RTTY: "RTTY", RTTYL: "RTTY", RTTYU: "RTTY", RTTYR: "RTTY", FSK: "RTTY", FSKR: "RTTY" };
    const ofRadio = () => RADIO_MODES[String(state("rx1.mode") ?? "").toUpperCase()] ?? "";
    const usual = (m) => (["CW", "RTTY", "PSK31", "PSK63"].includes(m) ? "599" : ["FT8", "FT4", "JS8", ""].includes(m) ? "" : "59");
    function modes() {
      const auto = ofRadio();
      if (mode.dataset.auto !== auto || !mode.options.length) {
        mode.dataset.auto = auto;
        const first = el("option", "", auto || "Choose…");
        first.value = "";
        mode.replaceChildren(first, ...QSO_MODES.filter((m) => m !== auto).map((m) => el("option", "", m)));
      }
      mode.value = d.typed.mode ?? "";
      if (mode.selectedIndex < 0) { d.typed.mode = ""; mode.value = ""; }
      const rst = usual(mode.value || auto);
      for (const k of ["rst_sent", "rst_rcvd"]) if (!d.own[k]) fields[k].value = rst;
    }
    mode.addEventListener("input", () => { modes(); look(false); });

    // ------------------------------------------------ station locations
    // All of them, of every account. The last list is kept: a QSO can be
    // logged while Wavelog is down.
    let loaded = "", reload = 0, known = [];
    const other = el("div", "q-other bad hidden");
    other.setAttribute("role", "status");
    says.before(other);
    function foreign() {
      other.textContent = other.title = notMine(known.find((x) => x.v === place.value)?.s);
      other.classList.toggle("hidden", !other.textContent);
    }
    const mark = (n, account, s) => JSON.stringify([n, account, s]);
    function places() {
      const groups = logs().flatMap(([n]) => (keep.get("places." + n) || []).map((p) => ({ n, ...p })));
      const all = [], many = groups.filter((g) => g.stations.length).length > 1;
      place.textContent = "";
      for (const g of groups) {
        if (!g.stations.length) continue;
        const to = many ? el("optgroup") : place;
        if (many) { to.label = logs().length > 1 ? `${g.account} (${g.n})` : g.account; place.append(to); }
        for (const s of g.stations) {
          const o = el("option", "", [s.call, s.name, s.grid].filter(Boolean).join(" · "));
          o.value = mark(g.n, g.account, s.id);
          all.push({ v: o.value, g, s });
          to.append(o);
        }
      }
      // The one chosen last for this radio, else one with the operator's
      // callsign, best the active one of an account the radio reports to.
      const last = placeKept(radio()), own = all.filter((x) => isMine(x.s));
      const mine = (own.length ? own : all).filter(({ g }) => String(app.state.get(`radio.${g.n}.assign.${radio()}`) ?? "").split(",").includes(g.account));
      const pick = all.find((x) => x.v === last) ?? mine.find((x) => x.s.active) ?? mine[0] ?? own.find((x) => x.s.active) ?? own[0] ?? all.find((x) => x.s.active) ?? all[0];
      if (pick) place.value = pick.v; else place.append(el("option", "", "None yet"));
      known = all;
      link();
      foreign();
    }
    async function load() {
      const names = logs().map(([n]) => n);
      loaded = `${radio()} ${names} ${others()}`;
      places();
      place.parentElement.classList.toggle("hidden", !names.length && others().length > 0);
      also.replaceChildren(...others().map((n) => {
        const l = el("label"), box = el("input");
        box.type = "checkbox";
        box.value = n;
        box.disabled = !ctx.enabled;
        box.checked = keep.get("send." + n) ?? true;
        box.addEventListener("input", () => keep.set("send." + n, box.checked));
        l.append(box, names.length ? `also to ${n}` : `to ${n}`);
        return l;
      }));
      if (!names.length && others().length && radio()) return;
      if (!names.length) return tell(radio() ? `“${radio()}” does not report to Wavelog yet: set it up under Devices` : "Choose the radio for this form", true);
      if (!ctx.enabled || editor) return;
      for (const n of names) {
        const r = await api("GET", `/api/qsos/${encodeURIComponent(n)}/stations`).catch(() => null);
        if (r?.ok) keepPlaces(n, r.data);
        const bad = r?.ok ? r.data.filter((p) => p.problem) : [];
        const same = bad.length > 1 && bad.length === r.data.length && bad.every((p) => p.problem === bad[0].problem);
        const why = same ? bad[0].problem : bad.length ? bad.map((p) => `${p.account}: ${p.problem}`).join(". ") : r?.ok ? "" : r?.data?.message;
        if (!why) continue;
        if (!call() && !d.sent) tell("Station locations: " + why, true);
        clearTimeout(reload);
        reload = setTimeout(() => { if (e.isConnected) load(); }, 60000);
      }
      places();
    }
    place.addEventListener("input", () => { keepPlace(radio(), place.value); link(); foreign(); look(false); for (const v of views.values()) v.placed?.(); });
    const target = () => { try { const [endpoint, account, station] = JSON.parse(place.value); return { endpoint, account, station }; } catch { return null; } };

    // ------------------------------------------------ the other station
    const call = () => fields.call.value.trim().toUpperCase();
    const complete = (s) => /^[A-Z0-9/]{3,}$/.test(s) && /\d/.test(s) && /[A-Z]/.test(s);
    function link() {
      const url = app.profile?.endpoints?.[target()?.endpoint ?? logs()[0]?.[0]]?.url;
      open.classList.toggle("hidden", !/^https?:\/\//.test(url ?? ""));
      if (!url) return;
      const base = wavelogPage(url);
      open.href = base + (call() ? "qso/log_qso?callsign=" + encodeURIComponent(call()) : "qso?manual=0");
    }
    let asked = 0, timer = 0;
    async function look(callbook) {
      clearTimeout(timer);
      const n = ++asked, t = target(), who = call();
      if (!complete(who) || editor || !ctx.enabled) return;
      if (!t) return callbook && askQrz(n, who, true);
      const q = new URLSearchParams({ account: t.account, radio: radio(), mode: mode.value, call: who, callbook });
      const r = await api("GET", `/api/qsos/${encodeURIComponent(t.endpoint)}/lookup?${q}`).catch(() => null);
      if (n !== asked || call() !== who || !e.isConnected) return;
      if (!r?.ok) {
        tell(r?.data?.message || "No answer from ShackHub", true);
        if (callbook) askQrz(n, who, false);
        return;
      }
      const k = r.data, band = String(state("rx1.band") ?? "");
      for (const f of ["name", "grid"]) if (!d.own[f] && k[f]) d.typed[f] = fields[f].value = k[f];
      if (callbook) askQrz(n, who, false);
      tell([country(k.country), k.continent, k.worked_band_mode ? `worked on ${band} in this mode` : k.worked_band ? `worked on ${band}, new in this mode`
        : k.worked ? `worked before, new on ${band || "this band"}` : "not worked yet", k.confirmed && "confirmed", k.country && !k.country_confirmed && "country not confirmed yet"].filter(Boolean).join(" · "));
    }
    // QRZ.com itself, for what Wavelog did not know or without Wavelog.
    async function askQrz(n, who, alone) {
      const open = ["name", "grid"].filter((f) => !fields[f].value.trim());
      if (!app.profile?.qrz || (!open.length && !alone)) return;
      const r = await api("GET", "/api/callbook?call=" + encodeURIComponent(who)).catch(() => null);
      if (n !== asked || call() !== who || !e.isConnected) return;
      if (!r?.ok) return tell([!alone && says.textContent, r?.data?.message || "No answer from ShackHub"].filter(Boolean).join(" · "), alone);
      for (const f of open) if (!d.own[f] && r.data[f]) d.typed[f] = fields[f].value = r.data[f];
      if (alone) tell(r.data.name || r.data.grid || r.data.country ? r.data.country : "Not found at QRZ.com");
    }
    fields.call.addEventListener("input", () => {
      d.has = []; // another QSO
      d.taken = false;
      if (!call()) d.began = undefined; else d.began ??= performance.now();
      // What came from Wavelog belongs to the call before.
      for (const f of ["name", "grid"]) if (!d.own[f]) d.typed[f] = fields[f].value = "";
      asked++;
      tell("");
      link();
      clearTimeout(timer);
      timer = setTimeout(() => look(false), 500);
    });
    // The callbook only for a complete call: some have a daily limit.
    fields.call.addEventListener("change", () => look(true));

    // ------------------------------------------------ logging
    function empty() {
      const m = d.typed.mode;
      d.typed = m ? { mode: m } : {}; // the next QSO is in the same mode
      d.own = {};
      d.began = undefined;
      d.has = [];
      d.id = "";
      asked++;
      clearTimeout(timer);
      for (const [k, f] of Object.entries(fields)) if (f.tagName === "INPUT") f.value = d.typed[k] ?? "";
      showContest();
      modes();
      link();
      tell("");
    }
    clear.addEventListener("click", () => { empty(); fields.call.focus(); });
    e.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && ctx.enabled) { ev.preventDefault(); empty(); } });
    e.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (editor || !ctx.enabled || send.disabled) return;
      const t = target();
      if (!complete(call())) { tell("Type a callsign first", true); return fields.call.focus(); }
      const to = [...also.querySelectorAll("input:checked")].map((b) => b.value);
      if (!t && logs().length) return tell("There is no station location to log to yet", true);
      if (!t && !to.length) return tell("Tick where the QSO goes", true);
      if (!mode.value && !ofRadio()) { tell("Choose the mode: the radio does not say which one it is", true); return mode.focus(); }
      send.disabled = true;
      await contestSaved; // Enter right after typing the number
      clearTimeout(timer);
      asked++; // a late answer must not hide what is said here
      const v = (k) => fields[k].value.trim();
      const qso = { radio: radio(), call: call(), mode: mode.value,
        rst_sent: v("rst_sent"), rst_rcvd: v("rst_rcvd"), name: v("name"), grid: v("grid"), comment: v("comment"),
        ...(contest.on && { contest: v("contest"), exch_sent: v("exch_sent"), exch_rcvd: v("exch_rcvd"), serial: contest.count }) };
      if (contest.on && !qso.exch_rcvd) { send.disabled = false; tell("Type the exchange you received, or switch Contest off", true); return fields.exch_rcvd.focus(); }
      d.id ||= `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
      qso.id = d.id;
      // Asked again if no answer came: ShackHub knows whether it has this one.
      const post = async (endpoint, more) => {
        for (let i = 0; ; i++) {
          const r = await api("POST", `/api/qsos/${encodeURIComponent(endpoint)}`,
            { ...qso, ...more, age_s: (performance.now() - (d.began ?? performance.now())) / 1000 }).catch(() => null);
          if (r || i === 4) return r;
          tell("ShackHub does not answer, trying again…", true);
          await new Promise((done) => setTimeout(done, 2000));
        }
      };
      const why = (r) => r?.data?.message || "ShackHub does not answer";
      // The other programs first: they can't take a QSO later, Wavelog can.
      // One that has it does not get it again after another one failed.
      d.has ??= [];
      let r;
      for (const n of to) {
        if (d.has.includes(n)) continue;
        r = await post(n);
        if (!r?.ok) {
          send.disabled = false;
          return tell(`Not sent to ${n}: ${why(r)}. Log again, or untick ${n}.`, true);
        }
        d.has.push(n);
      }
      if (t) r = await post(t.endpoint, { account: t.account, station: t.station });
      send.disabled = false;
      if (t && !r?.ok) return tell("Not logged in Wavelog: " + why(r), true);
      d.last = qso.call;
      const sent = d.has, what = r ? `${r.data.call} on ${r.data.band} in ${r.data.mode}` : qso.call;
      empty();
      if (t) {
        d.sent = { id: r.data.id, what: sent.length ? `${what}, sent to ${sent.join(", ")}` : what };
        tell(`${d.sent.what}: saved, on its way to Wavelog`);
        follow();
      } else tell(`${what}: sent to ${sent.join(", ")}`);
      fields.call.focus();
      showContest(); // not while the number has the focus
    });
    // How the last QSO fares.
    async function follow() {
      const s = d.sent;
      if (!s) return;
      const r = await api("GET", "/api/qsos").catch(() => null);
      if (!r?.ok || d.sent !== s) return;
      const w = r.data.find((x) => x.id === s.id);
      const free = !call(); // or the line is about the next station by now
      if (!w) { d.sent = null; if (free) tell(`${s.what}: logged in Wavelog`); }
      else if (w.why && free) tell(`${s.what}: ${w.refused ? "refused. " : "saved, waiting. "}${w.why}`, w.refused);
    }
    late.addEventListener("click", () => { if (!editor) waitingQsos(); });

    function draw() {
      const f = state("rx1.vfo.a.freq"), m = state("rx1.mode");
      now.textContent = f ? [fmtFreq(f), m].filter(Boolean).join(" ") : "–";
      modes();
      const n = logs().reduce((sum, [l]) => sum + (Number(app.state.get(`radio.${l}.qso.waiting`)) || 0), 0);
      late.textContent = `${n} waiting`;
      late.classList.toggle("hidden", !n);
      spot.classList.toggle("hidden", !spotTo().length);
      if (`${radio()} ${logs().map(([l]) => l)} ${others()}` !== loaded) load();
    }
    for (const [k, f] of Object.entries(fields)) if (f.tagName === "INPUT" && d.typed[k]) f.value = d.typed[k];
    showContest();
    draw();
    if (d.sent) follow();
    return {
      el: e,
      show: draw,
      contest: showContest,
      // Not over what someone typed.
      take(s, r) {
        if (r !== radio() || (d.own.call && !d.taken)) return;
        fields.call.value = s;
        fields.call.dispatchEvent(new Event("input"));
        d.taken = true;
        fields.call.dispatchEvent(new Event("change"));
      },
      watches: (k) => k.startsWith("var.") || /^radio\.[^.]+\.(qso\.|rx1\.(mode|band|vfo\.a\.freq)$)/.test(k),
      again(k) { draw(); if (/\.qso\./.test(k ?? "")) follow(); },
    };
  }
  // QSOs that are not in Wavelog yet.
  function waitingQsos() {
    const box = el("dialog", "voice qsos"), list = el("div", "q-list"), foot = el("div", "voice-foot"), close = el("button", "", "Close");
    close.type = "button";
    close.addEventListener("click", () => box.close());
    foot.append(close);
    box.append(el("h2", "", "QSOs waiting for Wavelog"), list, foot);
    const act = async (method, w) => {
      const r = await api(method, "/api/qsos/waiting/" + encodeURIComponent(w.id));
      if (!r.ok) problem(r.data?.message || "That did not work.");
      fill();
    };
    async function fill() {
      const r = await api("GET", "/api/qsos").catch(() => null);
      if (!r?.ok) return list.replaceChildren(el("p", "bad", r?.data?.message || "No answer from ShackHub"));
      list.replaceChildren(...r.data.map((w) => {
        const row = el("div", "q-wait"), text = el("div"), again = el("button", "small", "Try again"), drop = el("button", "small danger", "Delete");
        text.append(el("b", "", w.call), ` ${w.band} ${w.mode} · ${w.time} UTC · ${w.account}`,
          el("small", w.refused ? "bad" : "muted", w.refused ? "Refused: " + w.why : w.why || "On its way"));
        again.addEventListener("click", () => act("POST", w));
        drop.addEventListener("click", () => {
          if (drop.dataset.sure) return act("DELETE", w);
          drop.dataset.sure = "1";
          drop.textContent = "Really delete?";
        });
        row.append(text, again, drop);
        return row;
      }));
      if (!r.data.length) list.append(el("p", "muted", "None: all QSOs are in Wavelog."));
    }
    fill();
    const timer = setInterval(() => { if (!list.querySelector("[data-sure]")) fill(); }, 3000);
    box.addEventListener("close", () => { clearInterval(timer); box.remove(); });
    document.body.append(box);
    box.showModal();
  }

  // Stored frequencies: click one to go there, store where the radio is.
  function memories(id, c, ctx) {
    const e = el("div", "pc pc-memories");
    const head = el("div", "pc-head"), list = el("div", "pc-list"), form = el("form", "hidden");
    head.append(el("span", "pc-label", c.label ?? id));
    e.append(head, list, form);
    const all = Object.entries(app.profile?.memories || {}).sort(([a, x], [b, y]) => x.freq - y.freq || a.localeCompare(b));
    const rows = new Map();
    // The receiver this control works, e.g. radio.sdr.rx1.
    const now = (k) => {
      const key = ctx.maps[0]?.action?.set?.key ?? "";
      const rx = key.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").replace(/\.memory$/, "");
      return app.state.get(`${rx}.${k}`);
    };
    const here = () => {
      const freq = now("vfo.a.freq"), mode = now("mode"), filter = now("filter.width");
      return { freq, ...(mode ? { mode: String(mode) } : {}), ...(filter > 0 ? { filter } : {}) };
    };
    const small = (text, run, cls = "") => {
      const b = el("button", "small " + cls, text);
      b.type = "button";
      b.addEventListener("click", run);
      return b;
    };
    const close = () => { form.classList.add("hidden"); list.classList.remove("hidden"); };
    function ask(name) { // no name: store a new one
      const old = name === undefined ? null : app.profile.memories[name];
      const what = old || here();
      if (!what.freq) return problem("The radio has not reported its frequency yet.");
      const field = el("input");
      field.maxLength = 40;
      field.setAttribute("aria-label", "Name of the memory");
      field.value = name ?? [mhz(what.freq / 1000), what.mode].filter(Boolean).join(" ");
      const bad = el("small", "bad");
      const act = async (method, to, body) => {
        const r = await api(method, "/api/memories/" + encodeURIComponent(to), body);
        if (r.ok && r.data?.ok) { close(); refreshProfile(); } else bad.textContent = r.data?.message || "It could not be saved.";
      };
      const save = (m) => {
        const to = field.value.trim();
        if (!to) { bad.textContent = "Give it a name."; return; }
        act("PUT", to, { ...m, ...(old ? { was: name } : {}) });
      };
      form.onsubmit = (ev) => { ev.preventDefault(); save(what); };
      const ok = el("button", "small primary", old ? "Rename" : "Store");
      const line = el("div", "pc-actions");
      line.append(ok);
      if (old) {
        line.append(small("Replace with current", () => (now("vfo.a.freq") ? save(here()) : problem("The radio has not reported its frequency yet."))),
          small("Delete", () => act("DELETE", name), "danger"));
      }
      line.append(small("Cancel", close));
      form.replaceChildren(el("small", "muted", describe(what)), field, line, bad);
      form.classList.remove("hidden");
      list.classList.add("hidden");
      field.focus();
      field.select();
    }
    const describe = (m) => [fmtFreq(m.freq), m.mode, m.filter && `${m.filter} Hz wide`].filter(Boolean).join(" · ");
    if (ctx.enabled) head.append(small("Store", () => ask()));
    for (const [name, m] of all) {
      const row = el("div", "pc-memory"), go = el("button");
      go.type = "button";
      go.disabled = !ctx.enabled;
      go.title = describe(m);
      go.append(el("b", "", name), el("span", "", fmtFreq(m.freq)), el("em", "", m.mode ?? ""));
      go.addEventListener("click", () => input(id, { choose: name }));
      row.append(go);
      if (ctx.enabled) {
        const more = small("⋯", () => ask(name));
        more.setAttribute("aria-label", `Change ${name}`);
        row.append(more);
      }
      list.append(row);
      rows.set(name, row);
    }
    if (!all.length) list.append(el("p", "muted", ctx.enabled ? "Nothing stored yet. “Store” keeps the frequency, mode and filter of the radio." : "Nothing stored yet."));
    return {
      el: e,
      show(s) { for (const [n, row] of rows) row.classList.toggle("on", n === s.text); },
    };
  }
  // A compass: the needle is where the antenna points, the open mark where it
  // turns to. Click or drag to a direction and let go to turn there.
  function rotator(id, c, ctx) {
    const NS = "http://www.w3.org/2000/svg";
    const e = el("div", "pc pc-rotator" + (ctx.enabled && ctx.maps.length ? " works" : ""));
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 200 200");
    const add = (tag, attrs, text) => {
      const n = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      if (text !== undefined) n.textContent = text;
      svg.append(n);
      return n;
    };
    const point = (deg, r) => {
      const a = (deg * Math.PI) / 180;
      return [100 + r * Math.sin(a), 100 - r * Math.cos(a)].map((n) => +n.toFixed(1));
    };
    add("circle", { class: "rose", cx: 100, cy: 100, r: 78 });
    const dead = add("path", { class: "dead", d: "" });
    for (let d = 0; d < 360; d += 10) {
      const [x1, y1] = point(d, 78), [x2, y2] = point(d, d % 30 ? 74 : 69);
      add("line", { class: "mark", x1, y1, x2, y2 });
    }
    for (const [i, t] of ["N", "E", "S", "W"].entries()) {
      const [x, y] = point(i * 90, 89);
      add("text", { x, y: y + 5 }, t);
    }
    const arrow = (cls, d) => { const n = add("path", { class: cls + " hidden", d }); n.style.transformOrigin = "100px 100px"; return n; };
    const target = arrow("target", "M100 24L92 38H108Z");
    const needle = arrow("needle", "M100 34L107 104H93Z");
    add("circle", { class: "hub", cx: 100, cy: 100, r: 9 });
    const aim = arrow("aim", "M100 100V26M93 37L100 24L107 37");
    const value = el("span", "pc-value", "–"), says = el("span", "pc-says");
    const head = el("div", "pc-head"), foot = el("div", "pc-head");
    head.append(el("span", "pc-label", c.label ?? id), value);
    const stop = el("button", "small", "Stop");
    stop.type = "button";
    stop.disabled = !(ctx.enabled && ctx.maps.length);
    stop.addEventListener("click", () => { cancel(); input(id, { choose: "stop" }); });
    foot.append(says, stop);
    const deg = (v) => `${Math.round(v) % 360}°`;
    // Favorite directions: a click turns there; while changing, it opens one.
    const works = ctx.enabled && ctx.maps.length > 0, chips = el("div", "pc-chips"), form = el("form", "hidden"), marks = [];
    const stored = Object.entries(app.profile?.directions || {}).sort(([a, x], [b, y]) => x - y || a.localeCompare(b));
    let changing = false;
    const small = (text, run, cls = "") => {
      const b = el("button", "small " + cls, text);
      b.type = "button";
      b.addEventListener("click", run);
      return b;
    };
    const close = () => { form.classList.add("hidden"); for (const n of [svg, foot, chips, where]) n.classList.remove("hidden"); way.classList.toggle("hidden", !goal); };
    function ask(name, place) { // no name: store a new one
      const old = name !== undefined, title = el("input"), to = el("input"), bad = el("small", "bad"), line = el("div", "pc-actions");
      Object.assign(title, { maxLength: 40, value: name ?? place?.name ?? "", placeholder: "Name, such as Japan", autocomplete: "off" });
      title.setAttribute("aria-label", "Name of the direction");
      Object.assign(to, { type: "number", min: 0, max: 360, step: 1, value: old ? app.profile.directions[name] : place ? place.at : heading === undefined ? "" : Math.round(heading) % 360 });
      to.setAttribute("aria-label", "Heading in degrees");
      const act = async (method, n, body) => {
        const r = await api(method, "/api/directions/" + encodeURIComponent(n), body);
        if (r.ok && r.data?.ok) { close(); refreshProfile(); } else bad.textContent = r.data?.message || "It could not be saved.";
      };
      form.onsubmit = (ev) => {
        ev.preventDefault();
        const n = title.value.trim();
        if (!n) { bad.textContent = "Give it a name."; return; }
        if (to.value === "") { bad.textContent = "Type a heading."; return; }
        act("PUT", n, { heading: Number(to.value), ...(old ? { was: name } : {}) });
      };
      line.append(el("button", "small primary", "Save"));
      if (old) line.append(small("Delete", () => act("DELETE", name), "danger"));
      line.append(small("Cancel", close));
      const pair = el("label", "", "Heading in degrees");
      pair.append(to);
      form.replaceChildren(title, pair, line, bad);
      form.classList.remove("hidden");
      for (const n of [svg, foot, chips, where, way, list]) n.classList.add("hidden");
      title.focus();
      title.select();
    }
    for (const [name, h] of stored) {
      const b = small(name, () => {
        if (changing) return ask(name);
        if (reaches(h)) input(id, { choose: String(h) }); else problem(`The rotator can't point to ${deg(h)}.`);
      });
      b.title = deg(h);
      b.disabled = !works;
      chips.append(b);
      marks.push([b, h]);
    }
    if (works) {
      const add = small("+ Save", () => ask(), "quiet");
      add.title = "Save the current heading as a favorite";
      chips.append(add);
      if (stored.length) {
        const change = small("Change", () => {
          changing = !changing;
          change.textContent = changing ? "Done" : "Change";
          chips.classList.toggle("changing", changing);
          paint();
        }, "quiet");
        change.title = "Rename a favorite, change its heading or delete it";
        chips.append(change);
      }
    }
    // ------------------------------------------ the way to a place
    const where = el("form", "pc-where"), to = el("input"), list = el("div", "pc-places hidden"), way = el("div", "pc-way hidden");
    let goal = null; // { name, km, at } of the place chosen
    Object.assign(to, { type: "search", placeholder: "City, country, locator or callsign", autocomplete: "off", maxLength: 100, enterKeyHint: "search" });
    to.setAttribute("aria-label", "Find the direction to a place");
    where.append(to);
    const shut = () => { list.classList.add("hidden"); list.replaceChildren(); };
    const noWay = () => { goal = null; way.classList.add("hidden"); paint(); };
    const turnTo = (h) => { if (reaches(h)) input(id, { choose: String(h) }); else problem(`The rotator can't point to ${deg(h)}.`); };
    function pick(p) {
      const w = bearing(p.at), back = w && (w.at + 180) % 360;
      shut();
      goal = { name: p.name, ...w };
      const text = el("span", "", `${p.name}: ${p.rough ? "about " : ""}${w.km.toLocaleString("en").replaceAll(",", " ")} km`), line = el("div", "pc-actions");
      text.title = p.name;
      if (works) {
        const short = small(`Turn to ${deg(w.at)}`, () => turnTo(w.at), "primary"), long = small(`Long path ${deg(back)}`, () => turnTo(back));
        for (const [b, h] of [[short, w.at], [long, back]]) if (!reaches(h)) { b.disabled = true; b.title = "The rotator can't point there"; }
        line.append(short, long, small("+ Save", () => ask(undefined, { name: p.short ?? p.name.split(/,| \(/)[0].slice(0, 40), at: w.at }), "quiet"));
      } else line.append(el("b", "", `${deg(w.at)}, long path ${deg(back)}`));
      way.replaceChildren(text, line);
      way.classList.remove("hidden");
      paint();
    }
    function offer(found, ...more) {
      list.replaceChildren(...found.map((p) => {
        const b = small("", () => { to.value = p.name.split(/,| \(/)[0]; pick(p); }), w = bearing(p.at);
        b.append(el("span", "", p.name), el("b", "", w ? deg(w.at) : ""));
        b.title = p.name;
        return b;
      }), ...more);
      list.classList.toggle("hidden", !list.childElementCount);
    }
    let asked = 0;
    async function look(enter) {
      const text = to.value.trim(), mine = ++asked;
      if (!text) { shut(); return noWay(); }
      if (editor) return;
      if (!gridPlace(app.profile?.station?.grid)) {
        const p = el("p", "", "First enter your own locator: "), a = el("a", "", "Settings → Your station");
        a.href = "#settings";
        p.append(a);
        return offer([], p);
      }
      const found = findPlaces(await loadAtlas().catch(() => []), text);
      const signs = isCall(text) && await loadPrefixes().catch(() => null);
      if (mine !== asked) return;
      if (signs) {
        const from = countryOf(signs, text), call = text.toUpperCase();
        // A locator such as JN58TD looks like a callsign too.
        if (enter) return found.length ? pick(found[0]) : station(call, from);
        const b = small("", () => station(call, from));
        b.append(el("span", "", from ? `${call}: ${from.name}` : `Look up ${call}`), el("b", "", from ? `≈ ${deg(bearing(from.at).at)}` : ""));
        return offer(found, b);
      }
      // Typed in full, or the only one.
      if (enter && found.length && (found.length === 1 || !found[0].names || found[0].names.includes(plain(text.split(",")[0])))) return pick(found[0]);
      const net = text.length > 2 && ["operator", "admin"].includes(app.me?.role) ? small("Search OpenStreetMap", () => online(text), "quiet") : null;
      if (enter && !found.length && net) return online(text);
      offer(found, ...(net ? [net] : found.length ? [] : [el("p", "", "Not found")]));
    }
    // A station: from its locator, else roughly from its country.
    async function station(call, from) {
      const mine = ++asked, radios = Object.values(app.profile?.endpoints || {}).flatMap((x) => (x.kind === "wavelog" ? Object.keys(x.radios || {}) : []));
      let found = {};
      if (["operator", "admin"].includes(app.me?.role)) {
        offer([], el("p", "", `Looking up ${call}…`));
        for (const r of radios) await loadPlaces(r);
        found = await whoIs(call, radios.find((r) => logPlace(r)) ?? "");
        if (mine !== asked) return;
      }
      const grid = gridOf(call, found);
      if (grid) return pick({ name: [call, found.name, grid].filter(Boolean).join(" · "), short: call, at: gridPlace(grid) });
      if (from) return pick({ name: `${call}, middle of ${from.name}`, short: call, at: from.at, rough: true });
      offer([], el("p", "", [`No direction for ${call}`, found.bad].filter(Boolean).join(". ")));
    }
    // Only when asked to: its rules forbid a search with every letter.
    async function online(text) {
      const mine = ++asked;
      offer([], el("p", "", "Searching…"));
      const r = await api("GET", "/api/places?q=" + encodeURIComponent(text)).catch(() => null);
      if (mine !== asked) return;
      const found = r?.ok ? r.data : [], from = el("p", "");
      const says = !r ? "No answer from ShackHub" : r.ok ? "Not found. " : r.data?.message || "It could not be searched";
      if (!found.length) from.append(says);
      if (r?.ok) {
        const a = el("a", "", "© OpenStreetMap contributors");
        Object.assign(a, { href: "https://www.openstreetmap.org/copyright", target: "_blank", rel: "noopener" });
        from.append(a);
      }
      offer(found.map((p) => ({ name: p.name, at: [p.lat, p.lon] })), from);
    }
    to.addEventListener("input", () => { if (goal) noWay(); look(false); });
    to.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && !list.classList.contains("hidden")) { ev.preventDefault(); shut(); } });
    where.addEventListener("submit", (ev) => { ev.preventDefault(); look(true); });
    // A listener does not get the station's place.
    const canFind = app.me?.role !== "listener";
    e.append(head, svg, foot, ...(canFind ? [list, way, where] : []), ...(chips.childElementCount ? [chips] : []), form);

    // The rotator this control turns, e.g. radio.rotor.rot
    const base = () => (ctx.maps[0]?.action?.set?.key ?? "")
      .replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "").replace(/\.target\.heading$/, "");
    const now = (k) => {
      const v = app.state.get(`${base()}.${k}`);
      return v === undefined || v === "" || !Number.isFinite(+v) ? undefined : +v;
    };
    const NAMES = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    const turn = (n, v) => {
      n.classList.toggle("hidden", v === undefined);
      if (v !== undefined) n.style.transform = `rotate(${v}deg)`;
    };
    // Where it can point: false within the gap between its two ends.
    const reaches = (h) => {
      const lo = now("min_az"), hi = now("max_az");
      return lo === undefined || hi === undefined || [-2, -1, 0, 1, 2].some((n) => h + 360 * n >= lo && h + 360 * n <= hi);
    };
    if (works && !editor) {
      for (const c of compasses) if (!c.el.isConnected) compasses.delete(c);
      compasses.add({ el: e, rotator: base(), name: c.label ?? id, reaches, turn: turnTo });
    }
    let heading, aimed = null;
    function paint() {
      const to = now("target.heading"), moving = isOn(app.state.get(`${base()}.moving`)), up = now("el"), problem = app.state.get(`${base()}.problem`) || "";
      turn(needle, heading);
      const off = to === undefined || heading === undefined ? 0 : Math.abs(((to - heading + 540) % 360) - 180);
      turn(target, off > 2 ? to : undefined);
      turn(aim, aimed ?? goal?.at);
      value.textContent = heading === undefined ? "–" : `${deg(heading)} ${NAMES[Math.round(heading / 45) % 8]}`;
      for (const [b, h] of marks) b.classList.toggle("on", !changing && to !== undefined && Math.abs(((to - h + 540) % 360) - 180) < 1);
      says.textContent = changing ? "Click a favorite to change it" : aimed !== null ? (reaches(aimed) ? `Turn to ${deg(aimed)}` : `Can't reach ${deg(aimed)}`)
        : moving && off > 2 ? `Turning to ${deg(to)}` : moving ? "Turning" : problem || (up && Math.round(up) ? `Elevation ${Math.round(up)}°` : !works && !editor ? (ctx.maps.length ? "Your account can only watch" : "Not connected to a rotator: add it again from the list of controls") : "");
      says.classList.toggle("bad", !!problem && says.textContent === problem);
      stop.classList.toggle("danger", moving);
      const lo = now("min_az"), hi = now("max_az");
      const gap = lo !== undefined && hi !== undefined && hi - lo < 359.5 && hi > lo;
      if (gap) {
        const [x1, y1] = point(hi, 78), [x2, y2] = point(lo, 78);
        dead.setAttribute("d", `M100 100L${x1} ${y1}A78 78 0 ${360 - (hi - lo) > 180 ? 1 : 0} 1 ${x2} ${y2}Z`);
      } else dead.setAttribute("d", "");
      svg.setAttribute("aria-valuenow", heading === undefined ? 0 : Math.round(heading) % 360);
      svg.setAttribute("aria-valuetext", [value.textContent, says.textContent].filter(Boolean).join(", "));
    }
    const cancel = () => { aimed = null; paint(); };
    const go = () => {
      const h = aimed;
      cancel();
      if (h === null) return;
      if (reaches(h)) input(id, { choose: String(h) }); else problem(`The rotator can't point to ${deg(h)}.`);
    };
    if (ctx.enabled && ctx.maps.length) {
      svg.setAttribute("role", "slider");
      svg.setAttribute("tabindex", "0");
      svg.setAttribute("aria-label", `${c.label ?? id}: arrow keys pick a direction, Enter turns there`);
      svg.setAttribute("aria-valuemin", 0);
      svg.setAttribute("aria-valuemax", 359);
      // The middle is no direction: letting go there turns nothing.
      const at = (ev) => {
        const r = svg.getBoundingClientRect(), size = Math.min(r.width, r.height);
        const x = ev.clientX - r.left - r.width / 2, y = ev.clientY - r.top - r.height / 2;
        const far = Math.hypot(x, y) / size;
        return far < 0.08 || far > 0.75 ? null : Math.round((Math.atan2(x, -y) * 180) / Math.PI + 360) % 360;
      };
      let finger = null;
      svg.addEventListener("pointerdown", (ev) => {
        if (ev.button || finger !== null) return;
        finger = ev.pointerId;
        svg.setPointerCapture(finger);
        aimed = at(ev);
        paint();
      });
      svg.addEventListener("pointermove", (ev) => { if (ev.pointerId === finger) { aimed = at(ev); paint(); } });
      svg.addEventListener("pointerup", (ev) => { if (ev.pointerId === finger) { finger = null; aimed = at(ev); go(); } });
      svg.addEventListener("pointercancel", (ev) => { if (ev.pointerId === finger) { finger = null; cancel(); } });
      svg.addEventListener("keydown", (ev) => {
        const by = { ArrowRight: 5, ArrowUp: 1, ArrowLeft: -5, ArrowDown: -1 }[ev.key];
        if (by) aimed = (Math.round(aimed ?? now("target.heading") ?? heading ?? 0) + by + 360) % 360;
        else if (ev.key === "Enter" && aimed !== null) { ev.preventDefault(); return go(); }
        else if (ev.key === "Escape" && aimed !== null) { finger = null; aimed = null; }
        else return;
        ev.preventDefault();
        paint();
      });
      svg.addEventListener("blur", () => { if (finger === null) cancel(); });
    }
    return {
      el: e,
      show(s) {
        heading = s.value === undefined || s.value === "" || !Number.isFinite(+s.value) ? undefined : +s.value;
        paint();
      },
      watches: (key) => key.startsWith(base() + "."),
      again: paint,
    };
  }
  // ------------------------------------------------------ the world map
  // Stations heard by the decoders of this page, longer than `near` keeps
  // them: call -> { call, hz, at, text, mode, grid }.
  const heardHere = new Map();
  const HEARD_MS = 3 * 3600000;
  function hear(s) {
    near.set(s.call, s);
    const old = heardHere.get(s.call), grid = /(?:^| )(?!RR73)([A-R]{2}\d\d)$/.exec(s.text ?? "")?.[1] ?? old?.grid;
    if (!old) hearNews.set(s.call, Date.now());
    if (!(old?.at > s.at)) heardHere.set(s.call, { ...s, grid });
  }
  const hearNews = new Map(); // call -> when it appeared: it gets a ring
  const BAND_COLORS = { "160 m": "#9d8cff", "80 m": "#c77dff", "60 m": "#ff9ae0", "40 m": "#5aa7ff", "30 m": "#39c6e0", "20 m": "#f0a330", "17 m": "#d3de55", "15 m": "#ff6f5e", "12 m": "#d99a7a", "10 m": "#ff5fa2", "6 m": "#3ccf7a", "4 m": "#9be0b2", "2 m": "#e6e9ee" };
  const bandAt = (hz) => HAM.find(([a, b]) => hz >= a && hz <= b)?.[2] ?? "";
  let coast = null;
  const loadCoast = () => coast ??= fetch("coast.json").then((r) => r.json()).then((j) => {
    const open = (l) => { const all = [[l[1] / 10, l[0] / 10]]; let [x, y] = l; for (let i = 2; i < l.length; i += 2) { x += l[i]; y += l[i + 1]; all.push([y / 10, x / 10]); } return all; };
    return { land: j.land.map(open), borders: j.borders.map(open) };
  }).catch((e) => { coast = null; throw e; });

  // The log of each account, from Wavelog: of the operator's station
  // locations, or of all.
  const worked = new Map(); // place -> { at, busy, stations: Map, problem }
  let workedNews = 0;
  const logNews = new Map(); // call -> when its QSO appeared: it gets a line
  function workedPlaces(whose = "me") {
    const radios = Object.values(app.profile?.endpoints || {}).flatMap((x) => (x.kind === "wavelog" ? Object.keys(x.radios || {}) : []));
    const all = new Map();
    const off = app.profile?.disabled || [], known = Object.entries(app.profile?.endpoints || {}).filter(([n, x]) => x.kind === "wavelog" && !off.includes(n))
      .flatMap(([endpoint]) => (keep.get("places." + endpoint) || []).flatMap((p) => p.stations.map((s) => ({ endpoint, account: p.account, station: s.id, mine: isMine(s) }))));
    let use = whose === "all" ? known : known.filter((s) => s.mine);
    // Nobody's callsign fits: where the QSOs of the radios go.
    if (!use.length) use = [...new Set(radios)].map(logPlace).filter(Boolean);
    for (const s of use) {
      const k = JSON.stringify([s.endpoint, s.account, whose]), p = all.get(k) ?? { endpoint: s.endpoint, account: s.account, stations: [] };
      if (!p.stations.includes(s.station)) p.stations.push(s.station);
      all.set(k, p);
    }
    for (const p of [...all.values()]) p.stations.sort((a, b) => a - b);
    const byStations = new Map([...all.values()].map((p) => [JSON.stringify(p), p]));
    return { radios: [...new Set(radios)], all: byStations };
  }
  // The station locations of every Wavelog account, once for each page.
  const placesRead = new Set();
  async function readPlaces() {
    for (const [n, x] of Object.entries(app.profile?.endpoints || {})) {
      if (x.kind !== "wavelog" || placesRead.has(n) || (app.profile.disabled || []).includes(n)) continue;
      placesRead.add(n);
      const a = await api("GET", `/api/qsos/${encodeURIComponent(n)}/stations`).catch(() => null);
      if (a?.ok) keepPlaces(n, a.data); else setTimeout(() => placesRead.delete(n), 30000);
    }
  }
  async function readWorked(k, p, now) {
    const w = worked.get(k) ?? { at: 0, stations: null, problem: "" };
    worked.set(k, w);
    // A QSO that was logged meanwhile: read again right after this.
    if (now) w.again = true;
    if (w.busy || (!w.again && Date.now() - w.at < 120000)) return;
    Object.assign(w, { busy: true, again: false });
    const a = await api("GET", `/api/qsos/${encodeURIComponent(p.endpoint)}/worked?${new URLSearchParams({ account: p.account, stations: p.stations.join() })}`).catch(() => null);
    Object.assign(w, { busy: false, at: Date.now(), problem: a?.ok ? a.data.problem : a?.data?.message || "No answer from ShackHub" });
    if (a?.ok && (a.data.stations.length || !w.stations)) {
      const had = w.stations;
      w.stations = new Map(a.data.stations.map((s) => [s.call, { ...s, at: Date.UTC(+s.time.slice(0, 4), +s.time.slice(4, 6) - 1, +s.time.slice(6, 8), +s.time.slice(8, 10) || 0, +s.time.slice(10, 12) || 0) }]));
      if (had?.size) for (const [call, s] of w.stations) if (s.qsos > (had.get(call)?.qsos ?? 0)) logNews.set(call, Date.now());
    }
    workedNews++;
  }

  // Who hears us, from PSK Reporter: one list for all maps of the page.
  const ears = { at: 0, on: null, call: "", why: "", stations: [] };
  async function askEars() {
    if (ears.busy || Date.now() - ears.at < 10000) return;
    Object.assign(ears, { busy: true, at: Date.now() });
    const a = await api("GET", "/api/heard_by").catch(() => null);
    ears.busy = false;
    if (a?.ok) Object.assign(ears, a.data);
    workedNews++;
  }

  const RAD = Math.PI / 180;
  // Where the sun is overhead.
  function sunAt(ms) {
    const d = ms / 86400000 - 10957.5, g = (357.529 + 0.98560028 * d) * RAD, l = (280.459 + 0.98564736 * d + 1.915 * Math.sin(g) + 0.02 * Math.sin(2 * g)) * RAD, e = 23.439 * RAD;
    const ra = Math.atan2(Math.cos(e) * Math.sin(l), Math.cos(l)) / RAD, turn = (18.697374558 + 24.06570982441908 * d) * 15;
    return [Math.asin(Math.sin(e) * Math.sin(l)) / RAD, ((((ra - turn) % 360) + 540) % 360) - 180];
  }
  // The point a way from a place: direction and angle in degrees.
  function goFrom([lat, lon], dir, far) {
    const f = lat * RAD, a = dir * RAD, d = far * RAD, g = Math.asin(Math.sin(f) * Math.cos(d) + Math.cos(f) * Math.sin(d) * Math.cos(a));
    return [g / RAD, lon + Math.atan2(Math.sin(a) * Math.sin(d) * Math.cos(f), Math.cos(d) - Math.sin(f) * Math.sin(g)) / RAD];
  }
  // Stations with the same locator or country do not hide each other: each
  // has a place of its own in the square, or near the middle of the country.
  function besides(call, at, [dy, dx]) {
    let h = 2166136261;
    for (const c of call) h = Math.imul(h ^ c.charCodeAt(0), 16777619);
    h ^= h >>> 15;
    const u = ((h >>> 0) % 1000) / 500 - 1, v = ((h >>> 10) % 1000) / 500 - 1;
    return [Math.max(-89, Math.min(89, at[0] + v * dy)), at[1] + u * dx];
  }

  // Modes as the map's filter groups them, from a mode or a cluster's remark.
  const kindOf = (t) => (/\bFT[48]\b/i.test(t ?? "") ? "FT" : /\b(RTTY|FSK)\b/i.test(t ?? "") ? "RTTY" : /\bCW\b/i.test(t ?? "") ? "CW" : /\b(SSB|USB|LSB|AM|FM|PHONE)\b/i.test(t ?? "") ? "PHONE" : "");
  const DIGI = [1840, 3573, 3575, 5357, 7047.5, 7074, 10136, 10140, 14074, 14080, 18100, 18104, 21074, 21140, 24915, 24919, 28074, 28180, 50313, 50318].map((k) => k * 1000);
  const maps = new Set();
  setInterval(() => {
    for (const m of maps) {
      if (m.el.isConnected) m.drawn = true;
      else if (m.drawn) { maps.delete(m); continue; }
      if (!document.hidden && m.el.offsetParent) m.tick();
    }
  }, 1000);

  function worldMap(id, c) {
    const e = el("div", "pc pc-map"), head = el("div", "pc-head"), says = el("span", "pc-says"), tools = el("span", "pc-map-tools"), box = el("div", "pc-globe"), cv = el("canvas"), tip = el("div", "pc-map-tip hidden"), foot = el("div", "pc-map-foot");
    const store = `map.${name}/${id}`, kept = { view: "flat", heard: true, spots: true, logged: true, hears: true, beam: true, wide: "60", fresh: false, since: "all", whose: "me", life: "30", mode: "", band: "", ...keep.get(store) };
    const listener = app.me?.role === "listener", own = () => (listener ? null : gridPlace(app.profile?.station?.grid));
    const save = () => { keep.set(store, kept); draw(); };
    const small = (text, title, go) => { const b = el("button", "", text); Object.assign(b, { type: "button", title }); b.addEventListener("click", go); return b; };
    const round = small("Around me", "", () => { kept.view = kept.view === "round" ? "flat" : "round"; home(); save(); });
    const less = small("−", "Zoom out", () => zoom(1 / 1.6)), more = small("+", "Zoom in", () => zoom(1.6));
    less.setAttribute("aria-label", "Zoom out");
    more.setAttribute("aria-label", "Zoom in");
    tools.append(round, less, more);
    head.append(el("span", "pc-label", c.label ?? id), says, tools);
    const layers = [["heard", "Heard", "What the FT8, CW and RTTY controls of this page decoded"], ["spots", "Spots", "What your DX clusters reported"], ...(listener ? [] : [["logged", "Logged", "The stations in your log in Wavelog"],
      ["hears", "Hears me", "Who received you. Data from PSK Reporter by Philip Gladstone. Live spots from mqtt.pskreporter.info by Tom Fanning M0LTE."]])].map(([k, text, title]) => {
      const b = small(text, title, () => {
        if (k === "hears" && !ears.on) return problem("First switch on “Show on the world map who hears me” under Settings → PSK Reporter");
        kept[k] = !kept[k];
        save();
      });
      b.className = "layer " + k;
      return [k, b];
    });
    const choice = (k, title, all) => {
      const x = el("select");
      for (const [v, t] of all) x.append(new Option(t, v));
      Object.assign(x, { title, value: kept[k] });
      x.setAttribute("aria-label", title);
      x.addEventListener("change", () => { kept[k] = x.value; save(); });
      return x;
    };
    const life = choice("life", "How long ago a station was heard or spotted", [["10", "last 10 min"], ["30", "last 30 min"], ["60", "last hour"], ["180", "last 3 hours"]]);
    const since = choice("since", "Which logged stations are shown", [["0.05", "log: last hour"], ["1", "log: 24 h"], ["7", "log: 7 days"], ["365", "log: 12 months"], ["all", "log: all"]]);
    const whose = choice("whose", "Whose log is shown", [["me", "my callsign"], ["all", "all callsigns"]]);
    const mode = choice("mode", "Only stations in this mode", [["", "All modes"], ["CW", "CW"], ["RTTY", "RTTY"], ["FT", "FT8 and FT4"], ["PHONE", "Phone"]]);
    const fresh = small("Not worked yet", "Hide the stations that are already in your log", () => { kept.fresh = !kept.fresh; save(); });
    const mine = small("Radio's band", "Only the bands your radios are on", () => { kept.band = kept.band === "radio" ? "" : "radio"; save(); });
    const bands = el("span", "pc-map-bands"), none = el("div", "pc-map-none hidden");
    const all = () => { Object.assign(kept, { heard: true, spots: true, logged: true, hears: true, fresh: false, since: "all", mode: "", band: "" }); for (const [x, k] of [[since, "since"], [mode, "mode"]]) x.value = kept[k]; save(); };
    none.append(el("span", "", "Nothing with these filters"), small("Show all", "Take all filters off", all));
    const beam = small("Antenna", "Where your antenna points, from its rotator", () => { kept.beam = !kept.beam; save(); });
    const breadth = choice("wide", "How wide the antenna's beam is drawn", [["0", "beam: a line"], ["30", "beam: 30° wide"], ["45", "beam: 45° wide"], ["60", "beam: 60° wide"], ["90", "beam: 90° wide"]]);
    beam.className = "layer beam";
    const fold = small("Filter", "What the map shows", () => { foot.classList.toggle("open"); });
    fold.className = "fold";
    tools.prepend(fold);
    foot.append(...layers.map(([, b]) => b), ...(listener ? [] : [beam, breadth]), ...(listener ? [] : [fresh]), life, ...(listener ? [] : [since, whose]), mode, mine, bands);
    cv.setAttribute("role", "img");
    box.append(cv, none, tip);
    e.append(head, foot, box);

    // ---------------------------------------- where a place is in the picture
    let w = 0, h = 0, z = 1, mx = 0, my = 0, land = null, signs = null, dots = [], over = null, base = null, baseFor = "", ticking = 0;
    const home = () => { z = 1; mx = 0; my = 0; };
    const isRound = () => kept.view === "round" && !!own();
    const size = () => (isRound() ? Math.min(w, h) / 2 - 6 : Math.min(w / 360, h / 145));
    const middle = () => own()?.[1] ?? 10;
    // Before zoom: from the middle of the picture, in pixels.
    function flatten(lat, lon, near) {
      if (isRound()) {
        const [a, o] = own(), f = a * RAD, g = lat * RAD, l = (lon - o) * RAD;
        const d = Math.acos(Math.max(-1, Math.min(1, Math.sin(f) * Math.sin(g) + Math.cos(f) * Math.cos(g) * Math.cos(l))));
        const at = Math.atan2(Math.sin(l) * Math.cos(g), Math.cos(f) * Math.sin(g) - Math.sin(f) * Math.cos(g) * Math.cos(l)), r = (size() * d) / Math.PI;
        return [r * Math.sin(at), -r * Math.cos(at)];
      }
      const x = near ? lon - middle() : ((((lon - middle() + 180) % 360) + 360) % 360) - 180;
      return [x * size(), (14 - lat) * size()];
    }
    const screen = ([x, y]) => [w / 2 + (x - mx) * z, h / 2 + (y - my) * z];
    // And back: latitude and longitude, or nothing beside the world.
    function placeAt(px, py) {
      const x = (px - w / 2) / z + mx, y = (py - h / 2) / z + my;
      if (!isRound()) {
        const lat = 14 - y / size(), lon = x / size();
        return Math.abs(lat) > 90 || Math.abs(lon) > 180 ? null : [lat, lon + middle()];
      }
      const far = (Math.hypot(x, y) / size()) * 180;
      return far > 180 ? null : goFrom(own(), Math.atan2(x, -y) / RAD, far);
    }
    function zoom(by, px = w / 2, py = h / 2) {
      const was = z;
      z = Math.max(1, Math.min(16, z * by));
      mx += (px - w / 2) * (1 / was - 1 / z);
      my += (py - h / 2) * (1 / was - 1 / z);
      inside();
      redraw();
    }
    const redraw = () => { ticking ||= requestAnimationFrame(() => { ticking = 0; if (e.isConnected) draw(); }); };
    // At least the middle of the picture stays within the world.
    function inside() {
      const s = size(), [x, y] = isRound() ? [s, s] : [180 * s, 76 * s], k = 1 - 1 / z;
      mx = Math.max(-x * k, Math.min(x * k, mx));
      my = Math.max(-y * k, Math.min(y * k, my));
    }

    // ------------------------------------------ the world, drawn when it changes
    function within([lat, lon], ring) {
      let yes = false;
      for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
        const [a, b] = ring[i], [f, g] = ring[j];
        if (a > lat !== f > lat && lon < ((g - b) * (lat - a)) / (f - a) + b) yes = !yes;
      }
      return yes;
    }
    // Land and borders before zoom; on the flat map only what is in sight of
    // its edges is there twice.
    function outlines() {
      const path = (rings, close) => {
        const p = new Path2D();
        for (const ring of rings) for (const by of isRound() ? [0] : [-360, 0, 360]) {
          if (by && !ring.some(([, lon]) => Math.abs(lon + by - middle()) <= 180)) continue;
          if (!by && !isRound() && !ring.some(([, lon]) => Math.abs(lon - middle()) <= 180)) continue;
          ring.forEach(([lat, lon], i) => { const [x, y] = flatten(lat, lon + by, true); if (i) p.lineTo(x, y); else p.moveTo(x, y); });
          if (close) p.closePath();
        }
        return p;
      };
      const all = { land: path(land.land, true), borders: path(land.borders) };
      if (isRound()) {
        // The far end of the world is the rim: if it is on land, the land is
        // what lies between its line and the rim.
        const [lat, lon] = own(), far = [-lat, lon > 0 ? lon - 180 : lon + 180];
        if (land.land.some((ring) => within(far, ring))) { all.land.moveTo(size(), 0); all.land.arc(0, 0, size(), 0, 7); }
      }
      return all;
    }
    let shapes = null, shapeFor = "";
    function world(dpr) {
      const min = Math.floor(Date.now() / 60000), is = [w, h, dpr, z, mx, my, kept.view, String(own()), !!land, min].join();
      if (baseFor === is) return base;
      baseFor = is;
      base ??= document.createElement("canvas");
      base.width = w * dpr;
      base.height = h * dpr;
      const g = base.getContext("2d"), rim = () => { const [x, y] = screen([0, 0]); g.beginPath(); g.arc(x, y, size() * z, 0, 7); };
      g.scale(dpr, dpr);
      g.fillStyle = isRound() ? "#0c0f13" : "#101a26";
      g.fillRect(0, 0, w, h);
      g.save();
      if (isRound()) { rim(); g.fillStyle = "#101a26"; g.fill(); g.clip(); }
      if (land) {
        const shape = [kept.view, String(own()), size()].join();
        if (shape !== shapeFor) { shapeFor = shape; shapes = outlines(); }
        const [x0, y0] = screen([0, 0]);
        g.save();
        g.translate(x0, y0);
        g.scale(z, z);
        g.fillStyle = "#2b3a35";
        g.fill(shapes.land, "evenodd");
        g.strokeStyle = "#56706a";
        g.lineWidth = 0.8 / z;
        g.stroke(shapes.land);
        g.strokeStyle = "#45574f";
        g.lineWidth = 0.6 / z;
        g.stroke(shapes.borders);
        g.restore();
      }
      // Night, with the twilight between.
      const step = 9, nw = Math.ceil(w / step), nh = Math.ceil(h / step), [sa, so] = sunAt(Date.now()), dark = document.createElement("canvas");
      dark.width = nw;
      dark.height = nh;
      const dg = dark.getContext("2d"), img = dg.createImageData(nw, nh);
      for (let j = 0; j < nh; j++) for (let i = 0; i < nw; i++) {
        const p = placeAt((i + 0.5) * step, (j + 0.5) * step);
        if (!p) continue;
        const up = Math.sin(p[0] * RAD) * Math.sin(sa * RAD) + Math.cos(p[0] * RAD) * Math.cos(sa * RAD) * Math.cos((p[1] - so) * RAD);
        img.data.set([2, 4, 14, Math.max(0, Math.min(1, -up / 0.2)) * 100], (j * nw + i) * 4);
      }
      dg.putImageData(img, 0, 0);
      g.imageSmoothingEnabled = true;
      g.drawImage(dark, 0, 0, nw * step, nh * step);
      g.restore();
      if (isRound()) {
        const [x, y] = screen([0, 0]);
        g.strokeStyle = "rgba(230,233,238,.13)";
        g.lineWidth = 1;
        for (const km of [5000, 10000, 15000]) { g.beginPath(); g.arc(x, y, (size() * z * km) / 20015, 0, 7); g.stroke(); }
        rim();
        g.strokeStyle = "#3a4450";
        g.stroke();
        g.fillStyle = "#8a94a3";
        g.font = "600 11px system-ui";
        g.textAlign = "center";
        g.textBaseline = "middle";
        for (const [t, a] of [["N", 0], ["E", 90], ["S", 180], ["W", 270]]) g.fillText(t, x + Math.sin(a * RAD) * (size() * z - 9), y - Math.cos(a * RAD) * (size() * z - 9));
      }
      return base;
    }

    // ------------------------------------------------------- the stations
    function placed(call, grid) {
      const at = gridPlace(grid);
      if (at) return { at: besides(call, at, grid.length > 4 ? [0.02, 0.04] : [0.4, 0.9]), where: grid };
      const from = signs && countryOf(signs, call);
      return from ? { at: besides(call, from.at, [1.1, 1.6]), where: `about, ${from.name}`, rough: true } : null;
    }
    const logs = () => (listener || editor ? [] : [...workedPlaces(kept.whose).all.keys()].map((k) => worked.get(k)).filter(Boolean));
    function stations() {
      const now = Date.now(), found = new Map(), p = app.profile || {}, off = new Set(p.disabled || []), all = logs();
      const gridIn = (call) => all.map((l) => l.stations?.get(call)?.grid).find(Boolean);
      const days = kept.since === "all" ? Infinity : Number(kept.since);
      if (kept.logged) for (const l of all) for (const s of l.stations?.values() ?? []) {
        if (now - s.at > days * 86400000) continue;
        const had = found.get(s.call);
        if (!(had?.at > s.at)) found.set(s.call, { kind: "logged", call: s.call, at: s.at, grid: s.grid, mode: kindOf(s.mode), band: wide(s.band), on: s.on?.map(([b, m]) => [wide(b), kindOf(m)]), text: [s.band, s.mode, `logged ${s.time.slice(0, 4)}-${s.time.slice(4, 6)}-${s.time.slice(6, 8)}`, s.qsos > 1 ? `${s.qsos} QSOs` : ""].filter(Boolean).join(" · ") });
      }
      const ago = (at) => { const m = Math.max(0, Math.round((now - at) / 60000)); return m ? `${m} min ago` : "now"; };
      const done = (call) => all.some((l) => l.stations?.has(call)) ? " · in the log" : "";
      if (kept.spots) for (const s of dx.values()) {
        const k = p.endpoints?.[s.cluster], life = Math.min(k?.max_age_min ?? 30, Number(kept.life)) * 60000;
        if (k?.kind !== "dx_cluster" || off.has(s.cluster) || now - s.at > life || (found.get(s.call)?.kind === "spots" && found.get(s.call).at > s.at)) continue;
        found.set(s.call, { kind: "spots", call: s.call, at: s.at, old: (now - s.at) / life, grid: gridIn(s.call), mode: kindOf(s.text) || (DIGI.some((f) => s.hz >= f - 200 && s.hz <= f + 3500) ? "FT" : ""), band: bandAt(s.hz), text: `${(s.hz / 1e6).toFixed(3)} MHz · spot, ${ago(s.at)}${done(s.call)}` });
      }
      for (const [call, s] of heardHere) {
        if (now - s.at > HEARD_MS) { heardHere.delete(call); hearNews.delete(call); continue; }
        if (kept.heard && now - s.at < kept.life * 60000) found.set(call, { kind: "heard", call, at: s.at, old: (now - s.at) / (kept.life * 60000), mode: s.mode, grid: s.grid ?? (call.includes("/") ? "" : gridIn(call)), band: bandAt(s.hz), text: `${(s.hz / 1e6).toFixed(3)} MHz · heard ${ago(s.at)}${done(call)}` });
      }
      if (kept.hears && !listener && !editor) for (const s of ears.stations) {
        const at = s.at * 1000, k = "hears " + s.call;
        if (now - at > kept.life * 60000 || found.get(k)?.at > at) continue;
        found.set(k, { kind: "hears", call: s.call, at, old: (now - at) / (kept.life * 60000), grid: s.grid, mode: kindOf(s.mode), band: wide(s.band), text: `${s.band} · ${s.mode} · hears you${s.snr === null ? "" : ` with ${s.snr} dB`}, ${ago(at)}` });
      }
      const known = (call) => all.some((l) => l.stations?.has(call));
      if (!listener) for (const s of found.values()) s.known = known(s.call);
      return [...found.values()].filter((s) => (!kept.mode || s.mode === kept.mode || s.on?.some(([, m]) => m === kept.mode)) && !(kept.fresh && !listener && s.kind !== "hears" && known(s.call)));
    }
    let list = [], listFor = "", nowhere = 0;
    const wide = (b) => String(b ?? "").replace(/^(\d+)m$/, "$1 m");
    const radioBands = () => Object.keys(app.profile?.endpoints || {}).map((n) => wide(app.state.get(`radio.${n}.rx1.band`))).filter(Boolean);
    function gather() {
      const onAir = kept.band === "radio" ? radioBands() : null;
      const is = [onAir, dxNews, workedNews, Math.floor(Date.now() / 15000), !!signs, JSON.stringify(kept)].join();
      if (is === listFor) return;
      listFor = is;
      nowhere = 0;
      list = stations().flatMap((s) => { const p = placed(s.call, s.grid); if (!p) nowhere++; return p ? [{ ...s, when: s.at, ...p }] : []; });
      const rank = { logged: 0, hears: 1, spots: 2, heard: 3 };
      list.sort((a, b) => rank[a.kind] - rank[b.kind] || a.when - b.when);
      // A logged station counts for every band it was worked on, in the mode
      // that is chosen.
      const bandsOf = (s) => (s.on ? s.on.filter(([, m]) => !kept.mode || m === kept.mode).map(([b]) => b) : [s.band]);
      const there = new Set(list.flatMap(bandsOf).filter(Boolean)), usual = HAM.map(([, , m]) => m);
      if (kept.band && kept.band !== "radio") there.add(kept.band);
      const here = [...usual.filter((m) => there.has(m)), ...[...there].filter((m) => !usual.includes(m)).sort()];
      bands.replaceChildren(...here.map((m) => {
        const b = small(m, kept.band === m ? "Show all bands" : `Show only ${m}`, () => { kept.band = kept.band === m ? "" : m; save(); });
        b.style.setProperty("--band", BAND_COLORS[m] ?? "#c3cad4");
        b.classList.toggle("on", !kept.band || kept.band === m || !!onAir?.includes(m));
        b.setAttribute("aria-pressed", kept.band === m);
        return b;
      }));
      const before = list.length;
      if (kept.band) list = list.flatMap((s) => { const b = bandsOf(s).find((x) => (onAir ? onAir.includes(x) : x === kept.band)); return b ? [{ ...s, band: b }] : []; });
      const filters = kept.band || kept.mode || (kept.fresh && !listener) || (kept.since !== "all" && !listener) || layers.some(([k]) => !kept[k]);
      none.classList.toggle("hidden", list.length > 0 || !filters || !(before || heardHere.size || dx.size || logs().some((l) => l.stations?.size)));
      fold.classList.toggle("on", !!filters);
      for (const [b, yes] of [[fresh, kept.fresh], [mine, kept.band === "radio"]]) { b.classList.toggle("on", yes); b.setAttribute("aria-pressed", yes); }
      for (const [k, b] of layers) { const yes = kept[k] && (k !== "hears" || !!ears.on); b.classList.toggle("on", yes); b.setAttribute("aria-pressed", yes); }
      const rotators = Object.values(app.profile?.endpoints || {}).some((x) => x.kind === "rotctld");
      beam.classList.toggle("hidden", !rotators);
      beam.classList.toggle("on", kept.beam);
      beam.setAttribute("aria-pressed", kept.beam);
      breadth.classList.toggle("hidden", !rotators || !kept.beam);
      since.classList.toggle("hidden", !kept.logged || kept.fresh);
      whose.classList.toggle("hidden", !kept.logged && !kept.fresh);
      life.classList.toggle("hidden", !kept.heard && !kept.spots && !(kept.hears && ears.on));
      const by = list.filter((s) => s.kind === "hears"), far = own() ? by.reduce((m, s) => Math.max(m, bearing(s.at).km), 0) : 0;
      const n = (k) => list.filter((s) => s.kind === k).length, num = (x) => x.toLocaleString("en").replaceAll(",", " "), all = logs();
      const bad = kept.logged && all.find((l) => l.problem)?.problem;
      const wait = kept.logged && all.some((l) => l.busy && !l.stations);
      const has = Object.entries(app.profile?.endpoints || {}).some(([x, y]) => y.kind === "wavelog" && !(app.profile.disabled || []).includes(x));
      const me = kept.hears && ears.on && !listener && (ears.why || (by.length ? `${num(by.length)} hear you${far ? `, up to ${num(far)} km` : ""}` : "no report of you yet"));
      says.textContent = [me, kept.heard && `${num(n("heard"))} heard`, kept.spots && n("spots") && `${num(n("spots"))} spots`, kept.logged && !listener && (wait ? "reading the log…" : bad ? bad : has ? `${num(n("logged"))} logged` : "")].filter(Boolean).join(" · ");
      says.classList.toggle("bad", !!bad);
      says.title = [says.textContent, kept.logged && !listener && !has ? "Logged stations come from Wavelog" : "", nowhere ? `${nowhere} without a place` : ""].filter(Boolean).join(". ");
      cv.setAttribute("aria-label", `World map: ${says.textContent}`);
    }
    // The shortest way between two places.
    function way(g, from, to, part = 1) {
      const [f, a, l] = [from[0] * RAD, to[0] * RAD, (to[1] - from[1]) * RAD];
      const far = Math.acos(Math.max(-1, Math.min(1, Math.sin(f) * Math.sin(a) + Math.cos(f) * Math.cos(a) * Math.cos(l)))) / RAD;
      ray(g, from, Math.atan2(Math.sin(l) * Math.cos(a), Math.cos(f) * Math.sin(a) - Math.sin(f) * Math.cos(a) * Math.cos(l)) / RAD, far * part);
    }
    function ray(g, from, dir, far) {
      let last = null;
      g.beginPath();
      for (let i = 0, n = Math.max(8, Math.ceil(far / 3)); i <= n; i++) {
        const flat = flatten(...goFrom(from, dir, (far * i) / n)), [x, y] = screen(flat);
        if (!last || (!isRound() && Math.abs(flat[0] - last) > 180 * size())) g.moveTo(x, y); else g.lineTo(x, y);
        last = flat[0];
      }
      g.stroke();
    }
    // What lies within so many degrees of a direction, as one shape. Pieces
    // across the edge of the flat map are left out.
    function sector(g, from, dir, half) {
      const far = 178, steps = 60, parts = Math.max(2, Math.ceil(half / 3));
      const at = (i, j) => flatten(...goFrom(from, dir - half + (2 * half * j) / parts, (far * i) / steps));
      const rows = Array.from({ length: steps + 1 }, (_, i) => Array.from({ length: parts + 1 }, (_, j) => at(i, j)));
      g.beginPath();
      for (let i = 0; i < steps; i++) for (let j = 0; j < parts; j++) {
        const four = [rows[i][j], rows[i + 1][j], rows[i + 1][j + 1], rows[i][j + 1]], xs = four.map(([x]) => x);
        if (!isRound() && Math.max(...xs) - Math.min(...xs) > 180 * size()) continue;
        four.forEach((p, k) => { const [x, y] = screen(p); if (k) g.lineTo(x, y); else g.moveTo(x, y); });
        g.closePath();
      }
    }
    // Slow rotators seem to rest between two reports.
    const movedAt = new Map(), turnedFrom = new Map();
    // Where the antennas with a rotator point, and where they turn to.
    function beams() {
      if (!own()) return [];
      const p = app.profile || {}, off = new Set(p.disabled || []);
      return Object.entries(p.endpoints || {}).flatMap(([n, x]) => {
        if (x.kind !== "rotctld" || off.has(n)) return [];
        const now = (k) => { const v = app.state.get(`radio.${n}.rot.${k}`); return v === undefined || v === "" || !Number.isFinite(+v) ? undefined : +v; };
        const at = now("heading"), to = now("target.heading");
        if (at === undefined) return [];
        if (isOn(app.state.get(`radio.${n}.rot.moving`)) || (turnedFrom.has(n) && turnedFrom.get(n) !== at)) movedAt.set(n, Date.now());
        turnedFrom.set(n, at);
        // An old direction must not look like the present one.
        return [{ name: n, at, old: app.status?.[n]?.up === false, to: to !== undefined && Math.abs(((to - at + 540) % 360) - 180) > 2 && Date.now() - (movedAt.get(n) ?? 0) < 4000 ? to : undefined }];
      });
    }
    function draw() {
      const r = box.getBoundingClientRect(), dpr = Math.min(3, devicePixelRatio || 1);
      if (!r.width || !r.height) return;
      if (w !== Math.round(r.width) || h !== Math.round(r.height)) { w = Math.round(r.width); h = Math.round(r.height); inside(); }
      if (cv.width !== w * dpr || cv.height !== h * dpr) { cv.width = w * dpr; cv.height = h * dpr; }
      round.disabled = !own();
      round.textContent = isRound() ? "Flat map" : "Around me";
      round.classList.toggle("hidden", listener);
      round.title = round.disabled ? "First enter your locator in Settings → Your station" : isRound() ? "The usual map" : "You are in the middle: every station is in its true direction and distance";
      e.classList.toggle("narrow", w < 560);
      less.disabled = z <= 1;
      more.disabled = z >= 16;
      cv.classList.toggle("moves", z > 1);
      gather();
      const g = cv.getContext("2d"), now = Date.now(), me = own();
      g.setTransform(1, 0, 0, 1, 0, 0);
      g.drawImage(world(dpr), 0, 0);
      g.scale(dpr, dpr);
      let busy = false;
      const turned = kept.beam ? beams() : [];
      for (const b of turned) {
        if (kept.wide > 0) {
          sector(g, me, b.at, kept.wide / 2);
          g.fillStyle = b.old ? "rgba(150,160,175,.14)" : "rgba(240,163,48,.2)";
          g.fill();
        }
        g.strokeStyle = b.old ? "#8a94a3" : "#f0a330";
        g.lineWidth = 2;
        ray(g, me, b.at, 178);
        if (b.to === undefined) continue;
        g.lineWidth = 1.4;
        g.setLineDash([3, 5]);
        ray(g, me, b.to, 178);
        g.setLineDash([]);
      }
      if (me) for (const s of list) {
        if (s.kind !== "hears") continue;
        g.strokeStyle = BAND_COLORS[s.band] ?? "#c3cad4";
        g.globalAlpha = 0.32 * (1 - 0.7 * s.old);
        g.lineWidth = 1;
        way(g, me, s.at);
      }
      g.globalAlpha = 1;
      dots = [];
      for (const s of list) {
        const [x, y] = screen(flatten(...s.at));
        if (x < -20 || y < -20 || x > w + 20 || y > h + 20) continue;
        dots.push({ x, y, s });
        const color = BAND_COLORS[s.band] ?? "#c3cad4", big = Math.min(1.7, 1 + (z - 1) / 10) * (w < 420 ? 0.85 : 1);
        g.fillStyle = g.strokeStyle = color;
        g.globalAlpha = s.kind === "logged" ? 0.6 : 1 - 0.65 * s.old;
        g.beginPath();
        if (s.kind === "logged") { g.arc(x, y, 1.9 * big, 0, 7); g.fill(); continue; }
        if (s.kind === "hears") { const k = 4.6 * big; g.moveTo(x, y - k); g.lineTo(x + k, y); g.lineTo(x, y + k); g.lineTo(x - k, y); g.closePath(); g.lineWidth = 2; g.stroke(); continue; }
        if (s.kind === "spots") { const k = 4 * big; g.moveTo(x, y - k); g.lineTo(x + k, y + k * 0.8); g.lineTo(x - k, y + k * 0.8); g.closePath(); g.fill(); continue; }
        g.arc(x, y, 4.2 * big, 0, 7);
        g.fill();
        g.strokeStyle = "#fff";
        g.lineWidth = 1.1;
        g.stroke();
        if (s.known) { g.fillStyle = "#fff"; g.beginPath(); g.arc(x, y, 1.8 * big, 0, 7); g.fill(); }
        const age = now - (hearNews.get(s.call) ?? 0);
        if (age < 1800) {
          busy = true;
          g.globalAlpha = 1 - age / 1800;
          g.strokeStyle = color;
          g.lineWidth = 2;
          g.beginPath();
          g.arc(x, y, 5 + age / 80, 0, 7);
          g.stroke();
        }
      }
      g.globalAlpha = 1;
      // A QSO that was just logged, and the station under the mouse.
      for (const [call, at] of logNews) {
        const age = now - at, d = dots.find((o) => o.s.call === call);
        if (age > 20000) { logNews.delete(call); continue; }
        if (!me || !d) continue;
        busy ||= age < 1200;
        g.strokeStyle = BAND_COLORS[d.s.band] ?? "#fff";
        g.globalAlpha = Math.min(1, (20000 - age) / 5000);
        g.lineWidth = 2.4;
        way(g, me, d.s.at, Math.min(1, age / 1200));
        g.globalAlpha = 1;
      }
      if (me && over) { g.strokeStyle = "rgba(255,255,255,.7)"; g.lineWidth = 1.2; way(g, me, over.at); }
      if (me) {
        const [x, y] = screen(flatten(...me));
        g.fillStyle = "#fff";
        g.strokeStyle = "#0c0f13";
        g.lineWidth = 1.5;
        g.beginPath();
        for (let i = 0; i < 10; i++) { const k = i % 2 ? 3 : 7, a = (i * 36 - 90) * RAD; g.lineTo(x + k * Math.cos(a), y + k * Math.sin(a)); }
        g.closePath();
        g.fill();
        g.stroke();
      }
      // Names, the latest first, as far as there is room.
      const full = [];
      g.font = "600 11.5px system-ui";
      g.textBaseline = "middle";
      g.textAlign = "left";
      g.lineWidth = 3;
      g.lineJoin = "round";
      g.strokeStyle = "rgba(8,11,15,.85)";
      for (const b of turned) {
        g.fillStyle = b.old ? "#aeb7c4" : "#ffc166";
        const text = `${turned.length > 1 ? b.name + " " : ""}${Math.round(b.at) % 360}°${b.old ? ", not connected" : ""}`, wide = g.measureText(text).width;
        // On the line, as far out as it is in sight.
        for (let far = 75; far > 1; far -= 3) {
          const [x, y] = screen(flatten(...goFrom(me, b.at, far))), room = [x + 6, y - 8, x + 10 + wide, y + 8];
          if (room[0] < 2 || room[2] > w - 2 || room[1] < 14 || room[3] > h - 14 || full.some((o) => room[0] < o[2] && room[2] > o[0] && room[1] < o[3] && room[3] > o[1])) continue;
          full.push(room);
          g.strokeText(text, x + 8, y);
          g.fillText(text, x + 8, y);
          break;
        }
      }
      g.font = "600 10.5px ui-monospace, Menlo, Consolas, monospace";
      g.textBaseline = "middle";
      g.textAlign = "left";
      g.lineWidth = 3;
      g.lineJoin = "round";
      g.strokeStyle = "rgba(8,11,15,.85)";
      g.fillStyle = "#e6e9ee";
      const named = dots.filter((d) => d.s.kind === "heard").sort((a, b) => b.s.when - a.s.when);
      for (const d of [...named, ...(z >= 4 ? dots.filter((o) => o.s.kind !== "heard").reverse() : [])]) {
        if (full.length > 90) break;
        const b = [d.x + 7, d.y - 6, d.x + 9 + d.s.call.length * 6.4, d.y + 6];
        if (b[2] > w || full.some((o) => b[0] < o[2] && b[2] > o[0] && b[1] < o[3] && b[3] > o[1])) continue;
        full.push(b);
        g.strokeText(d.s.call, d.x + 7, d.y);
        g.fillText(d.s.call, d.x + 7, d.y);
      }
      if (busy) redraw();
    }

    // ------------------------------------------------------- mouse and finger
    const spot = (ev) => { const r = cv.getBoundingClientRect(); return [ev.clientX - r.left, ev.clientY - r.top]; };
    function under([x, y], reach) {
      const rank = { logged: 4, hears: 2, spots: 1, heard: 0 };
      let best = null, far = reach;
      for (const d of dots) { const k = Math.hypot(d.x - x, d.y - y) + (Math.hypot(d.x - x, d.y - y) < reach ? rank[d.s.kind] : 0); if (k < far) { far = k; best = d; } }
      return best;
    }
    function point(d) {
      if (over?.call === d?.s.call) return;
      over = d?.s ?? null;
      cv.classList.toggle("hit", !!d);
      tip.classList.toggle("hidden", !d);
      if (d) {
        const b = own() && bearing(d.s.at);
        tip.replaceChildren(el("b", "", d.s.call), el("span", "", d.s.text), el("span", "", [d.s.where, b && `${d.s.rough ? "about " : ""}${b.at}°, ${b.km.toLocaleString("en").replaceAll(",", " ")} km`].filter(Boolean).join(" · ")));
        tip.style.left = Math.max(4, Math.min(w - tip.offsetWidth - 4, d.x + 12)) + "px";
        tip.style.top = (d.y + 14 + tip.offsetHeight > h ? Math.max(4, d.y - tip.offsetHeight - 10) : d.y + 14) + "px";
      }
      draw();
    }
    const fingers = new Map();
    let moved = false;
    cv.addEventListener("pointerdown", (ev) => {
      if (ev.button) return;
      fingers.set(ev.pointerId, spot(ev));
      if (fingers.size === 1) moved = false;
      cv.setPointerCapture(ev.pointerId);
    });
    cv.addEventListener("pointermove", (ev) => {
      const at = spot(ev), was = fingers.get(ev.pointerId);
      if (!was) { if (ev.pointerType === "mouse") point(under(at, 12)); return; }
      if (fingers.size === 2) {
        const other = [...fingers].find(([k]) => k !== ev.pointerId)[1], gap = (p) => Math.max(20, Math.hypot(p[0] - other[0], p[1] - other[1]));
        fingers.set(ev.pointerId, at);
        moved = true;
        return zoom(gap(at) / gap(was), (at[0] + other[0]) / 2, (at[1] + other[1]) / 2);
      }
      if (!moved && Math.hypot(at[0] - was[0], at[1] - was[1]) < 5) return;
      moved = true;
      fingers.set(ev.pointerId, at);
      if (z <= 1) return;
      mx -= (at[0] - was[0]) / z;
      my -= (at[1] - was[1]) / z;
      inside();
      point(null);
      redraw();
    });
    const lift = (ev) => {
      const had = fingers.delete(ev.pointerId);
      if (!had || moved || ev.type === "pointercancel" || editor) return;
      const d = under(spot(ev), ev.pointerType === "mouse" ? 12 : 22);
      if (!d) return;
      const r = cv.getBoundingClientRect(), x = r.left + d.x, y = r.top + d.y, { radios } = workedPlaces();
      point(null);
      lookUp(d.s.call, radios.find((n) => logPlace(n)) ?? "", { closest: (q) => e.closest(q), getBoundingClientRect: () => ({ left: x, top: y - 6, bottom: y + 6 }) });
    };
    cv.addEventListener("pointerup", lift);
    cv.addEventListener("pointercancel", lift);
    cv.addEventListener("pointerleave", () => { if (!fingers.size) point(null); });
    cv.addEventListener("dblclick", (ev) => zoom(2.5, ...spot(ev)));
    cv.addEventListener("wheel", (ev) => { ev.preventDefault(); zoom(Math.exp(-ev.deltaY / (ev.deltaMode ? 12 : 400)), ...spot(ev)); }, { passive: false });
    new ResizeObserver(draw).observe(box);
    loadCoast().then((l) => { land = l; draw(); }, () => { says.textContent = "The map could not be loaded"; });
    loadPrefixes().then((p) => { signs = p; draw(); }, () => {});

    let soon = false;
    async function tick() {
      draw();
      if (listener || editor) return;
      askEars();
      await readPlaces();
      const now = soon;
      soon = false;
      for (const [k, p] of workedPlaces(kept.whose).all) readWorked(k, p, now);
    }
    maps.add({ el: e, tick });
    return {
      el: e,
      show() {},
      watches: (k) => /^radio\.[^.]+\.(qso\.last|rot\.heading|rx1\.band)$/.test(k),
      again(k) { if (k.endsWith(".qso.last")) soon = true; else draw(); },
    };
  }

  // ------------------------------------------- weather and propagation
  // Each shows the first device of its kind: one is enough for a station.
  const deviceOf = (kind) => Object.entries(app.profile?.endpoints || {}).find(([n, x]) => x.kind === kind && !(app.profile.disabled || []).includes(n))?.[0];
  const link = (text, url) => { const a = el("a", "", text); Object.assign(a, { href: url, target: "_blank", rel: "noopener" }); return a; };
  const clockOf = (s) => new Date(s * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
  const tile = (name, value, title = "", cls = "") => { const t = el("div", "pc-tile " + cls); t.append(el("span", "", name), el("b", "", value)); t.title = title; return t; };

  function weatherPanel(id, c) {
    const e = el("div", "pc pc-weather"), head = el("div", "pc-head"), place = el("span", "pc-says"), list = el("div", "pc-warnings"), tiles = el("div", "pc-tiles"), foot = el("p", "pc-source");
    head.append(el("span", "pc-label", c.label ?? id), place);
    foot.append("Source: ", link("Deutscher Wetterdienst", "https://www.dwd.de/"), ", through ", link("Bright Sky", "https://brightsky.dev/"));
    e.append(head, tiles, list, foot);
    const open = new Set();
    function paint() {
      const n = deviceOf("weather"), get = (k) => app.state.get(`weather.${n}.${k}`), num = (k) => { const v = get(k); return v === undefined || v === "" ? null : Number(v); };
      const says = (text, cls = "") => list.replaceChildren(el("p", "pc-warn-none " + cls, text));
      if (!n) { place.textContent = ""; tiles.replaceChildren(); return says("Add “Weather warnings and wind” under Devices"); }
      place.textContent = get("place") || "";
      const km = (k) => (num(k) === null ? "–" : `${Math.round(num(k))} km/h`), dir = num("direction"), from = get("station") ? `Measured at ${get("station")}${num("station_km") ? `, ${num("station_km")} km away` : ""}` : "No measurement near you now";
      const when = Date.parse(get("gust_next_at") || "") / 1000;
      tiles.replaceChildren(
        tile("Gusts", km("gust"), from, num("gust") >= 65 ? "bad" : num("gust") >= 50 ? "warn" : ""),
        tile("Wind", dir === null ? km("wind") : `${km("wind")} ${["N", "NE", "E", "SE", "S", "SW", "W", "NW"][Math.round(dir / 45) % 8]}`, from),
        tile("Next 24 h", num("gust_next") === null ? "–" : `${km("gust_next")}${when ? `, ${clockOf(when)}` : ""}`, "The strongest gust that is expected", num("gust_next") >= 65 ? "bad" : num("gust_next") >= 50 ? "warn" : ""),
        tile("Temperature", num("temperature") === null ? "–" : `${num("temperature").toFixed(1)} °C`, from));
      const read = num("read"), known = get("known") === true, all = known || read ? warningsOf(n) : [];
      // Without fresh data nobody may feel safe.
      if (!known && !all.length) return says(read ? `No weather data since ${clockOf(read)}. This is no all-clear` : get("known") === undefined ? "Waiting for the weather" : `No weather data. This is no all-clear. ${app.status?.[n]?.detail?.replace(/^.*?: /, "") ?? ""}`, "bad");
      if (!all.length) return says(get("place") ? `No warnings of the DWD, ${clockOf(read)}` : "The DWD has no warnings for this place. It covers Germany only", get("place") ? "good" : "bad");
      list.replaceChildren(...all.map((w) => {
        const d = el("details", "pc-warn l" + w.level), s = el("summary"), t = el("p", "", w.text);
        s.append(el("b", "", w.event), el("span", "", spanOf(w)));
        d.append(s, t);
        if (w.advice) d.append(el("p", "", w.advice));
        d.open = open.has(w.id);
        d.addEventListener("toggle", () => { if (d.open) open.add(w.id); else open.delete(w.id); });
        return d;
      }), ...(known ? [] : [el("p", "pc-warn-none bad", `No weather data since ${clockOf(read)}`)]));
    }
    paint();
    let soon = 0;
    return { el: e, show() {}, watches: (k) => k.startsWith("weather."), again() { soon ||= requestAnimationFrame(() => { soon = 0; paint(); }); } };
  }

  function propagationPanel(id, c) {
    const e = el("div", "pc pc-propagation"), head = el("div", "pc-head"), says = el("span", "pc-says"), tiles = el("div", "pc-tiles"), bands = el("table", "pc-bands"), foot = el("p", "pc-source");
    head.append(el("span", "pc-label", c.label ?? id), says);
    foot.append("Sources: ", link("NOAA SWPC", "https://www.swpc.noaa.gov/"), ", ", link("N0NBH, HAMQSL.com", "https://www.hamqsl.com/solar.html"));
    e.append(head, tiles, bands, foot);
    function paint() {
      const n = deviceOf("propagation"), get = (k) => app.state.get(`propagation.${n}.${k}`), num = (k) => { const v = get(k); return v === undefined || v === "" ? null : Number(v); };
      const text = (k, d = 0) => (num(k) === null ? "–" : String(+num(k).toFixed(d)));
      const read = num("read");
      says.textContent = !n ? "Add “Propagation” under Devices" : read ? (Date.now() / 1000 - read > 1800 ? `No data since ${clockOf(read)}` : clockOf(read)) : "Waiting for data";
      if (!n) { tiles.replaceChildren(); bands.replaceChildren(); return; }
      const k = num("k"), scale = (key, name, title) => { const v = num(key); return v ? [tile(name, `${{ blackout: "R", radiation: "S", storm: "G" }[key]}${v}`, title, v >= 3 ? "bad" : "warn")] : []; };
      tiles.replaceChildren(
        ...scale("blackout", "Radio blackout", "Shortwave fades on the day side of the earth, R1 minor to R5 extreme"),
        ...scale("storm", "Magnetic storm", "Paths over the poles and the high bands suffer, G1 minor to G5 extreme"),
        ...scale("radiation", "Radiation storm", "Paths over the poles fade, S1 minor to S5 extreme"),
        tile("Solar flux", text("flux"), "More is better for the high bands: from about 100 on 15 m is often open, from about 150 on 10 m"),
        tile("K index", text("k", 1), "Unrest of the earth's magnetic field in the last 3 hours: 0 to 2 calm, from 5 on a storm", k >= 5 ? "bad" : k >= 4 ? "warn" : ""),
        tile("A index", text("a"), "The same for a day: below 10 is calm"),
        tile("Sunspots", text("sunspots")),
        tile("X-ray", get("xray") || "–", "From M1 on flares disturb shortwave on the day side"));
      const names = [...new Set([...app.state.keys()].map((key) => key.startsWith(`propagation.${n}.band.`) && key.slice(`propagation.${n}.band.`.length).replace(/\.(day|night)$/, "")).filter(Boolean))].sort((a, b) => parseInt(b) - parseInt(a));
      const row = (cells, tag = "td") => { const r = el("tr"); r.append(...cells.map((x) => (x instanceof Node ? x : el(tag, "", x)))); return r; };
      const cell = (v) => el("td", (v || "").toLowerCase(), v || "–");
      bands.replaceChildren(...(names.length ? [row(["Band", "Day", "Night"], "th"), ...names.map((b) => row([b.replace("-", " to ").replace(/m/g, " m"), cell(get(`band.${b}.day`)), cell(get(`band.${b}.night`))]))] : []));
    }
    paint();
    let soon = 0;
    return { el: e, show() {}, watches: (k) => k.startsWith("propagation."), again() { soon ||= requestAnimationFrame(() => { soon = 0; paint(); }); } };
  }

  // ---------------------------------------------------------- a webcam
  // ShackHub fetches the pictures, so the page knows no password. The next
  // one is asked for when the last is here: a slow line gets fewer.
  function camera(id, c, _ctx, big) {
    const e = el("div", "pc pc-camera" + (big ? " big" : "")), img = el("img"), says = el("p", "pc-empty", "Waiting for the picture"), box = el("div", "pc-view");
    const path = "/api/camera/" + encodeURIComponent(c.camera ?? ""), may = ["operator", "admin"].includes(app.me?.role);
    const which = c.channel == null ? "" : `channel=${c.channel}`;
    img.alt = c.label ?? c.camera ?? "Camera";
    img.draggable = false;
    img.classList.add("hidden");
    box.append(img, says);
    if (c.label && !big) e.append(el("span", "pc-label", c.label));
    e.append(box);
    let url = null, was = false, seen = 0;
    // An old picture must not look like the present.
    const bad = (why) => { says.textContent = why + (seen ? `. The picture is from ${new Date(seen).toLocaleTimeString([], { hour12: false })}` : ""); says.classList.remove("hidden"); img.classList.add("old"); };
    async function look() {
      if (e.isConnected) was = true;
      else if (was) { if (url) URL.revokeObjectURL(url); return; }
      let next = 1000;
      if (e.isConnected && !document.hidden && e.offsetParent && online && !(whole && !big)) {
        try {
          const r = await fetch(new URL(`.${path}/picture?large=${!!big}&${which}`, document.baseURI), { cache: "no-store" }), type = r.headers.get("content-type") ?? "";
          if (type.startsWith("image/")) {
            const old = url, blob = await r.blob();
            url = URL.createObjectURL(blob);
            img.src = url;
            await img.decode().catch(() => {});
            if (old) URL.revokeObjectURL(old);
            img.classList.remove("hidden", "old");
            says.classList.add("hidden");
            seen = Date.now();
            if (r.headers.get("x-live") === "1") next = 120;
            // Some cameras have only huge pictures: about 500 kB a second are enough beside others.
            else if (!big) next = Math.max(next, Math.min(blob.size / 500, 5000));
          } else {
            const j = await r.json().catch(() => null);
            bad(app.me?.role === "listener" ? "Not for listeners" : j?.message || `No picture (${r.status})`);
            next = 5000;
          }
        } catch { bad("No answer from ShackHub"); next = 3000; }
      }
      setTimeout(look, next);
    }
    const order = (body) => api("POST", `${path}?${which}`, body).then((a) => { if (!a.ok || a.data?.ok === false) problem(a.data?.message || "The camera did not move"); }, () => problem("No answer from ShackHub"));
    async function buttons() {
      const a = await api("GET", `${path}?${which}`).catch(() => null);
      if (!a?.ok || !(a.data.moves?.length || a.data.presets?.length)) return;
      const about = a.data, pad = el("div", "pc-ptz"), has = (m) => about.moves.includes(m);
      for (const [m, sign, title] of [["left", "◀", "Turn left"], ["right", "▶", "Turn right"], ["up", "▲", "Turn up"], ["down", "▼", "Turn down"], ["zoom_out", "−", "Zoom out"], ["zoom_in", "+", "Zoom in"]]) {
        if (!has(m)) continue;
        const b = el("button", m, sign);
        Object.assign(b, { type: "button", title: about.steps ? title : `${title} while you hold it` });
        b.setAttribute("aria-label", title);
        let held = 0;
        const stop = () => { if (!held) return; clearInterval(held); held = 0; if (!about.steps) order({ move: "stop" }); };
        const start = () => {
          if (held || editor) return;
          order({ move: m });
          // ShackHub stops the camera if this is no longer heard.
          held = setInterval(() => { if (!b.isConnected || document.hidden) stop(); else if (!about.steps) order({ move: m }); }, 600);
        };
        b.addEventListener("pointerdown", (ev) => { if (ev.button) return; b.setPointerCapture(ev.pointerId); start(); });
        for (const t of ["pointerup", "pointercancel", "lostpointercapture", "blur"]) b.addEventListener(t, stop);
        b.addEventListener("keydown", (ev) => { if ((ev.key === " " || ev.key === "Enter") && !ev.repeat) { ev.preventDefault(); start(); } });
        b.addEventListener("keyup", stop);
        b.addEventListener("contextmenu", (ev) => ev.preventDefault());
        pad.append(b);
      }
      if (pad.childElementCount) box.append(pad);
      if (about.presets.length) {
        const row = el("div", "pc-presets");
        for (const p of about.presets) {
          const b = el("button", "", p);
          Object.assign(b, { type: "button", title: `Turn the camera to “${p}”` });
          b.addEventListener("click", () => { if (!editor) order({ go: p }); });
          row.append(b);
        }
        e.append(row);
      }
    }
    if (editor) says.textContent = c.camera ? `Camera “${c.label || c.camera}”` : "Choose the camera";
    else {
      setTimeout(look, 0);
      if (may) buttons();
      if (!big) {
        img.title = "Show it large";
        img.addEventListener("click", () => {
          const d = el("dialog", "pc-whole"), close = el("button", "", "×"), v = camera(id, c, _ctx, true);
          Object.assign(close, { type: "button", title: "Close" });
          close.setAttribute("aria-label", "Close");
          d.append(v.el, close);
          document.body.append(d);
          close.addEventListener("click", () => d.close());
          d.addEventListener("close", () => { whole = null; d.remove(); });
          whole = d;
          d.showModal();
        });
      }
    }
    return { el: e, show() {} };
  }
  let whole = null; // the large picture: the small one rests meanwhile

  // Radios against antennas: a click connects. The bridge refuses an antenna
  // that is in use and never switches under a transmitter; this shows it.
  function antennaSwitch(id, c, ctx) {
    const e = el("div", "pc pc-antennas"), grid = el("div", "pc-matrix");
    const ants = c.choices || [], rows = c.rows || [];
    const named = (i) => c.names?.[i] ?? ants[i];
    const key = (k) => k.replace(/\$(\w+)/g, (_, v) => app.state.get("var." + v) ?? "");
    const same = (a, b) => a !== undefined && a !== "" && (String(a) === String(b) || Number(a) === Number(b));
    grid.style.setProperty("--ants", ants.length);
    const longest = Math.max(1, ...ants.map((_, i) => named(i).length));
    if (longest * 8 > ((c.size?.[0] ?? 1) * ctx.cell) / (ants.length + 1.1) - 6) grid.classList.add("tight");
    grid.setAttribute("role", "group");
    grid.setAttribute("aria-label", c.label ?? id);
    grid.append(el("span", "pc-label", c.label ?? id));
    ants.forEach((_, i) => { const h = el("span", "pc-ant", named(i)); h.title = named(i); grid.append(h); });
    const cells = rows.map((r, n) => {
      const head = el("span", "pc-rig", r.name);
      head.title = r.name;
      grid.append(head);
      const all = ants.map((a, i) => {
        const b = el("button");
        b.type = "button";
        b.addEventListener("click", () => {
          const on = b.classList.contains("on");
          if (!on) input(id, { choose: `${n}:${a}` });
          else if (c.off !== undefined) input(id, { choose: `${n}:` });
        });
        grid.append(b);
        return b;
      });
      return { head, all };
    });
    e.append(grid);
    function paint() {
      const at = rows.map((r) => {
        const v = r.shows ? app.state.get(key(r.shows)) : undefined;
        return v ?? app.state.get(key(r.key || ""));
      });
      rows.forEach((r, n) => {
        const { head, all } = cells[n];
        const tx = !!r.radio && ["ptt", "tune"].some((k) => isOn(app.state.get(key(`radio.${r.radio}.tx.${k}`))));
        head.classList.toggle("tx", tx);
        ants.forEach((a, i) => {
          const on = same(at[n], a), user = c.shared ? -1 : at.findIndex((v, m) => m !== n && same(v, a)), b = all[i];
          b.classList.toggle("on", on);
          b.classList.toggle("taken", !on && user >= 0);
          b.classList.toggle("held", !on && tx);
          b.disabled = !ctx.enabled || tx || (!on && user >= 0);
          b.setAttribute("aria-pressed", on);
          const why = tx ? `${r.name} is transmitting` : !on && user >= 0 ? `${named(i)} is in use by ${rows[user].name}` : `${r.name}: ${named(i)}`;
          b.title = why;
          b.setAttribute("aria-label", why);
        });
      });
    }
    const keys = () => rows.flatMap((r) => [r.key, r.shows, r.radio && `radio.${r.radio}.tx.ptt`, r.radio && `radio.${r.radio}.tx.tune`]).filter(Boolean).map(key);
    paint();
    return { el: e, show: paint, watches: (k) => k.startsWith("var.") || keys().includes(k), again: paint };
  }
  function problem(message) {
    const n = $("#panel-note");
    n.textContent = message;
    n.classList.add("bad");
    n.classList.remove("hidden");
    clearTimeout(noteTimer);
    noteTimer = setTimeout(note, 5000);
  }

  function display(id, c) {
    const e = el("div", "pc pc-display");
    if (c.label) e.append(el("span", "pc-label", c.label));
    const text = el("span", "pc-text", "–");
    e.append(text);
    return { el: e, show(s) { text.textContent = s.text ?? "–"; } };
  }

  function led(id, c) {
    const e = el("div", "pc pc-led");
    e.append(el("i"), el("span", "pc-label", c.label ?? id));
    return {
      el: e,
      show(s) { e.classList.toggle("on", !!s.on); e.classList.toggle("blink", !!s.blink); },
    };
  }

  const KINDS = { button, switch: button, knob: slider, fader: slider, meter, analog_meter: analog, frequency, selector, band_map: bandMap, spectrum, audio, microphone, recorder, log_qso: logQso, send_spot: sendSpot, ft8, cw_skimmer: skimmer, rtty_skimmer: skimmer, cw_keyer: cwKeyer, rtty_keyer: cwKeyer, memories, rotator, antenna_switch: antennaSwitch, world_map: worldMap, camera, weather: weatherPanel, propagation: propagationPanel, display, led };

  // ---------------------------------------------------------- the keyboard
  // Controls can have keys of their own (`hotkey`, `key_up`, `key_down`).
  // They work while the panel is on screen and nothing is being typed.
  const down = new Map(); // physical key -> function that lets go
  window.addEventListener("keydown", (ev) => {
    if (ev.ctrlKey || ev.altKey || ev.metaKey) { // the release may never arrive
      for (const release of down.values()) release();
      down.clear();
      return;
    }
    if (ev.defaultPrevented || !onScreen() || !online || editor) return;
    if (ev.target.closest?.("input, select, textarea, [contenteditable]")) return;
    const name = ev.key === " " ? "space" : ev.key.toLowerCase();
    const k = [...views.values()].flatMap((v) => v.hotkeys || []).find((h) => h.name === name);
    if (!k) return;
    ev.preventDefault();
    if (ev.repeat || down.has(ev.code)) return;
    down.set(ev.code, k.release);
    k.press();
  });
  window.addEventListener("keyup", (ev) => {
    const release = down.get(ev.code);
    if (!release) return;
    ev.preventDefault(); // or the button with the focus would be clicked too
    down.delete(ev.code);
    release();
  });

  // ---------------------------------------------------------- drawing
  // A control that fails must not take the rest of the panel with it.
  function make(id, c, ctx) {
    try {
      return KINDS[c.type](id, c, ctx);
    } catch (err) {
      console.error(err);
      const e = el("div", "pc"), says = el("p", "pc-says bad", "This control can't be shown. Reload the page, and report it if that doesn't help");
      e.append(el("span", "pc-label", c.label || id), says);
      return { el: e, show() {} };
    }
  }
  function rights(maps, type) {
    const me = app.me || {};
    const tx = ["microphone", "cw_keyer", "rtty_keyer"].includes(type) || transmits(maps);
    if (!me.auth) return { tx, enabled: false, why: "Panels need a login" };
    if (me.role === "listener") return { tx, enabled: false, why: "Only to watch and listen" };
    if (me.role !== "operator" && me.role !== "admin") return { tx, enabled: false, why: "Your account may only watch" };
    if (tx && !me.tx) return { tx, enabled: false, why: "Your account may not transmit" };
    return { tx, enabled: true };
  }
  // The device that a control works with but the profile doesn't have (any
  // more), e.g. after it was added again under another name.
  function noDevice(maps, shown) {
    const names = [], key = (k) => names.push(/^radio\.([^.]+)\./.exec(k || "")?.[1]);
    const look = (a) => {
      if (!a || typeof a !== "object") return;
      if (Array.isArray(a.macro)) a.macro.forEach(look);
      if (typeof a.toggle === "string") key(a.toggle);
      for (const x of [a.set, a.step, a.cycle]) key(x?.key);
      for (const x of [a.raw, a.mqtt_publish, a.http_request]) names.push(x?.endpoint);
    };
    maps.forEach((m) => look(m.action));
    key(shown);
    const has = app.profile?.endpoints;
    return has && names.find((n) => n && !/[${}]/.test(n) && !Object.hasOwn(has, n));
  }
  function note() {
    const me = app.me || {};
    const n = $("#panel-note");
    clearTimeout(noteTimer);
    n.classList.remove("bad");
    n.textContent = "";
    if (name && !me.auth) {
      n.append("To use the controls, add an account first: everyone who operates a radio in the browser logs in. ");
      const a = el("a", "", "Open Settings → Accounts");
      a.href = "#settings";
      n.append(a);
    } else if (name && me.role === "viewer") n.textContent = "Your account may only watch.";
    else if (lost.length) {
      const [first] = lost, more = lost.filter((x) => x.device === first.device).map((x) => `“${x.label}”`);
      n.textContent = `${more.join(", ")} can't work: there is no device called “${first.device}”. Choose another device for ${more.length > 1 ? "them" : "it"} in the panel editor.`;
      n.classList.add("bad");
    }
    n.classList.toggle("hidden", !n.textContent);
  }
  function apply(id) {
    const v = views.get(id);
    if (!v) return;
    const s = (shows[name] || {})[id] || {};
    const color = s.color || v.color;
    // As a property value, so a color from the profile can't be markup.
    if (color) v.el.style.setProperty("--c", color); else v.el.style.removeProperty("--c");
    v.show(s);
  }
  // Who operates, if several take turns.
  function operator() {
    const me = app.profile?.station?.call, others = (app.profile?.operators || []).map((s) => s.call);
    if (!others.length) return null;
    const l = el("label", "operator", "Operator"), s = el("select");
    s.append(...[me, ...others].filter(Boolean).sort().map((c) => new Option(c, c, c === me, c === me)));
    if (!me) s.prepend(new Option("–", "", true, true));
    s.disabled = app.me?.role === "viewer";
    s.addEventListener("change", async () => {
      const r = await api("PUT", "/api/operator", { call: s.value }).catch(() => null);
      if (r?.ok) return; // the new profile draws everything
      s.value = me ?? "";
      toast("down", "The operator was not switched", r?.data?.message || "ShackHub does not answer");
    });
    l.append(s);
    return l;
  }
  // The thin line above a panel that stands alone.
  function aloneBar(list) {
    const b = $("#panel-bar"), title = list[name]?.surface.title || name || "ShackHub";
    document.title = title;
    b.textContent = "";
    b.append(el("span", "", title));
    const who = operator();
    if (who) b.append(who);
    if (canFull) {
      const f = el("button", "small", "Full screen");
      f.addEventListener("click", fullScreen);
      b.append(f);
    }
    const a = el("a", "", "ShackHub");
    a.href = "./#panels";
    if (app.me?.role === "listener") { // the rest is not for them
      a.textContent = app.me.open ? "Log in" : "Log out";
      a.addEventListener("click", async (ev) => {
        ev.preventDefault();
        await api("POST", "/api/logout");
        location.href = new URL("./", document.baseURI);
      });
    }
    b.append(a);
  }
  let drawnFor = null;
  function draw() {
    if (editor) return;
    const list = all();
    const names = Object.keys(list);
    if (!list[name] && !(only && names.length)) { letGo(); silence(); name = names[0] ?? null; }
    const me = app.me || {}, kind = screenKind();
    const key = JSON.stringify([name, kind, list[name]?.surface, list[name]?.mappings, list[name]?.feedback, app.profile?.station, app.profile?.operators, app.profile?.memories, app.profile?.directions, app.profile?.iaru_region, names, me.auth, me.role, me.tx]);
    if (drawnFor !== myCall()) { ft8Worked.clear(); drawnFor = myCall(); } // someone else operates
    if (key === drawn) { for (const id of views.keys()) apply(id); return; }
    letGo();
    drawn = key;
    views.clear();
    const bar = $("#panel-names");
    bar.textContent = "";
    const admin = me.role === "admin";
    bar.classList.toggle("hidden", !names.length && !admin);
    if (names.length > 1) for (const n of names) {
      const b = el("button", n === name ? "primary" : "", list[n].surface.title || n);
      b.addEventListener("click", () => { letGo(); if (n !== name) silence(); name = n; draw(); });
      bar.append(b);
    }
    const tools = el("span", "panel-tools");
    if (name && canFull) {
      const b = el("button", "", "Full screen");
      b.addEventListener("click", fullScreen);
      tools.append(b);
    }
    if (name) {
      const a = el("a", "button", "Open alone");
      a.href = "panel/" + encodeURIComponent(name) + "/";
      a.target = "_blank";
      a.title = "This panel without the rest of the page, to bookmark or install on a tablet or phone";
      tools.append(a);
    }
    bar.append(tools);
    if (admin) {
      if (name) {
        const b = el("button", "", "Edit");
        b.addEventListener("click", () => panelEditor.open(name, !!list[name].builtin));
        tools.append(b);
      }
      const b = el("button", "", "New panel");
      b.addEventListener("click", () => panelEditor.create());
      tools.append(b);
    }
    if (only) aloneBar(list);
    const box = $("#panel");
    box.textContent = "";
    lost.length = 0;
    note();
    if (!name) {
      const e = el("p", "muted", "There is no radio yet. Once one is set up, a panel for it appears here. ");
      const a = el("a", "admin-only", "Add a radio in Devices");
      a.href = "#devices";
      e.append(a);
      box.style.removeProperty("--cols");
      box.append(e);
      return;
    }
    const panel = list[name];
    if (!panel) { // an old bookmark
      const e = el("p", "muted", `There is no panel “${name}” any more. `);
      for (const n of names) {
        const a = el("a", "", list[n].surface.title || n);
        a.href = "panel/" + encodeURIComponent(n) + "/";
        e.append(a, " ");
      }
      box.style.setProperty("--cols", 1);
      box.append(e);
      return;
    }
    const layout = layoutOf(panel.surface, kind);
    const steps = Object.keys(panel.surface.controls || {}).some((id) => mapped(panel, id)
      .some((m) => m.action?.set?.key === STEP_KEY || m.action?.cycle?.key === STEP_KEY));
    box.style.setProperty("--cols", layout.columns);
    box.style.setProperty("--rows", Math.max(1, ...Object.values(layout.controls).map((p) => p.at[1] + (p.size?.[1] ?? 1))));
    for (const [id, c] of Object.entries(panel.surface.controls || {})) {
      const place = layout.controls[id];
      if (!place) continue; // not on this screen
      const maps = mapped(panel, id);
      const ctx = { maps, steps, light: hasLight(panel, id), key: keyShown(maps, panel.feedback, id), cell: cellOf(kind, layout.columns), ...rights(maps, c.type) };
      const v = make(id, { ...c, size: place.size }, ctx);
      v.color = c.color;
      const [x, y] = place.at, [w, h] = place.size || [1, 1];
      v.el.style.gridArea = `${y + 1} / ${x + 1} / span ${h} / span ${w}`;
      v.el.dataset.control = id;
      const device = noDevice(maps, ctx.key);
      if (device) {
        lost.push({ label: c.label || id, device });
        v.el.classList.add("no-device");
      }
      if (!ctx.enabled && ["button", "switch", "knob", "fader", "selector", "band_map", "spectrum", "memories", "rotator", "antenna_switch", "microphone", "recorder", "cw_keyer", "rtty_keyer", "log_qso", "send_spot"].includes(c.type)) {
        v.el.classList.add("locked");
        v.el.title = ctx.why;
        if (c.type === "microphone") v.el.querySelectorAll("button, input").forEach((x) => { x.disabled = true; });
        if (v.el.tagName === "BUTTON") v.el.disabled = true;
      }
      box.append(v.el);
      views.set(id, v);
      apply(id);
    }
    silence((id) => views.get(id)?.changed);
    note();
  }

  return {
    contest: contestShow,
    operator,
    hello(p) { shows = p; online = true; refusedWhy = ""; if (["operator", "admin"].includes(app.me?.role)) loadTapes(); $("#panel").classList.remove("offline"); note(); draw(); },
    update() { dxNews++; if (online) draw(); },
    show(panel, control, s) {
      (shows[panel] ||= {})[control] = s;
      if (editor) editor.show(panel, control, s);
      else if (panel === name) apply(control);
    },
    // For controls that show more than one value.
    state(key) {
      for (const v of views.values()) if (v.watches?.(key)) v.again(key);
    },
    spots,
    recordings: loadTapes,
    tapes: () => { if (!tapes.asked) loadTapes(); return tapes.list || []; },
    cwMessages,
    rttyMessages,
    mic(m) {
      if (!mic || m.radio !== mic.radio) return;
      if (!m.on) return mic.stop(m.message);
      Object.assign(mic, { on: true, live: m.live });
      if (m.message) problem(m.message);
      views.get(mic.id)?.changed?.();
    },
    refused(control, message) {
      if (editor) return;
      const n = $("#panel-note");
      n.textContent = message;
      n.classList.add("bad");
      n.classList.remove("hidden");
      clearTimeout(noteTimer);
      noteTimer = setTimeout(note, 5000);
    },
    // Without a connection nothing on the panel is true any more. The
    // bridge has let go of everything by itself.
    closed(why) { refusedWhy = why; },
    offline() { online = false;
      mic?.stop();
      letGo();
      $("#panel").classList.add("offline");
      if (only) { $("#panel-note").textContent = refusedWhy || "No connection to ShackHub. Trying again…"; $("#panel-note").classList.remove("hidden"); }
    },
    // For the editor: draw a control that does nothing, and take over the grid.
    build(id, c, maps, feedback, kind, columns) {
      return make(id, c, { maps, light: hasLight({ feedback }, id), key: keyShown(maps, feedback, id), cell: cellOf(kind, columns), enabled: true });
    },
    layoutOf,
    only,
    last: (panel, control) => (shows[panel] || {})[control] || {},
    names: () => Object.keys(all()),
    edit(e) { letGo(); silence(); editor = e; drawn = ""; views.clear(); clearTimeout(noteTimer); $("#panel-note").classList.add("hidden"); },
    editDone(show) { editor = null; if (show) name = show; draw(); },
    select(n) { if (!editor) { if (n !== name) silence(); name = n; draw(); } },
    shown(on) { if (visible && !on) { letGo(); mic?.stop(); } visible = on; },
  };
})();
