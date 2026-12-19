"use strict";

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const $ = (s) => document.querySelector(s);

const ICON_EYE = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>';
const ICON_EYE_OFF = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M17.9 17.9A10.7 10.7 0 0 1 12 19c-6.4 0-10-7-10-7a18.5 18.5 0 0 1 4.1-5.1M9.9 5.2A9.7 9.7 0 0 1 12 5c6.4 0 10 7 10 7a18.6 18.6 0 0 1-2.2 3.2M14.1 14.2a3 3 0 0 1-4.2-4.2"/><path d="M2 2l20 20"/></svg>';

let st = null;
let showPw = false;
let busy = false;

const CONN = {
  online: ["Online", "online"],
  connecting: ["Verbinde …", ""],
  offline: ["Offline", "offline"],
  rejected: ["Abgelehnt", "rejected"],
  not_enrolled: ["Nicht registriert", ""],
};

function fmtId(id) {
  if (id == null) return "–";
  return String(id).padStart(9, "0").replace(/(\d{3})(\d{3})(\d{3})/, "$1 $2 $3");
}

function error(msg) {
  $("#error").textContent = msg || "";
}

function toast(text) {
  const t = document.createElement("div");
  t.className = "toast";
  t.textContent = text;
  document.body.appendChild(t);
  setTimeout(() => t.remove(), 1600);
}

async function copy(text, what) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = document.createElement("textarea");
    ta.value = text;
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
  }
  toast(`${what} kopiert`);
}

let render = function () {
  const noService = st === null;
  $("#no-service").classList.toggle("hidden", !noService);
  if (noService) {
    $("#conn").textContent = "Dienst aus";
    $("#conn").className = "pill offline";
    return;
  }

  const [label, cls] = CONN[st.connection] || ["?", ""];
  $("#conn").textContent = label;
  $("#conn").className = "pill " + cls;
  $("#conn").title = st.last_error || "";

  $("#enroll-card").classList.toggle("hidden", st.connection !== "not_enrolled");
  $("#device-id").textContent = fmtId(st.device_id);
  $("#device-id").title = st.id_is_local ? "Lokale ID – nur im LAN erreichbar, nicht am Server registriert" : "";
  $(".id-card .label").textContent = st.id_is_local ? "Deine ID (nur LAN)" : "Deine ID";
  $("#password").textContent = showPw ? st.password : "•".repeat(st.password.length);
  $("#toggle-pw").title = showPw ? "Verbergen" : "Anzeigen";
  $("#toggle-pw").setAttribute("aria-label", showPw ? "Passwort verbergen" : "Passwort anzeigen");
  if ($("#toggle-pw").dataset.state !== String(showPw)) {
    $("#toggle-pw").innerHTML = showPw ? ICON_EYE_OFF : ICON_EYE;
    $("#toggle-pw").dataset.state = String(showPw);
  }

  $("#lan-toggle").checked = st.lan_enabled;
  $("#lan-info").textContent = st.lan_enabled
    ? `Erreichbar unter ${st.lan_addresses.join(", ") || "–"} (Port ${st.lan_port})`
    : "Direkte Verbindungen im lokalen Netz";

  $("#fixed-info").textContent = st.fixed_password_set ? "Gesetzt – unbeaufsichtigter Zugriff möglich" : "Nicht gesetzt";
  $("#fixed-set").textContent = st.fixed_password_set ? "Ändern" : "Festlegen";
  $("#fixed-clear").classList.toggle("hidden", !st.fixed_password_set);
  $("#lock").textContent = st.privileged ? "🔒 Admin-Rechte nötig" : "";

  $("#server").textContent = st.server_url || "–";
  const kind = st.client_kind || st.build_kind;
  $("#footer").textContent = `Version ${st.version} · ${kind === "full" ? "Full" : "Host"}`;
};

let statusFailures = 0;
async function refresh() {
  try {
    st = await invoke("status");
    statusFailures = 0;
    if (!busy) error("");
  } catch (e) {
    // Einzelne Aussetzer (z. B. Dienst kurz beschäftigt) nicht als „offline“ zeigen
    statusFailures += 1;
    if (statusFailures < 3 && st) return;
    st = null;
    if (String(e) !== "service_unavailable") error(String(e));
  }
  render();
}

