"use strict";
// Bildschirmfenster des Supporters: zeigt den Bildschirm des Geräts, gibt
// Maus und Tastatur weiter. Reiter = laufende Fernwartungen; mit `solo`
// zeigt das Fenster genau einen Bildschirm einer Sitzung.

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const $ = (s) => document.querySelector(s);
const CFG = window.__LL_VIEW || { sid: null, mon: null, solo: false };
const SCREENSHOT_STREAM = 250;
const VIEWER_OS = navigator.userAgent.includes("Mac") ? "macos" : navigator.userAgent.includes("Windows") ? "windows" : "linux";

const canvas = $("#screen");
const ime = $("#ime"); // nimmt Tastatur und Komposition (Tottasten ^ ´ `, Eingabemethoden) entgegen
const ctx = canvas.getContext("2d");
const stage = $("#stage");

let sessions = [];          // eigene verbundene Fernwartungen
let activeId = CFG.sid;     // Sitzung im aktiven Reiter
let view = null;            // { id, sid, stream }
let hostOs = null;
let monitors = [];
let monitorId = CFG.mon;
let frameSize = null;       // [w, h] des letzten Bildes
let latched = new Set();    // eingerastete Sondertasten (Codes)
let viewOnly = false;
let pendingShot = null;

// --- Hilfen ----------------------------------------------------------------

function toast(text, ms = 3500) {
  const t = $("#toast");
  t.textContent = text;
  t.classList.remove("hidden");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add("hidden"), ms);
}

function overlay(text, { center = false, warn = false } = {}) {
  const o = $("#overlay");
  o.classList.toggle("hidden", !text);
  o.classList.toggle("center", center);
  o.classList.toggle("warn", warn);
  if (text) o.textContent = text;
}

function fmt(sec) {
  sec = Math.max(0, Math.floor(sec));
  const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  return (h ? `${h}:` : "") + `${String(m).padStart(h ? 2 : 1, "0")}:${String(s).padStart(2, "0")}`;
}

function send(msg) {
  if (!view) return;
  invoke("view_send", { view: view.id, msg }).catch(() => {});
}

function input(ev) {
  if (viewOnly) return;
  send({ t: "input", ev });
}

function quality() {
  const q = $("#quality").value;
  const dpr = window.devicePixelRatio || 1;
  const width = Math.round(stage.clientWidth * dpr);
  if (q === "high") return { max_width: width, quality: 85 };
  if (q === "fast") return { max_width: Math.round(width * 0.6), quality: 50 };
  return { max_width: width, quality: 70 };
}

function startScreen() {
  if (!view) return;
  send({ t: "screen_start", stream: view.stream, monitor: monitorId, ...quality() });
}

// --- Sitzungen / Reiter -----------------------------------------------------

async function refreshSessions() {
  let st;
  try { st = await invoke("status"); } catch { return; }
  sessions = (st.sessions || []).filter((s) => s.role === "viewer" && s.state === "connected");
  if (CFG.solo) {
    const s = sessions.find((x) => x.id === CFG.sid);
    if (!s) { overlay("Die Sitzung wurde beendet.", { center: true }); detach(); return; }
    document.title = `Lifeline – ${s.peer_name}`;
    $("#timer").textContent = fmt(Date.now() / 1000 - s.started_at);
    if (!view) attach(s.id);
    return;
  }
  if (!sessions.some((s) => s.id === activeId)) activeId = sessions[0]?.id || null;
  renderTabs();
  const active = sessions.find((s) => s.id === activeId);
  $("#timer").textContent = active ? fmt(Date.now() / 1000 - active.started_at) : "";
  if (!active) {
    detach();
    clearCanvas();
    overlay("Keine laufende Fernwartung.", { center: true });
    return;
  }
  if (!view || view.sid !== activeId) attach(activeId);
}

function renderTabs() {
  const box = $("#tabs");
  box.innerHTML = "";
  for (const s of sessions) {
    const t = document.createElement("div");
    t.className = "tab" + (s.id === activeId ? " active" : "");
    t.title = s.peer_id ? `ID ${String(s.peer_id).replace(/(\d{3})(?=\d)/g, "$1 ")}` : "";
    t.innerHTML = '<span class="name"></span><button class="x" title="Sitzung beenden">×</button>';
    t.querySelector(".name").textContent = s.peer_name || "Gerät";
    t.onclick = () => { if (activeId !== s.id) { activeId = s.id; refreshSessions(); } };
    t.querySelector(".x").onclick = async (e) => {
      e.stopPropagation();
      if (view?.sid === s.id) detach();
      try { await invoke("session_close", { sessionId: s.id }); } catch { /* schon beendet */ }
      refreshSessions();
    };
    box.appendChild(t);
  }
}

