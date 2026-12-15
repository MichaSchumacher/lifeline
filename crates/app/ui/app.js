"use strict";

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const $ = (s) => document.querySelector(s);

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

function render() {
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
}

async function refresh() {
  try {
    st = await invoke("status");
    if (!busy) error("");
  } catch (e) {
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

refresh();
setInterval(refresh, 2000);