async function action(fn, btn, okText) {
  if (busy) return;
  busy = true;
  error("");
  if (btn) btn.disabled = true;
  try {
    st = await fn();
    if (okText) toast(okText);
  } catch (e) {
    if (String(e) !== "Abgebrochen") error(String(e));
  } finally {
    busy = false;
    if (btn) btn.disabled = false;
    render();
  }
}

// --- Ereignisse ---------------------------------------------------------------

$("#copy-id").onclick = () => st?.device_id && copy(fmtId(st.device_id), "ID");
$("#copy-pw").onclick = () => st && copy(st.password, "Passwort");
$("#toggle-pw").onclick = () => { showPw = !showPw; render(); };
$("#rotate").onclick = (e) => action(() => invoke("rotate_password"), e.target, "Neues Passwort erzeugt");

$("#lan-toggle").onchange = (e) => {
  const enabled = e.target.checked;
  action(() => invoke("set_lan", { enabled }), null, enabled ? "LAN-Modus an" : "LAN-Modus aus");
};

$("#fixed-set").onclick = () => {
  $("#fixed-form").classList.remove("hidden");
  $("#fixed-form [name=pw]").focus();
};
$("#fixed-cancel").onclick = () => { $("#fixed-form").reset(); $("#fixed-form").classList.add("hidden"); };
$("#fixed-form").onsubmit = (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  if (f.get("pw") !== f.get("pw2")) return error("Die Passwörter stimmen nicht überein");
  action(async () => {
    const r = await invoke("set_fixed_password", { password: f.get("pw") });
    e.target.reset();
    e.target.classList.add("hidden");
    return r;
  }, e.submitter, "Festes Passwort gespeichert");
};
let clearArmed = null;
$("#fixed-clear").onclick = (e) => {
  // Zweistufig bestätigen (ohne Browser-Dialog)
  if (!clearArmed) {
    e.target.textContent = "Wirklich entfernen?";
    clearArmed = setTimeout(() => { clearArmed = null; e.target.textContent = "Entfernen"; }, 4000);
    return;
  }
  clearTimeout(clearArmed);
  clearArmed = null;
  e.target.textContent = "Entfernen";
  action(() => invoke("clear_fixed_password"), e.target, "Festes Passwort entfernt");
};

$("#enroll-form").onsubmit = (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  action(() => invoke("enroll", { server: f.get("server"), token: f.get("token") }), e.submitter, "Registriert");
};

$("#autostart-toggle").onchange = async (e) => {
  try {
    e.target.checked = await invoke("set_autostart", { enabled: e.target.checked });
    toast(e.target.checked ? "Startet beim Anmelden" : "Autostart aus");
  } catch (err) { error(String(err)); }
};
invoke("get_autostart").then((on) => { $("#autostart-toggle").checked = on; }).catch(() => {});

// --- Sitzungen -----------------------------------------------------------------

let currentSession = null;   // ID der angezeigten Sitzung
let chatSince = 0;
const STATE_TEXT = {
  connecting: "Verbinde …",
  authenticating: "Anmeldung …",
  waiting_approval: "Wartet auf Zustimmung am anderen Gerät …",
  connected: "Verbunden",
  closed: "Beendet",
};
const METHOD_TEXT = { rotating: "rotierendes Passwort", fixed: "festes Passwort", approved: "zugelassen", password: "Passwort", request: "Anfrage", account: "Konto-Rechte" };

function visibleSessions() {
  return (st?.sessions || []).filter((s) => !dismissed.has(s.id)).sort((a, b) => a.started_at - b.started_at);
}

function pickSession() {
  const list = visibleSessions();
  return list.find((s) => s.id === currentSession) || list.filter((s) => s.state !== "closed").pop() || list.pop() || null;
}

function fmtDuration(sec) {
  sec = Math.max(0, Math.floor(sec));
  const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  return (h ? `${h}:` : "") + `${String(m).padStart(h ? 2 : 1, "0")}:${String(s).padStart(2, "0")}`;
}