// --- Datenstrom ---------------------------------------------------------------

async function attach(sid) {
  detach();
  monitors = [];
  hostOs = null;
  viewOnly = false;
  frameSize = null;
  monitorId = CFG.solo ? CFG.mon : null;
  clearCanvas();
  overlay("Verbinde mit dem Bildschirm …", { center: true });
  const channel = new T.core.Channel();
  const stream = 1 + Math.floor(Math.random() * 240);
  const v = { id: null, sid, stream };
  view = v;
  channel.onmessage = (m) => onPacket(v, m);
  try {
    v.id = await invoke("view_attach", { sessionId: sid, clipboard: !CFG.solo, onEvent: channel });
  } catch (e) {
    if (view === v) { view = null; overlay(`Bildschirm nicht verfügbar: ${e}`, { center: true, warn: true }); }
    return;
  }
  if (view !== v) { invoke("view_detach", { view: v.id }); return; }
  send({ t: "monitors_request" });
  if (!CFG.solo && audioOn) send({ t: "audio_start" });
}

function detach() {
  if (!view) return;
  const v = view;
  view = null;
  if (v.id != null) {
    if (!CFG.solo) invoke("view_send", { view: v.id, msg: { t: "audio_stop" } }).catch(() => {});
    invoke("view_send", { view: v.id, msg: { t: "screen_stop", stream: v.stream } })
      .catch(() => {})
      .finally(() => invoke("view_detach", { view: v.id }));
  }
  releaseLatched(true);
}

function onPacket(v, m) {
  if (view !== v) return;
  if (m instanceof ArrayBuffer) return onFrame(v, new Uint8Array(m));
  if (m instanceof Uint8Array) return onFrame(v, m);
  if (Array.isArray(m)) return onFrame(v, new Uint8Array(m));
  const msg = typeof m === "string" ? JSON.parse(m) : m;
  switch (msg.t) {
    case "monitors": onMonitors(msg); break;
    case "screen_error":
      if (msg.stream == null || msg.stream === v.stream || msg.stream === SCREENSHOT_STREAM) {
        overlay(msg.reason, { center: !frameSize, warn: true });
        if (msg.stream === SCREENSHOT_STREAM) pendingShot = null;
      }
      break;
    case "clipboard":
      toast("Zwischenablage vom Gerät übernommen", 1800);
      break;
    case "notice":
      if (msg.text.startsWith("Nur ansehen")) setViewOnly(true);
      toast(msg.text, 6000);
      break;
    case "stream_closed":
      if (view === v) { view = null; overlay("Verbindung zum Bildschirm beendet.", { center: true }); }
      break;
  }
}

function onMonitors(msg) {
  hostOs = msg.os;
  monitors = msg.list || [];
  if (!monitorId || !monitors.some((m) => m.id === monitorId)) {
    monitorId = (monitors.find((m) => m.primary) || monitors[0])?.id || null;
  }
  renderMonitors();
  renderKeys();
  const mapWrap = $("#cmdmap-wrap");
  mapWrap.classList.toggle("hidden", !(VIEWER_OS === "macos" && hostOs !== "macos"));
  startScreen();
}

function renderMonitors() {
  const box = $("#monitors");
  box.innerHTML = "";
  $("#popout").classList.toggle("hidden", CFG.solo || monitors.length < 2);
  if (CFG.solo || monitors.length < 2) return;
  monitors.forEach((m, i) => {
    const b = document.createElement("button");
    b.textContent = `${i + 1}`;
    b.title = `${m.name || "Bildschirm " + (i + 1)} – ${m.width}×${m.height}${m.primary ? " (Hauptbildschirm)" : ""}`;
    b.classList.toggle("active", m.id === monitorId);
    b.onclick = () => { monitorId = m.id; frameSize = null; renderMonitors(); startScreen(); };
    box.appendChild(b);
  });
  const all = document.createElement("button");
  all.textContent = "Alle";
  all.title = "Jeden weiteren Bildschirm in einem eigenen Fenster öffnen";
  all.onclick = () => {
    monitors.filter((m) => m.id !== monitorId).forEach((m) => popout(m));
  };
  box.appendChild(all);
}