/** Tabs für mehrere gleichzeitige Sitzungen – X beendet Sitzung und Tab */
function renderTabs() {
  const list = visibleSessions();
  const box = $("#session-tabs");
  box.classList.toggle("hidden", list.length < 2);
  box.innerHTML = "";
  for (const s of list) {
    const t = document.createElement("div");
    t.className = "tab" + (s.id === currentSession ? " active" : "");
    t.title = s.role === "viewer" ? "Du unterstützt" : "Wird unterstützt von";
    t.textContent = (s.role === "viewer" ? "→ " : "← ") + s.peer_name + (s.state === "closed" ? " (beendet)" : "");
    const x = document.createElement("button");
    x.className = "x";
    x.textContent = "×";
    x.title = s.state === "closed" ? "Tab schließen" : "Sitzung beenden und Tab schließen";
    x.onclick = (ev) => { ev.stopPropagation(); closeTab(s); };
    t.appendChild(x);
    t.onclick = () => { currentSession = s.id; chatSince = 0; $("#chat").innerHTML = ""; render(); pollSession(); };
    box.appendChild(t);
  }
}

async function closeTab(s) {
  if (s.state !== "closed") {
    try { await invoke("session_close", { sessionId: s.id }); } catch { /* egal */ }
  }
  dismissed.add(s.id);
  if (currentSession === s.id) { currentSession = null; chatSince = 0; $("#chat").innerHTML = ""; }
  render();
}

function renderSession(s) {
  const card = $("#session-card");
  if (!s) { card.classList.add("hidden"); return; }
  card.classList.remove("hidden");
  card.classList.toggle("connected", s.state === "connected");
  if (s.id !== currentSession) {
    currentSession = s.id;
    chatSince = 0;
    $("#chat").innerHTML = "";
  }
  $("#session-role").textContent = s.role === "viewer" ? "Du unterstützt" : "Wird unterstützt von";
  $("#session-peer").textContent = s.peer_name + (s.verified && s.role === "host" ? " ✓" : "") + (s.peer_id ? `  ·  ${fmtId(s.peer_id)}` : "");
  $("#session-timer").textContent = s.state === "connected" ? fmtDuration(Date.now() / 1000 - s.started_at) : "";
  const extra = [s.via ? s.via.toUpperCase() : "", s.method ? METHOD_TEXT[s.method] || s.method : ""].filter(Boolean).join(" · ");
  $("#session-state").textContent = s.state === "closed"
    ? `Beendet – ${s.reason || ""}`
    : `${STATE_TEXT[s.state] || s.state}${extra ? " · " + extra : ""}`;
  $("#chat-form").classList.toggle("hidden", s.state !== "connected");
  $("#session-close").textContent = s.state === "closed" ? "Schließen" : "Beenden";
  $("#session-screen").classList.toggle("hidden", !(s.role === "viewer" && s.state === "connected"));
}

$("#session-screen").onclick = () => {
  if (currentSession) invoke("viewer_open", { sessionId: currentSession }).catch((e) => error(String(e)));
};

// --- Systemberechtigungen (macOS) -------------------------------------------------
async function renderPermissions() {
  let p;
  try { p = await invoke("permissions"); } catch { return; }
  $("#perm-row").classList.toggle("hidden", !p.needed);
  if (!p.needed) return;
  for (const [key, ok] of [["screen", p.screen], ["input", p.input]]) {
    const label = $(`#perm-${key}`);
    label.classList.toggle("ok", ok);
    label.classList.toggle("missing", !ok);
    document.querySelector(`[data-perm=${key}]`).classList.toggle("hidden", ok);
  }
}
for (const b of document.querySelectorAll("[data-perm]")) {
  b.onclick = () => invoke("open_permission", { kind: b.dataset.perm });
}
renderPermissions();
setInterval(renderPermissions, 5000);

function addChat(lines) {
  const box = $("#chat");
  for (const l of lines) {
    const d = document.createElement("div");
    d.className = "msg" + (l.from_me ? " me" : "");
    d.textContent = l.text;
    const t = document.createElement("time");
    t.textContent = new Date(l.ts * 1000).toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit" });
    d.appendChild(t);
    box.appendChild(d);
    chatSince = Math.max(chatSince, l.seq);
  }
  if (lines.length) box.scrollTop = box.scrollHeight;
}