function popout(m) {
  const s = sessions.find((x) => x.id === view?.sid);
  const i = monitors.indexOf(m) + 1;
  invoke("monitor_window", {
    sessionId: view.sid, monitor: m.id,
    title: `${s?.peer_name || "Gerät"} – Bildschirm ${i}`,
  }).catch((e) => toast(String(e)));
}
$("#popout").onclick = () => {
  const m = monitors.find((x) => x.id === monitorId);
  if (m) popout(m);
};

// --- Bilder -------------------------------------------------------------------

let drawing = false;
let queued = null;

function onFrame(v, buf) {
  if (buf[0] === 2) return onAudio(buf);
  if (buf[0] !== 1 || buf.length < 10) return;
  const stream = buf[1];
  const seq = ((buf[2] << 24) | (buf[3] << 16) | (buf[4] << 8) | buf[5]) >>> 0;
  const w = (buf[6] << 8) | buf[7];
  const h = (buf[8] << 8) | buf[9];
  const jpeg = buf.subarray(10);
  if (stream === SCREENSHOT_STREAM) return saveShot(jpeg);
  if (stream !== v.stream) return;
  // Immer nur das neueste Bild zeichnen
  queued = { v, stream, seq, w, h, jpeg };
  if (!drawing) drawNext();
}

async function drawNext() {
  const f = queued;
  queued = null;
  if (!f) return;
  drawing = true;
  try {
    const bmp = await createImageBitmap(new Blob([f.jpeg], { t: "image/jpeg" }));
    if (canvas.width !== f.w || canvas.height !== f.h) {
      canvas.width = f.w;
      canvas.height = f.h;
    }
    ctx.drawImage(bmp, 0, 0);
    bmp.close();
    if (!frameSize || frameSize[0] !== f.w || frameSize[1] !== f.h) {
      frameSize = [f.w, f.h];
      layout();
    }
    const o = $("#overlay");
    if (o.classList.contains("center")) overlay(null);
  } catch { /* defektes Bild überspringen */ }
  if (view === f.v) send({ t: "frame_ack", stream: f.stream, seq: f.seq });
  drawing = false;
  if (queued) drawNext();
}

function clearCanvas() {
  canvas.width = 16;
  canvas.height = 9;
  ctx.clearRect(0, 0, 16, 9);
  canvas.style.width = "0px";
  canvas.style.height = "0px";
}

function layout() {
  if (!frameSize) return;
  const [w, h] = frameSize;
  const sw = stage.clientWidth, sh = stage.clientHeight;
  const scale = Math.min(sw / w, sh / h);
  canvas.style.width = `${Math.floor(w * scale)}px`;
  canvas.style.height = `${Math.floor(h * scale)}px`;
}

let resizeTimer;
window.addEventListener("resize", () => {
  layout();
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(startScreen, 400);
});
$("#quality").onchange = startScreen;

// --- Screenshots --------------------------------------------------------------

function shotDir() {
  try { return localStorage.getItem("ll-shot-dir"); } catch { return null; }
}

async function chooseShotDir() {
  try {
    const dir = await T.dialog.open({ directory: true, title: "Speicherort für Screenshots", defaultPath: shotDir() || undefined });
    if (typeof dir === "string" && dir) {
      try { localStorage.setItem("ll-shot-dir", dir); } catch { /* egal */ }
      toast(`Screenshots werden gespeichert in: ${dir}`);
      return dir;
    }
  } catch (e) { toast(`Ordnerauswahl nicht möglich: ${e}`); }
  return null;
}
$("#shot-dir").onclick = chooseShotDir;

$("#shot").onclick = async () => {
  if (!view) return;
  if (!shotDir()) {
    const def = await invoke("default_screenshot_dir").catch(() => null);
    const dir = (await chooseShotDir()) || def;
    if (!dir) return;
    try { localStorage.setItem("ll-shot-dir", dir); } catch { /* egal */ }
  }
  pendingShot = sessions.find((s) => s.id === view.sid)?.peer_name || "Gerät";
  send({ t: "screen_start", stream: SCREENSHOT_STREAM, monitor: monitorId, max_width: 100000, quality: 92 });
  toast("Screenshot wird aufgenommen …", 1500);
};

async function saveShot(jpeg) {
  if (!pendingShot) return;
  const peer = pendingShot;
  pendingShot = null;
  let bin = "";
  for (let i = 0; i < jpeg.length; i += 0x8000) bin += String.fromCharCode.apply(null, jpeg.subarray(i, i + 0x8000));
  const d = new Date();
  const p2 = (n) => String(n).padStart(2, "0");
  const name = `Lifeline ${peer} ${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())} ${p2(d.getHours())}-${p2(d.getMinutes())}-${p2(d.getSeconds())}`;
  try {
    const path = await invoke("save_screenshot", { dir: shotDir(), name, data: btoa(bin) });
    toast(`Screenshot gespeichert: ${path}`, 5000);
  } catch (e) { toast(String(e), 6000); }
}

// --- Maus ------------------------------------------------------------------------

function setViewOnly(v) {
  viewOnly = v;
  $("#viewonly").classList.toggle("hidden", !v);
  canvas.classList.toggle("viewonly", v);
}

let moveQueued = null;
function pos(e) {
  const r = canvas.getBoundingClientRect();
  return { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height };
}
canvas.addEventListener("mousemove", (e) => {
  if (!monitorId) return;
  const first = !moveQueued;
  moveQueued = pos(e);
  if (first) requestAnimationFrame(() => {
    const p = moveQueued;
    moveQueued = null;
    if (p) input({ t: "mouse_move", monitor: monitorId, x: p.x, y: p.y });
  });
});
const BUTTONS = ["left", "middle", "right"];
canvas.addEventListener("mousedown", (e) => {
  ime.focus();
  e.preventDefault();
  const p = pos(e);
  input({ t: "mouse_move", monitor: monitorId, x: p.x, y: p.y });
  pressMods(e, true);
  input({ t: "mouse_button", button: BUTTONS[e.button] || "left", down: true });
});
canvas.addEventListener("mouseup", (e) => {
  e.preventDefault();
  input({ t: "mouse_button", button: BUTTONS[e.button] || "left", down: false });
  pressMods(e, false);
  releaseLatched();
});
canvas.addEventListener("contextmenu", (e) => e.preventDefault());
canvas.addEventListener("wheel", (e) => {
  e.preventDefault();
  const unit = e.deltaMode === 1 ? 1 : 40; // Zeilen oder Pixel
  const dy = Math.trunc(e.deltaY / unit) || Math.sign(e.deltaY);
  const dx = Math.trunc(e.deltaX / unit) || Math.sign(e.deltaX);
  input({ t: "wheel", dx, dy });
}, { passive: false });

// --- Tastatur ----------------------------------------------------------------------

const MOD_CODES = ["ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight"];

function mapCode(code) {
  // Mac-Supporter → Windows/Linux: ⌘ wie Strg behandeln (⌘C = Strg+C)
  if ((code === "MetaLeft" || code === "MetaRight") && VIEWER_OS === "macos" && hostOs && hostOs !== "macos" && $("#cmdmap").checked) {
    return "ControlLeft";
  }
  return code;
}

/// Gedrückte Modifikatoren des Ereignisses (+ eingerastete) als Liste von Codes
/// Gedrückte Modifikatoren: echte Tasten (ggf. ⌘→Strg) + eingerastete Leisten-Tasten (immer wie beschriftet)
function activeMods(e) {
  const phys = [];
  if (e) {
    if (e.shiftKey) phys.push("ShiftLeft");
    if (e.ctrlKey) phys.push("ControlLeft");
    if (e.altKey) phys.push(e.getModifierState && e.getModifierState("AltGraph") ? "AltRight" : "AltLeft");
    if (e.metaKey) phys.push("MetaLeft");
  }
  return [...new Set([...phys.map(mapCode), ...latched])];
}

function pressMods(e, down) {
  const held = latchedMapped();
  const mods = [...new Set(activeMods(e))].filter((c) => !held.includes(c));
  for (const c of down ? mods : mods.reverse()) input({ t: "key", code: c, down });
}

function tap(code, e) {
  const held = latchedMapped();
  const extra = [...new Set(activeMods(e))].filter((c) => !held.includes(c));
  for (const c of extra) input({ t: "key", code: c, down: true });
  input({ t: "key", code: mapCode(code), down: true });
  input({ t: "key", code: mapCode(code), down: false });
  for (const c of extra.reverse()) input({ t: "key", code: c, down: false });
  releaseLatched();
}