async function pollSession() {
  if (!currentSession) return;
  try {
    const r = await invoke("session_poll", { sessionId: currentSession, since: chatSince });
    if (r.session) renderSession(r.session);
    addChat(r.chat || []);
  } catch { /* Sitzung abgelaufen */ }
}

function renderPending() {
  const p = st && st.pending;
  $("#approval").classList.toggle("hidden", !p);
  if (!p) return;
  $("#approval-name").textContent = p.peer_name;
  $("#approval-verified").classList.toggle("hidden", !p.verified);
  $("#approval-id").textContent = p.peer_id ? `ID ${fmtId(p.peer_id)}` : "Direkt im lokalen Netz";
  $("#approval-left").textContent = `Wird in ${p.expires_in} s automatisch abgelehnt`;
  $("#approval-bar").style.width = `${Math.max(0, Math.min(100, (p.expires_in / 30) * 100))}%`;
  $("#approval").dataset.session = p.session_id;
}

async function answer(accept) {
  const id = $("#approval").dataset.session;
  if (!id) return;
  $("#approval").classList.add("hidden");
  try { st = await invoke("approve", { sessionId: id, accept }); }
  catch (e) { toast(`Antwort nicht übernommen: ${e}`); }
  render();
}
$("#approval-allow").onclick = () => answer(true);
$("#approval-deny").onclick = () => answer(false);

$("#connect-form").onsubmit = async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  const mode = e.submitter?.dataset.mode || "password";
  const password = mode === "request" ? null : (f.get("password") || null);
  if (mode === "password" && !password) return error("Bitte Passwort eingeben – oder „Anfrage senden“ wählen");
  error("");
  e.submitter.disabled = true;
  try {
    const r = await invoke("connect", { target: String(f.get("target")), password, direct: false });
    if (r.session) { currentSession = r.session.id; chatSince = 0; $("#chat").innerHTML = ""; renderSession(r.session); }
    touchBook(f.get("target"));
    e.target.reset();
  } catch (err) {
    error(String(err));
  } finally {
    e.submitter.disabled = false;
  }
};

$("#chat-form").onsubmit = async (e) => {
  e.preventDefault();
  const input = e.target.text;
  const text = input.value.trim();
  if (!text || !currentSession) return;
  input.value = "";
  try {
    await invoke("session_send", { sessionId: currentSession, text });
    pollSession();
  } catch (err) { error(String(err)); }
};

$("#session-close").onclick = () => {
  const s = st?.sessions?.find((x) => x.id === currentSession);
  if (s) closeTab(s);
};

const dismissed = new Set();

$("#support-name").onchange = async (e) => {
  try { st = await invoke("set_support_name", { name: e.target.value }); toast("Name gespeichert"); }
  catch (err) { error(String(err)); }
};

// --- Konto (Full-Client) ---------------------------------------------------------

let devices = [];
let deviceFilter = "";

$("#login-form").onsubmit = async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  error("");
  e.submitter.disabled = true;
  try {
    st = await invoke("login", { username: f.get("username"), password: f.get("password"), totp: f.get("totp") || null });
    e.target.reset();
    $("#login-totp").classList.add("hidden");
    toast("Angemeldet");
    loadDevices();
    loadBook();
    render();
  } catch (err) {
    if (String(err) === "totp_required") {
      $("#login-totp").classList.remove("hidden");
      $("#login-form [name=totp]").focus();
      error("Bitte 2FA-Code eingeben");
    } else error(String(err));
  } finally {
    e.submitter.disabled = false;
  }
};

$("#logout").onclick = async () => {
  try { st = await invoke("logout"); devices = []; book = []; bookLoaded = false; render(); } catch (err) { error(String(err)); }
};

$("#device-search").oninput = (e) => { deviceFilter = e.target.value.toLowerCase().replace(/\s/g, ""); renderDevices(); };

async function loadDevices() {
  if (!st?.account) return;
  try { devices = await invoke("list_devices"); renderDevices(); } catch { /* offline */ }
}

// --- Adressbuch & Favoriten ---------------------------------------------------------
let book = [];
let bookTab = localStorage.getItem("ll-book-tab") || "fav";
let bookLoaded = false;