function latchedMapped() {
  latchUsed = true; // eine Kombination nutzt die eingerasteten Tasten
  return [...latched];
}

function isTextKey(e) {
  if (e.key.length !== 1) return false;
  if (e.metaKey) return false;
  // AltGr/Option-Zeichen (z. B. @, €) als Text, Strg-Kombinationen als Taste
  if (e.ctrlKey && !(e.getModifierState && e.getModifierState("AltGraph"))) return false;
  return latched.size === 0 || [...latched].every((c) => c.startsWith("Shift"));
}

// Tasten mit Namen (gleich auf allen Layouts) – auch Ziffernblock ohne NumLock
const NAMED = new Set(["Enter", "Backspace", "Tab", "Escape", "Delete", "Insert", "Home", "End", "PageUp", "PageDown",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "CapsLock", "NumLock", "Pause", "PrintScreen", "ContextMenu",
  ...Array.from({ length: 24 }, (_, i) => `F${i + 1}`)]);

function codeFor(e) {
  if (NAMED.has(e.key)) return e.key;
  // Buchstaben/Ziffern nach Layout des Supporters (Strg+Z bleibt Strg+Z, auch bei QWERTZ)
  if (/^[a-z0-9]$/i.test(e.key)) return `Char:${e.key.toLowerCase()}`;
  if (e.key === " ") return "Space";
  return e.code;
}

window.addEventListener("keydown", (e) => {
  if (e.target instanceof HTMLSelectElement || (e.target instanceof HTMLInputElement)) return;
  if (!view) return;
  // Tottasten und Eingabemethoden: das Zeichen kommt fertig über „compositionend“/„input“
  if (e.key === "Dead" || e.isComposing || e.keyCode === 229) return;
  e.preventDefault();
  if (MOD_CODES.includes(e.code)) return;
  if (isTextKey(e)) {
    input({ t: "text", text: e.key });
    releaseLatched();
  } else {
    tap(codeFor(e), e);
  }
}, true);
window.addEventListener("keyup", (e) => {
  if (view && !(e.target instanceof HTMLSelectElement) && !e.isComposing) e.preventDefault();
}, true);
let composing = false;
ime.addEventListener("compositionstart", () => { composing = true; });
ime.addEventListener("compositionend", (e) => {
  if (e.data) input({ t: "text", text: e.data });
  ime.value = "";
  setTimeout(() => { composing = false; }, 50);
});
ime.addEventListener("input", (e) => {
  // Windows: Zeichen nach Tottaste kommt ohne Komposition direkt an
  if (!composing && !e.isComposing && ime.value) {
    input({ t: "text", text: ime.value });
    ime.value = "";
  }
});
canvas.addEventListener("click", () => ime.focus());
window.addEventListener("focus", () => ime.focus());

// Sondertasten-Leiste
$("#keys-toggle").onclick = () => {
  const hidden = $("#keys").classList.toggle("hidden");
  $("#keys-toggle").classList.toggle("active", !hidden);
  setTimeout(layout, 0);
};

function renderKeys() {
  const os = hostOs || "windows";
  for (const b of document.querySelectorAll("#keys button")) {
    const only = b.dataset.os;
    b.classList.toggle("hidden", !!only && !only.split(" ").includes(os));
    b.classList.toggle("latched", !!b.dataset.mod && latched.has(b.dataset.mod));
  }
}

let latchUsed = false;
let tapTimer = null;

function releaseLatched(silent) {
  clearTimeout(tapTimer);
  if (!latched.size) return;
  if (!silent) for (const c of [...latched].reverse()) input({ t: "key", code: c, down: false });
  latched.clear();
  renderKeys();
}

for (const b of document.querySelectorAll("#keys button")) {
  b.onclick = () => {
    if (b.dataset.mod) {
      // Leisten-Tasten werden immer genau wie beschriftet gesendet (kein ⌘→Strg)
      const code = b.dataset.mod;
      if (latched.has(code)) {
        // zweiter Klick: loslassen (bei der Windows-Taste = einzelner Tastendruck)
        latched.delete(code);
        clearTimeout(tapTimer);
        input({ t: "key", code, down: false });
      } else {
        latched.add(code);
        latchUsed = false;
        input({ t: "key", code, down: true });
        if (b.dataset.tap) {
          // Windows-Taste: kommt in 1,5 s keine weitere Taste, gilt sie als einzelner Druck
          clearTimeout(tapTimer);
          tapTimer = setTimeout(() => {
            if (latched.has(code) && !latchUsed) {
              latched.delete(code);
              input({ t: "key", code, down: false });
              renderKeys();
            }
          }, 1500);
        }
      }
      renderKeys();
    } else if (b.dataset.key) {
      // eingerastete Modifikatoren sind schon gedrückt
      input({ t: "key", code: b.dataset.key, down: true });
      input({ t: "key", code: b.dataset.key, down: false });
      releaseLatched();
    } else if (b.dataset.special) {
      releaseLatched();
      input({ t: "special", name: b.dataset.special });
    }
    ime.focus();
  };
}

// --- Systemaudio (IMA-ADPCM → Web Audio) ---------------------------------------------

const STEPS = [7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
  107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
  876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
  5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
  27086, 29794, 32767];
const INDEX_ADJ = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

let audioOn = (() => { try { return localStorage.getItem("ll-audio") !== "off"; } catch { return true; } })();
let actx = null;
let playAt = 0;

function renderAudioBtn() {
  const b = $("#audio-toggle");
  b.textContent = audioOn ? "🔊" : "🔇";
  b.title = audioOn ? "Ton des Geräts stummschalten" : "Ton des Geräts einschalten";
  b.classList.toggle("hidden", !!CFG.solo);
}
$("#audio-toggle").onclick = () => {
  audioOn = !audioOn;
  try { localStorage.setItem("ll-audio", audioOn ? "on" : "off"); } catch { /* egal */ }
  send({ t: audioOn ? "audio_start" : "audio_stop" });
  if (audioOn) actx?.resume();
  renderAudioBtn();
};
// Browser spielen Ton erst nach einer Bedienung ab
for (const ev of ["pointerdown", "keydown"]) window.addEventListener(ev, () => actx?.resume(), true);

function onAudio(buf) {
  if (!audioOn || buf.length < 14) return;
  const ch = buf[1];
  const rate = ((buf[2] << 24) | (buf[3] << 16) | (buf[4] << 8) | buf[5]) >>> 0;
  const frames = (buf[6] << 8) | buf[7];
  if (ch !== 2 || buf.length < 14 + frames) return;
  const state = [0, 1].map((c) => {
    const o = 8 + c * 3;
    return { pred: ((buf[o] << 8) | buf[o + 1]) << 16 >> 16, index: buf[o + 2] };
  });
  if (!actx || actx.sampleRate !== rate) {
    try { actx = new AudioContext({ sampleRate: rate }); } catch { actx = new AudioContext(); }
    playAt = 0;
  }
  const out = actx.createBuffer(2, frames, rate);
  const L = out.getChannelData(0), R = out.getChannelData(1);
  for (let i = 0; i < frames; i++) {
    const b = buf[14 + i];
    L[i] = decodeNibble(state[0], b & 15) / 32768;
    R[i] = decodeNibble(state[1], b >> 4) / 32768;
  }
  const now = actx.currentTime;
  // kleiner Puffer gegen Aussetzer; bei großem Rückstand neu aufsetzen
  if (playAt < now + 0.02 || playAt > now + 0.6) playAt = now + 0.12;
  const src = actx.createBufferSource();
  src.buffer = out;
  src.connect(actx.destination);
  src.start(playAt);
  playAt += frames / rate;
}

function decodeNibble(s, n) {
  const step = STEPS[s.index];
  let vp = step >> 3;
  if (n & 4) vp += step;
  if (n & 2) vp += step >> 1;
  if (n & 1) vp += step >> 2;
  s.pred = Math.max(-32768, Math.min(32767, n & 8 ? s.pred - vp : s.pred + vp));
  s.index = Math.max(0, Math.min(88, s.index + INDEX_ADJ[n]));
  return s.pred;
}

// --- Start ----------------------------------------------------------------------------

if (CFG.solo) $("#tabs").classList.add("hidden");
T.event.listen("viewer-focus", (ev) => {
  if (CFG.solo) return;
  activeId = ev.payload;
  refreshSessions();
});
window.addEventListener("beforeunload", detach);
renderKeys();
renderAudioBtn();
refreshSessions();
setInterval(refreshSessions, 1000);
ime.focus();