for (const b of document.querySelectorAll("#book-tabs button")) {
  b.onclick = () => {
    bookTab = b.dataset.tab;
    try { localStorage.setItem("ll-book-tab", bookTab); } catch { /* egal */ }
    renderDevices();
  };
}

async function loadBook() {
  if (!st?.account) return;
  try { book = await invoke("address_book", { op: { op: "list" } }); bookLoaded = true; renderDevices(); } catch { /* offline */ }
}

async function bookOp(op, okText) {
  try {
    book = await invoke("address_book", { op });
    bookLoaded = true;
    if (okText) toast(okText);
    renderDevices();
    return true;
  } catch (err) { error(String(err)); return false; }
}

const bookEntry = (id) => book.find((e) => e.device_id === Number(id));

function toggleFavorite(id, name) {
  const e = bookEntry(id);
  if (e) return bookOp({ op: "save", device_id: e.device_id, label: e.label, note: e.note, favorite: !e.favorite }, e.favorite ? "Aus Favoriten entfernt" : "Zu Favoriten hinzugefügt");
  return bookOp({ op: "save", device_id: Number(id), label: name || "", note: "", favorite: true }, "Zu Favoriten hinzugefügt");
}

function openBookForm(entry, presetId) {
  const f = $("#book-form");
  f.classList.remove("hidden");
  $("#book-add").classList.add("hidden");
  $("#book-form-title").textContent = entry ? "Eintrag bearbeiten" : "Neuer Eintrag";
  f.device_id.value = entry ? fmtId(entry.device_id) : (presetId ? fmtId(presetId) : "");
  f.device_id.readOnly = !!entry;
  f.label.value = entry?.label || "";
  f.note.value = entry?.note || "";
  f.favorite.checked = entry ? entry.favorite : bookTab === "fav";
  $("#book-delete").classList.toggle("hidden", !entry);
  (entry ? f.label : f.device_id).focus();
}
function closeBookForm() {
  $("#book-form").classList.add("hidden");
  $("#book-add").classList.remove("hidden");
  $("#book-form").reset();
}
$("#book-add").onclick = () => openBookForm(null);
$("#book-cancel").onclick = closeBookForm;
$("#book-delete").onclick = async () => {
  const id = Number($("#book-form").device_id.value.replace(/\D/g, ""));
  if (await bookOp({ op: "delete", device_id: id }, "Eintrag gelöscht")) closeBookForm();
};
$("#book-form").onsubmit = async (e) => {
  e.preventDefault();
  const f = e.target;
  const id = f.device_id.value.replace(/\D/g, "");
  if (id.length !== 9) return error("Die ID hat 9 Ziffern");
  error("");
  const ok = await bookOp({ op: "save", device_id: Number(id), label: f.label.value, note: f.note.value, favorite: f.favorite.checked }, "Gespeichert");
  if (ok) closeBookForm();
};
$("#connect-save").onclick = () => {
  if (!st?.account) return error("Für das Adressbuch bitte zuerst mit deinem Konto anmelden");
  const id = $("#connect-form [name=target]").value.replace(/\D/g, "");
  if (bookTab === "all") bookTab = "book";
  renderDevices();
  openBookForm(bookEntry(id) || null, id.length === 9 ? id : "");
};

function rowFor({ id, title, sub, note, online, rights, favorite, entry, name }) {
  const row = document.createElement("div");
  row.className = "device " + (online ? "online" : "offline");
  row.innerHTML = '<button class="star" type="button"></button><span class="dot"></span><div class="meta"><div></div><div class="muted small-text"></div></div>';
  const star = row.querySelector(".star");
  star.textContent = favorite ? "★" : "☆";
  star.classList.toggle("on", !!favorite);
  star.title = favorite ? "Aus Favoriten entfernen" : "Zu Favoriten";
  star.onclick = () => toggleFavorite(id, name);
  row.querySelector(".meta div").textContent = title;
  row.querySelector(".meta .muted").textContent = sub;
  if (note) {
    const n = document.createElement("div");
    n.className = "muted small-text note";
    n.textContent = note;
    row.querySelector(".meta").appendChild(n);
  }
  if (entry !== undefined) {
    const ed = document.createElement("button");
    ed.className = "edit";
    ed.type = "button";
    ed.textContent = "✎";
    ed.title = entry ? "Bearbeiten" : "Ins Adressbuch";
    ed.onclick = () => openBookForm(entry, id);
    row.appendChild(ed);
  }
  if (online) {
    const direct = rights?.control;
    const b = document.createElement("button");
    b.className = direct ? "primary" : "ghost";
    b.textContent = direct ? "Verbinden" : "Anfrage";
    b.title = direct ? "Direkt über deine Konto-Rechte" : "Benutzer am Gerät muss zustimmen";
    b.onclick = () => startSession(String(id), null, !!direct);
    row.appendChild(b);
  } else {
    const b = document.createElement("button");
    b.className = "ghost";
    b.textContent = "ID";
    b.title = "ID ins Verbinden-Feld übernehmen (z. B. für LAN oder Passwort)";
    b.onclick = () => { $("#connect-form [name=target]").value = fmtId(id); $("#connect-form [name=password]").focus(); };
    row.appendChild(b);
  }
  return row;
}

function ago(ts) {
  if (!ts) return "";
  const d = Date.now() / 1000 - ts;
  if (d < 3600) return `vor ${Math.max(1, Math.round(d / 60))} min`;
  if (d < 86400) return `vor ${Math.round(d / 3600)} h`;
  return `vor ${Math.round(d / 86400)} Tagen`;
}

function renderDevices() {
  for (const b of document.querySelectorAll("#book-tabs button")) b.classList.toggle("active", b.dataset.tab === bookTab);
  const box = $("#device-list");
  const match = (txt) => !deviceFilter || txt.toLowerCase().replace(/\s/g, "").includes(deviceFilter);
  box.innerHTML = "";
  let rows = [];
  if (bookTab === "all") {
    rows = devices
      .filter((d) => match(`${d.name}${d.group || ""}${d.device_id}`))
      .map((d) => {
        const e = bookEntry(d.device_id);
        return rowFor({
          id: d.device_id, name: d.name, title: e?.label || d.name,
          sub: `${fmtId(d.device_id)}${d.group ? " · " + d.group : ""}`,
          online: d.online, rights: d.rights, favorite: e?.favorite, entry: e || null,
        });
      });
    if (!rows.length) box.innerHTML = '<p class="muted small-text">Keine Geräte freigegeben</p>';
  } else {
    rows = book
      .filter((e) => bookTab === "book" || e.favorite)
      .filter((e) => match(`${e.label}${e.device_name || ""}${e.note}${e.device_id}`))
      .map((e) => rowFor({
        id: e.device_id, name: e.device_name, title: e.label || e.device_name || fmtId(e.device_id),
        sub: [fmtId(e.device_id), e.label && e.device_name ? e.device_name : "", e.device_name ? "" : "unbekannt", ago(e.last_used)].filter(Boolean).join(" · "),
        note: e.note, online: e.online, rights: e.rights, favorite: e.favorite, entry: e,
      }));
    if (!rows.length) {
      box.innerHTML = bookTab === "fav"
        ? '<p class="muted small-text">Noch keine Favoriten – tippe bei einem Gerät auf ☆.</p>'
        : '<p class="muted small-text">Das Adressbuch ist leer.</p>';
    }
  }
  for (const r of rows) box.appendChild(r);
  $("#book-add").classList.toggle("hidden", bookTab === "all" || !$("#book-form").classList.contains("hidden"));
}

async function startSession(target, password, direct) {
  error("");
  try {
    const r = await invoke("connect", { target, password, direct });
    if (r.session) { currentSession = r.session.id; chatSince = 0; $("#chat").innerHTML = ""; renderSession(r.session); }
    touchBook(target);
  } catch (err) { error(String(err)); }
}

function touchBook(target) {
  const id = Number(String(target).replace(/\D/g, ""));
  if (st?.account && bookEntry(id)) bookOp({ op: "touch", device_id: id });
}

setInterval(() => { loadDevices(); loadBook(); }, 10000);

const baseRender = render;
render = function () {
  baseRender();
  if (!st) return;
  const isFull = (st.client_kind || st.build_kind) === "full" || st.build_kind === "full";
  $("#connect-card").classList.toggle("hidden", !isFull);
  $("#account-card").classList.toggle("hidden", !isFull);
  $("#account-out").classList.toggle("hidden", !!st.account);
  $("#account-in").classList.toggle("hidden", !st.account);
  if (st.account) {
    $("#account-name").textContent = st.account.display_name || st.account.username;
    $("#account-role").textContent = `${st.account.username} · ${({ admin: "Admin", technician: "Techniker", viewer: "Nur ansehen" })[st.account.role] || st.account.role}`;
    if (!devices.length) loadDevices();
    if (!bookLoaded) loadBook();
  }
  autoDismissClosed();
  renderTabs();
  const lockToggle = $("#lock-toggle");
  if (!lockToggle.dataset.busy) lockToggle.checked = !!st.lock_after_session;
  const nameInput = $("#support-name");
  if (document.activeElement !== nameInput) nameInput.value = st.support_name || "";
  renderSession(pickSession());
  renderPending();
};

refresh();
setInterval(refresh, 1000);
setInterval(pollSession, 1000);


// --- Einstellungen (Zahnrad) ----------------------------------------------------------
function setSettings(open) {
  document.body.classList.toggle("settings-open", open);
  if (!open) { $("#server-form").classList.add("hidden"); $("#server-form").reset(); }
}
$("#gear").onclick = () => setSettings(!document.body.classList.contains("settings-open"));
$("#settings-back").onclick = () => setSettings(false);
document.addEventListener("keydown", (e) => { if (e.key === "Escape") setSettings(false); });

$("#server-change").onclick = () => {
  $("#server-form").classList.remove("hidden");
  $("#server-form [name=server]").focus();
};
$("#server-cancel").onclick = () => { $("#server-form").reset(); $("#server-form").classList.add("hidden"); };
$("#server-form").onsubmit = async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  error("");
  e.submitter.disabled = true;
  try {
    st = await invoke("change_server", { server: String(f.get("server")).trim(), token: String(f.get("token")).trim() });
    e.target.reset();
    e.target.classList.add("hidden");
    devices = []; book = []; bookLoaded = false;
    toast("Server gewechselt – neue ID wird angezeigt");
    render();
  } catch (err) { error(String(err)); }
  finally { e.submitter.disabled = false; }
};

// --- Passwort im Klartext anzeigen (Auge) ---------------------------------------------
for (const b of document.querySelectorAll(".pw-field .eye")) {
  b.onclick = (e) => {
    e.preventDefault();
    const input = b.parentElement.querySelector("input");
    const show = input.type === "password";
    input.type = show ? "text" : "password";
    b.classList.toggle("on", show);
    b.title = show ? "Passwort verbergen" : "Passwort anzeigen";
    input.focus();
  };
}
// Nach Absenden wieder verbergen
for (const f of document.querySelectorAll("form")) {
  f.addEventListener("reset", () => {
    for (const i of f.querySelectorAll(".pw-field input")) i.type = "password";
    for (const b of f.querySelectorAll(".pw-field .eye")) b.classList.remove("on");
  });
}


// --- Beendete Sitzungen (Chatfenster) nach kurzer Zeit automatisch schließen ----------
const closedSeen = new Map();
function autoDismissClosed() {
  const now = Date.now();
  for (const sess of st?.sessions || []) {
    if (sess.state !== "closed" || dismissed.has(sess.id)) continue;
    if (!closedSeen.has(sess.id)) {
      closedSeen.set(sess.id, now);
      toast(`Sitzung mit ${sess.peer_name || "Gerät"} beendet${sess.reason ? " – " + sess.reason : ""}`);
    } else if (now - closedSeen.get(sess.id) > 2500) {
      dismissed.add(sess.id);
      if (currentSession === sess.id) { currentSession = null; chatSince = 0; $("#chat").innerHTML = ""; }
    }
  }
}

$("#lock-toggle").onchange = async (e) => {
  const t = e.target;
  t.dataset.busy = "1";
  try {
    st = await invoke("set_lock_after", { enabled: t.checked });
    toast(t.checked ? "Sperrt nach Fernwartung" : "Sperren nach Fernwartung aus");
  } catch (err) { error(String(err)); t.checked = !t.checked; }
  finally { delete t.dataset.busy; render(); }
};
