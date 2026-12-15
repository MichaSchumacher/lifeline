"use strict";

// ---------------------------------------------------------------------------
// Hilfsfunktionen
// ---------------------------------------------------------------------------

const $ = (sel, root = document) => root.querySelector(sel);
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) =>
  ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

async function api(method, path, body) {
  const res = await fetch("/api" + path, {
    method,
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
    credentials: "same-origin",
  });
  const data = await res.json().catch(() => ({}));
  if (res.status === 401 && path !== "/auth/login") { showLogin(); throw new Error("Nicht angemeldet"); }
  if (!res.ok) throw new Error(data.error || `Fehler ${res.status}`);
  return data;
}

const fmtId = (n) => String(n).padStart(9, "0").replace(/(\d{3})(\d{3})(\d{3})/, "$1 $2 $3");
const fmtDate = (s) => (s ? new Date(s).toLocaleString("de-DE") : "–");

function ago(s) {
  if (!s) return "nie";
  const sec = Math.round((Date.now() - new Date(s)) / 1000);
  if (sec < 60) return "gerade eben";
  if (sec < 3600) return `vor ${Math.round(sec / 60)} Min.`;
  if (sec < 86400) return `vor ${Math.round(sec / 3600)} Std.`;
  return `vor ${Math.round(sec / 86400)} Tagen`;
}

const ICON_CLIPBOARD = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/></svg>';
const ICON_CHECK = '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // Fallback (z. B. http ohne sicheren Kontext)
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
  }
}

/** Kasten mit Text und Kopier-Button */
function copyBox(text) {
  return `<div class="copy-box"><div class="secret mono">${esc(text)}</div>
    <button type="button" class="copy-btn" data-copy="${esc(text)}" title="Kopieren" aria-label="Kopieren">${ICON_CLIPBOARD}</button></div>`;
}

function wireCopyButtons(root) {
  for (const b of root.querySelectorAll("[data-copy]")) {
    b.onclick = async () => {
      await copyText(b.dataset.copy);
      b.innerHTML = ICON_CHECK;
      b.classList.add("copied");
      setTimeout(() => { b.innerHTML = ICON_CLIPBOARD; b.classList.remove("copied"); }, 1500);
    };
  }
}

function dialog(html, onSubmit) {
  const bd = $("#dialog-backdrop");
  const dlg = $("#dialog");
  dlg.innerHTML = `<form>${html}<p class="error" id="dlg-error"></p>
    <div class="buttons"><button type="button" class="ghost" data-close>Abbrechen</button>
    ${onSubmit ? '<button type="submit">Speichern</button>' : ""}</div></form>`;
  bd.classList.remove("hidden");
  const close = () => bd.classList.add("hidden");
  $("[data-close]", dlg).onclick = close;
  $("form", dlg).onsubmit = async (e) => {
    e.preventDefault();
    if (!onSubmit) return close();
    try {
      const keep = await onSubmit(new FormData(e.target), dlg);
      if (!keep) close();
      render();
    } catch (err) {
      $("#dlg-error").textContent = err.message;
    }
  };
  const first = $("input,select", dlg);
  if (first) first.focus();
}

function info(html) {
  dialog(html, null);
  $("#dialog [data-close]").textContent = "Schließen";
}

// ---------------------------------------------------------------------------
// Anmeldung
// ---------------------------------------------------------------------------

let me = null;

function showLogin() {
  me = null;
  $("#app").classList.add("hidden");
  $("#login").classList.remove("hidden");
}

$("#login-form").onsubmit = async (e) => {
  e.preventDefault();
  const f = new FormData(e.target);
  $("#login-error").textContent = "";
  try {
    me = await api("POST", "/auth/login", {
      username: f.get("username"), password: f.get("password"), totp: f.get("totp") || null,
    });
    e.target.reset();
    $("#totp-row").classList.add("hidden");
    start();
  } catch (err) {
    if (err.message === "totp_required") {
      $("#totp-row").classList.remove("hidden");
      $("#login-form [name=totp]").focus();
      $("#login-error").textContent = "Bitte 2FA-Code eingeben";
    } else {
      $("#login-error").textContent = err.message;
    }
  }
};

$("#logout").onclick = async () => { await api("POST", "/auth/logout").catch(() => {}); showLogin(); };

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

const views = {
  devices: { title: "Geräte", render: renderDevices },
  enroll: { title: "Registrierung", render: renderTokens, admin: true },
  users: { title: "Benutzer", render: renderUsers, admin: true },
  groups: { title: "Gruppen & Rechte", render: renderGroups, admin: true },
  audit: { title: "Aktivitäten", render: renderAudit, admin: true },
  account: { title: "Konto", render: renderAccount },
};

let current = "devices";

function start() {
  $("#login").classList.add("hidden");
  $("#app").classList.remove("hidden");
  $("#whoami").textContent = `${me.display_name || me.username} · ${roleName(me.role)}`;
  const nav = $("#nav");
  nav.innerHTML = "";
  for (const [key, v] of Object.entries(views)) {
    if (v.admin && me.role !== "admin") continue;
    const a = document.createElement("a");
    a.href = "#" + key;
    a.textContent = v.title;
    nav.appendChild(a);
  }
  current = location.hash.slice(1) in views ? location.hash.slice(1) : "devices";
  render();
}

window.addEventListener("hashchange", () => {
  if (!me) return;
  const key = location.hash.slice(1);
  if (key in views) { current = key; render(); }
});

async function render() {
  for (const a of document.querySelectorAll("#nav a")) a.classList.toggle("active", a.hash === "#" + current);
  const view = $("#view");
  try {
    await views[current].render(view);
  } catch (err) {
    view.innerHTML = `<p class="error">${esc(err.message)}</p>`;
  }
}

const roleName = (r) => ({ admin: "Admin", technician: "Techniker", viewer: "Nur ansehen" }[r] || r);

// ---------------------------------------------------------------------------
// Geräte
// ---------------------------------------------------------------------------

let deviceFilter = "";

async function renderDevices(view) {
  const [devices, groups] = await Promise.all([api("GET", "/devices"), api("GET", "/device-groups")]);
  const admin = me.role === "admin";
  const f = deviceFilter.toLowerCase().replace(/\s/g, "");
  const list = devices.filter((d) => !f ||
    [d.name, d.hostname, d.group_name, d.os, String(d.device_id)].join(" ").toLowerCase().replace(/\s/g, "").includes(f));

  view.innerHTML = `
    <div class="toolbar">
      <input id="dev-search" placeholder="Suchen (Name, ID, Gruppe …)" value="${esc(deviceFilter)}">
      <span class="muted">${devices.filter((d) => d.online).length} von ${devices.length} online</span>
    </div>
    <table>
      <thead><tr><th>Gerät</th><th>ID</th><th>Typ</th><th>Gruppe</th><th>System</th><th>Netz</th><th>Zuletzt</th><th></th></tr></thead>
      <tbody>${list.map((d) => `
        <tr>
          <td><span class="dot ${d.online ? "on" : ""}"></span><strong>${esc(d.name || d.hostname || "Unbenannt")}</strong>
            ${d.name ? `<div class="muted">${esc(d.hostname)}</div>` : ""}</td>
          <td class="mono">${fmtId(d.device_id)}</td>
          <td><span class="badge ${d.client_kind}">${d.client_kind === "full" ? "Full" : "Host"}</span>
            ${d.build_kind && d.build_kind !== d.client_kind ? '<div class="muted">Update ausstehend</div>' : ""}</td>
          <td>${esc(d.group_name || "–")}</td>
          <td>${esc(d.os)} ${esc(d.os_version)}<div class="muted">${esc(d.arch)} · Agent ${esc(d.agent_version)}</div></td>
          <td>WAN ${esc(d.last_ip || "–")}
            ${d.lan_enabled ? `<div class="muted">LAN ${esc(d.lan_addresses.join(", "))}:${esc(d.lan_port)}</div>` : '<div class="muted">LAN aus</div>'}</td>
          <td>${d.online ? "online" : ago(d.last_seen)}</td>
          <td class="actions">${admin ? `<button class="small ghost" data-edit="${d.id}">Bearbeiten</button>` : ""}</td>
        </tr>`).join("") || '<tr><td colspan="8" class="muted">Keine Geräte</td></tr>'}
      </tbody>
    </table>`;

  const search = $("#dev-search");
  search.oninput = () => { deviceFilter = search.value; renderDevices(view).then(() => {
    const s = $("#dev-search"); s.focus(); s.setSelectionRange(s.value.length, s.value.length); }); };

  for (const btn of view.querySelectorAll("[data-edit]")) {
    const d = devices.find((x) => x.id === btn.dataset.edit);
    btn.onclick = () => dialog(`
      <h2>${esc(d.name || d.hostname)} <span class="muted mono">${fmtId(d.device_id)}</span></h2>
      <label>Anzeigename<input name="name" value="${esc(d.name || "")}" placeholder="${esc(d.hostname)}"></label>
      <label>Gerätegruppe<select name="group">
        <option value="">– keine –</option>
        ${groups.map((g) => `<option value="${g.id}" ${g.id === d.device_group_id ? "selected" : ""}>${esc(g.name)}</option>`).join("")}
      </select></label>
      <label>Typ<select name="kind">
        <option value="host" ${d.client_kind === "host" ? "selected" : ""}>Host – kann nur ferngewartet werden</option>
        <option value="full" ${d.client_kind === "full" ? "selected" : ""}>Full – kann auch Support geben</option>
      </select></label>
      <p class="muted">Registriert ${fmtDate(d.created_at)}</p>
      <button type="button" class="danger" id="dev-delete">Gerät entfernen</button>`,
      async (fd) => {
        const group = fd.get("group");
        await api("PUT", `/devices/${d.id}`, {
          name: fd.get("name"), device_group_id: group || null, clear_group: !group, client_kind: fd.get("kind"),
        });
      });
    setTimeout(() => {
      const del = $("#dev-delete");
      if (del) del.onclick = async () => {
        if (!confirm("Gerät wirklich entfernen? Der Agent wird getrennt und muss neu registriert werden.")) return;
        await api("DELETE", `/devices/${d.id}`);
        $("#dialog-backdrop").classList.add("hidden");
        render();
      };
    });
  }
}

// ---------------------------------------------------------------------------
// Registrierungs-Tokens
// ---------------------------------------------------------------------------

async function renderTokens(view) {
  const [tokens, groups] = await Promise.all([api("GET", "/enrollment-tokens"), api("GET", "/device-groups")]);
  view.innerHTML = `
    <div class="toolbar"><h2 style="margin:0">Registrierungs-Tokens</h2><span class="spacer"></span>
      <button id="tok-new">Neuer Token</button></div>
    <p class="muted">Ein Token legt fest, in welche Gruppe ein neues Gerät kommt und ob es Host oder Full wird.</p>
    <table>
      <thead><tr><th>Bezeichnung</th><th>Typ</th><th>Gruppe</th><th>Verwendet</th><th>Gültig bis</th><th></th></tr></thead>
      <tbody>${tokens.map((t) => `
        <tr><td>${esc(t.label || "–")}</td>
          <td><span class="badge ${t.client_kind}">${t.client_kind === "full" ? "Full" : "Host"}</span></td>
          <td>${esc(t.group_name || "–")}</td>
          <td>${t.uses}${t.max_uses ? " / " + t.max_uses : ""}</td>
          <td>${t.expires_at ? fmtDate(t.expires_at) : "unbegrenzt"}</td>
          <td class="actions"><button class="small danger" data-del="${t.id}">Löschen</button></td></tr>`).join("")
        || '<tr><td colspan="6" class="muted">Noch keine Tokens</td></tr>'}
      </tbody>
    </table>`;

  for (const b of view.querySelectorAll("[data-del]")) {
    b.onclick = async () => { if (confirm("Token löschen?")) { await api("DELETE", `/enrollment-tokens/${b.dataset.del}`); render(); } };
  }

  $("#tok-new").onclick = () => dialog(`
    <h2>Neuer Registrierungs-Token</h2>
    <label>Bezeichnung<input name="label" placeholder="z. B. Rechner Johanneskirche"></label>
    <label>Typ<select name="kind"><option value="host">Host – kann nur ferngewartet werden</option>
      <option value="full">Full – kann auch Support geben</option></select></label>
    <label>Gerätegruppe<select name="group"><option value="">– keine –</option>
      ${groups.map((g) => `<option value="${g.id}">${esc(g.name)}</option>`).join("")}</select></label>
    <div class="grid2">
      <label>Gültig (Stunden, leer = unbegrenzt)<input name="hours" type="number" min="1" value="24"></label>
      <label>Max. Geräte (leer = unbegrenzt)<input name="uses" type="number" min="1" value="1"></label>
    </div>`,
    async (fd, dlg) => {
      const res = await api("POST", "/enrollment-tokens", {
        label: fd.get("label"), client_kind: fd.get("kind"), device_group_id: fd.get("group") || null,
        expires_in_hours: Number(fd.get("hours")) || null, max_uses: Number(fd.get("uses")) || null,
      });
      dlg.innerHTML = `<h2>Token erstellt</h2>
        <p>Der Token wird nur jetzt angezeigt:</p>
        ${copyBox(res.token)}
        <p>Auf dem Gerät ausführen:</p>
        ${copyBox(`sudo lifeline enroll --server ${res.server_url} --token ${res.token}`)}
        <p class="muted">Oder in der Lifeline-App unter „Mit Server verbinden“ Server und Token eintragen.</p>
        <div class="buttons"><button type="button" data-close>Fertig</button></div>`;
      wireCopyButtons(dlg);
      $("[data-close]", dlg).onclick = () => { $("#dialog-backdrop").classList.add("hidden"); render(); };
      return true;
    });
}

// ---------------------------------------------------------------------------
// Benutzer
// ---------------------------------------------------------------------------

async function renderUsers(view) {
  const users = await api("GET", "/users");
  view.innerHTML = `
    <div class="toolbar"><h2 style="margin:0">Benutzer</h2><span class="spacer"></span><button id="user-new">Neuer Benutzer</button></div>
    <table>
      <thead><tr><th>Benutzer</th><th>Rolle</th><th>2FA</th><th>Status</th><th></th></tr></thead>
      <tbody>${users.map((u) => `
        <tr><td><strong>${esc(u.display_name || u.username)}</strong><div class="muted">${esc(u.username)}</div></td>
          <td>${roleName(u.role)}</td><td>${u.totp_enabled ? "aktiv" : "–"}</td>
          <td>${u.disabled ? "gesperrt" : "aktiv"}</td>
          <td class="actions"><button class="small ghost" data-edit="${u.id}">Bearbeiten</button></td></tr>`).join("")}
      </tbody>
    </table>`;

  const roleSelect = (sel) => `<select name="role">${["admin", "technician", "viewer"]
    .map((r) => `<option value="${r}" ${r === sel ? "selected" : ""}>${roleName(r)}</option>`).join("")}</select>`;

  $("#user-new").onclick = () => dialog(`
    <h2>Neuer Benutzer</h2>
    <label>Benutzername<input name="username" required></label>
    <label>Anzeigename<input name="display_name"></label>
    <label>Passwort (min. 10 Zeichen)<input name="password" type="password" required minlength="10"></label>
    <label>Rolle${roleSelect("technician")}</label>`,
    (fd) => api("POST", "/users", {
      username: fd.get("username"), display_name: fd.get("display_name"), password: fd.get("password"), role: fd.get("role"),
    }));

  for (const b of view.querySelectorAll("[data-edit]")) {
    const u = users.find((x) => x.id === b.dataset.edit);
    b.onclick = () => {
      dialog(`
        <h2>${esc(u.username)}</h2>
        <label>Anzeigename<input name="display_name" value="${esc(u.display_name)}"></label>
        <label>Rolle${roleSelect(u.role)}</label>
        <label>Neues Passwort (leer = unverändert)<input name="password" type="password" minlength="10"></label>
        <div class="check-list">
          <label><input type="checkbox" name="disabled" ${u.disabled ? "checked" : ""}>Gesperrt</label>
          ${u.totp_enabled ? '<label><input type="checkbox" name="reset_totp">2FA zurücksetzen</label>' : ""}
        </div>
        <button type="button" class="danger" id="user-delete">Benutzer löschen</button>`,
        (fd) => api("PUT", `/users/${u.id}`, {
          display_name: fd.get("display_name"), role: fd.get("role"), disabled: fd.get("disabled") === "on",
          password: fd.get("password") || null, reset_totp: fd.get("reset_totp") === "on",
        }));
      $("#user-delete").onclick = async () => {
        if (!confirm(`Benutzer ${u.username} wirklich löschen?`)) return;
        try { await api("DELETE", `/users/${u.id}`); $("#dialog-backdrop").classList.add("hidden"); render(); }
        catch (err) { $("#dlg-error").textContent = err.message; }
      };
    };
  }
}

// ---------------------------------------------------------------------------
// Gruppen & Rechte
// ---------------------------------------------------------------------------

async function renderGroups(view) {
  const [ugroups, dgroups, perms, users] = await Promise.all([
    api("GET", "/user-groups"), api("GET", "/device-groups"), api("GET", "/permissions"), api("GET", "/users"),
  ]);
  const permOf = (ug, dg) => perms.find((p) => p.user_group_id === ug && p.device_group_id === dg);
  const permText = (p) => !p ? "–" : [p.can_view && "Sehen", p.can_control && "Steuern",
    p.can_terminal && "Terminal", p.can_files && "Dateien"].filter(Boolean).join(", ");

  view.innerHTML = `
    <div class="grid2">
      <div>
        <div class="toolbar"><h2 style="margin:0">Benutzergruppen</h2><span class="spacer"></span><button id="ug-new" class="small">Neu</button></div>
        <table><tbody>${ugroups.map((g) => `
          <tr><td><strong>${esc(g.name)}</strong><div class="muted">${g.member_ids.length} Mitglieder</div></td>
            <td class="actions"><button class="small ghost" data-members="${g.id}">Mitglieder</button>
            <button class="small danger" data-del-ug="${g.id}">Löschen</button></td></tr>`).join("")
          || '<tr><td class="muted">Noch keine</td></tr>'}</tbody></table>
      </div>
      <div>
        <div class="toolbar"><h2 style="margin:0">Gerätegruppen</h2><span class="spacer"></span><button id="dg-new" class="small">Neu</button></div>
        <table><tbody>${dgroups.map((g) => `
          <tr><td><strong>${esc(g.name)}</strong><div class="muted">${g.device_count} Geräte ${g.description ? "· " + esc(g.description) : ""}</div></td>
            <td class="actions"><button class="small danger" data-del-dg="${g.id}">Löschen</button></td></tr>`).join("")
          || '<tr><td class="muted">Noch keine</td></tr>'}</tbody></table>
      </div>
    </div>
    <h2 style="margin-top:24px">Rechte</h2>
    <p class="muted">Klick auf eine Zelle, um festzulegen, was eine Benutzergruppe auf einer Gerätegruppe darf. Admins dürfen immer alles.</p>
    ${ugroups.length && dgroups.length ? `<table>
      <thead><tr><th></th>${dgroups.map((d) => `<th>${esc(d.name)}</th>`).join("")}</tr></thead>
      <tbody>${ugroups.map((u) => `<tr><th>${esc(u.name)}</th>${dgroups.map((d) =>
        `<td><a href="#" data-perm="${u.id}|${d.id}">${permText(permOf(u.id, d.id))}</a></td>`).join("")}</tr>`).join("")}
      </tbody></table>` : '<p class="muted">Lege zuerst Benutzer- und Gerätegruppen an.</p>'}`;

  const nameDialog = (title, path, withDesc) => dialog(`<h2>${title}</h2>
    <label>Name<input name="name" required></label>${withDesc ? '<label>Beschreibung<input name="description"></label>' : ""}`,
    (fd) => api("POST", path, { name: fd.get("name"), description: fd.get("description") }));
  $("#ug-new").onclick = () => nameDialog("Neue Benutzergruppe", "/user-groups", false);
  $("#dg-new").onclick = () => nameDialog("Neue Gerätegruppe", "/device-groups", true);

  for (const b of view.querySelectorAll("[data-del-ug]")) b.onclick = async () => {
    if (confirm("Benutzergruppe löschen?")) { await api("DELETE", `/user-groups/${b.dataset.delUg}`); render(); } };
  for (const b of view.querySelectorAll("[data-del-dg]")) b.onclick = async () => {
    if (confirm("Gerätegruppe löschen? Die Geräte bleiben erhalten, sind dann aber keiner Gruppe zugeordnet.")) {
      await api("DELETE", `/device-groups/${b.dataset.delDg}`); render(); } };

  for (const b of view.querySelectorAll("[data-members]")) {
    const g = ugroups.find((x) => x.id === b.dataset.members);
    b.onclick = () => dialog(`<h2>Mitglieder: ${esc(g.name)}</h2><div class="check-list">
      ${users.map((u) => `<label><input type="checkbox" name="u" value="${u.id}" ${g.member_ids.includes(u.id) ? "checked" : ""}>
        ${esc(u.display_name || u.username)} <span class="muted">&nbsp;${roleName(u.role)}</span></label>`).join("")}</div>`,
      (fd) => api("PUT", `/user-groups/${g.id}/members`, { user_ids: fd.getAll("u") }));
  }

  for (const a of view.querySelectorAll("[data-perm]")) {
    a.onclick = (e) => {
      e.preventDefault();
      const [ug, dg] = a.dataset.perm.split("|");
      const p = permOf(ug, dg) || {};
      const box = (k, label) => `<label><input type="checkbox" name="${k}" ${p[k] ? "checked" : ""}>${label}</label>`;
      dialog(`<h2>${esc(ugroups.find((x) => x.id === ug).name)} → ${esc(dgroups.find((x) => x.id === dg).name)}</h2>
        <div class="check-list">${box("can_view", "Geräte sehen")}${box("can_control", "Fernsteuern")}
        ${box("can_terminal", "Terminal")}${box("can_files", "Dateien übertragen")}</div>
        ${permOf(ug, dg) ? '<button type="button" class="danger" id="perm-del">Rechte entfernen</button>' : ""}`,
        (fd) => api("PUT", "/permissions", {
          user_group_id: ug, device_group_id: dg,
          can_view: fd.get("can_view") === "on", can_control: fd.get("can_control") === "on",
          can_terminal: fd.get("can_terminal") === "on", can_files: fd.get("can_files") === "on",
        }));
      const del = $("#perm-del");
      if (del) del.onclick = async () => {
        await api("DELETE", `/permissions/${ug}/${dg}`); $("#dialog-backdrop").classList.add("hidden"); render(); };
    };
  }
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

const KIND = (k) => (k === "full" ? "Full" : k === "host" ? "Host" : k || "");

// Jede Aktion als verständlicher Satz – keine IDs, keine Rohdaten.
const AUDIT = {
  login: { cat: "login", text: () => "hat sich angemeldet" },
  login_failed: { cat: "login", warn: true, text: () => "Anmeldung fehlgeschlagen (falsches Passwort)" },
  login_failed_totp: { cat: "login", warn: true, text: () => "Anmeldung fehlgeschlagen (falscher 2FA-Code)" },
  password_changed: { cat: "login", text: () => "hat das eigene Passwort geändert" },
  totp_enabled: { cat: "login", text: () => "hat 2FA aktiviert" },
  totp_disabled: { cat: "login", warn: true, text: () => "hat 2FA deaktiviert" },
  user_created: { cat: "users", text: (d) => `hat Benutzer „${d.username}“ angelegt (${roleName(d.role)})` },
  user_updated: { cat: "users", text: (d) => {
    const parts = [];
    if (d.role) parts.push(`Rolle: ${roleName(d.role)}`);
    if (d.disabled === true) parts.push("gesperrt");
    if (d.disabled === false) parts.push("aktiv");
    if (d.password_reset) parts.push("Passwort zurückgesetzt");
    if (d.totp_reset) parts.push("2FA zurückgesetzt");
    return `hat Benutzer „${d.username || "?"}“ geändert${parts.length ? " – " + parts.join(", ") : ""}`;
  } },
  user_deleted: { cat: "users", warn: true, text: (d) => `hat Benutzer „${d.username || "?"}“ gelöscht` },
  user_group_created: { cat: "users", text: (d) => `hat Benutzergruppe „${d.name}“ angelegt` },
  user_group_deleted: { cat: "users", text: (d) => `hat Benutzergruppe „${d.name || "?"}“ gelöscht` },
  user_group_members_set: { cat: "users", text: (d) => Array.isArray(d.members)
    ? `hat die Mitglieder von „${d.group}“ festgelegt: ${d.members.filter((m) => typeof m === "string" && !/^[0-9a-f-]{36}$/.test(m)).join(", ") || "keine"}`
    : "hat Gruppenmitglieder geändert" },
  device_group_created: { cat: "devices", text: (d) => `hat Gerätegruppe „${d.name}“ angelegt` },
  device_group_deleted: { cat: "devices", text: (d) => `hat Gerätegruppe „${d.name || "?"}“ gelöscht` },
  permission_set: { cat: "users", text: (d) => d.rights
    ? `hat Rechte gesetzt: „${d.user_group}“ darf auf „${d.device_group}“ ${d.rights.join(", ")}`
    : "hat Rechte geändert" },
  permission_removed: { cat: "users", text: (d) => `hat die Rechte von „${d.user_group || "?"}“ auf „${d.device_group || "?"}“ entfernt` },
  enrollment_token_created: { cat: "devices", text: (d) =>
    `hat einen Registrierungs-Token erstellt${d.label ? ` („${d.label}“)` : ""} – ${KIND(d.client_kind)}${d.device_group ? `, Gruppe „${d.device_group}“` : ""}` },
  enrollment_token_deleted: { cat: "devices", text: (d) => `hat einen Registrierungs-Token gelöscht${d.label ? ` („${d.label}“)` : ""}` },
  device_enrolled: { cat: "devices", text: (d) =>
    `Gerät „${d.hostname || "?"}“ hat sich registriert (${KIND(d.client_kind)}${d.device_group ? `, Gruppe „${d.device_group}“` : ""}${d.ip ? `, IP ${d.ip}` : ""})` },
  device_updated: { cat: "devices", text: (d) =>
    `hat Gerät „${d.device || "?"}“ bearbeitet${d.device_group ? ` – Gruppe „${d.device_group}“` : ""}${d.client_kind ? `, Typ ${KIND(d.client_kind)}` : ""}` },
  device_deleted: { cat: "devices", warn: true, text: (d) => `hat Gerät „${d.device || "?"}“ entfernt` },
  client_login: { cat: "login", text: (d) => `hat sich im Lifeline-Client angemeldet${d.ip ? ` (IP ${d.ip})` : ""}` },
  client_login_failed: { cat: "login", warn: true, text: (d) => `Anmeldung im Lifeline-Client fehlgeschlagen${d.ip ? ` (IP ${d.ip})` : ""}` },
  client_logout: { cat: "login", text: () => "hat sich im Lifeline-Client abgemeldet" },
  session_requested: { cat: "sessions", text: (d) =>
    `${d.supporter || "Supporter"} möchte sich mit „${d.target || "?"}“ verbinden (${{ request: "Anfrage", account: "direkt über Konto-Rechte", password: "ID + Passwort" }[d.kind] || d.kind})` },
  session_started: { cat: "sessions", text: (d) =>
    `Sitzung gestartet mit ${d.supporter || "Supporter"}${d.method ? ` (${{ rotating: "rotierendes Passwort", fixed: "festes Passwort", approved: "vom Benutzer zugelassen", account: "Konto-Rechte" }[d.method] || d.method})` : ""}` },
  session_rejected: { cat: "sessions", warn: true, text: (d) => `Sitzung abgelehnt (${d.supporter || "Supporter"})` },
  session_ended: { cat: "sessions", text: (d) => `Sitzung beendet (${d.supporter || "Supporter"})` },
};

const AUDIT_CATS = { all: "Alle", sessions: "Sitzungen", login: "Anmeldungen", users: "Benutzer & Rechte", devices: "Geräte" };
let auditCat = "all";

async function renderAudit(view) {
  const rows = await api("GET", "/audit?limit=500");
  const list = rows.filter((r) => auditCat === "all" || (AUDIT[r.action]?.cat || "devices") === auditCat);
  view.innerHTML = `
    <div class="toolbar"><h2 style="margin:0">Aktivitäten</h2><span class="spacer"></span>
      ${Object.entries(AUDIT_CATS).map(([k, v]) =>
        `<button class="small ${k === auditCat ? "" : "ghost"}" data-cat="${k}">${v}</button>`).join("")}
    </div>
    <table>
      <thead><tr><th style="width:170px">Zeit</th><th style="width:160px">Wer</th><th>Was</th><th style="width:120px">Gerät</th></tr></thead>
      <tbody>${list.map((r) => {
        const a = AUDIT[r.action];
        let text;
        try { text = a ? a.text(r.detail || {}) : r.action.replace(/_/g, " "); } catch { text = r.action; }
        return `<tr class="${a?.warn ? "warn-row" : ""}">
          <td class="muted">${fmtDate(r.at)}</td>
          <td>${esc(r.username || (r.action.startsWith("session_") || r.action === "device_enrolled" ? "Gerät" : "System"))}</td>
          <td>${esc(text)}</td>
          <td class="mono">${r.device_number ? fmtId(r.device_number) : "–"}</td></tr>`;
      }).join("") || '<tr><td colspan="4" class="muted">Keine Einträge</td></tr>'}</tbody>
    </table>`;
  for (const b of view.querySelectorAll("[data-cat]")) b.onclick = () => { auditCat = b.dataset.cat; renderAudit(view); };
}

// ---------------------------------------------------------------------------
// Konto
// ---------------------------------------------------------------------------

async function renderAccount(view) {
  me = await api("GET", "/auth/me");
  view.innerHTML = `<div class="grid2">
    <form id="pw-form" class="card"><h2>Passwort ändern</h2>
      <label>Aktuelles Passwort<input name="old" type="password" required></label>
      <label>Neues Passwort (min. 10 Zeichen)<input name="new" type="password" required minlength="10"></label>
      <p class="error" id="pw-msg"></p><button type="submit">Ändern</button></form>
    <div class="card"><h2>Zwei-Faktor-Anmeldung</h2>
      <p>${me.totp_enabled ? "2FA ist <strong>aktiv</strong>." : "2FA ist nicht aktiv. Für Admins und Techniker dringend empfohlen."}</p>
      <button id="totp-btn" class="${me.totp_enabled ? "danger" : ""}">${me.totp_enabled ? "2FA deaktivieren" : "2FA einrichten"}</button>
    </div></div>`;

  $("#pw-form").onsubmit = async (e) => {
    e.preventDefault();
    const f = new FormData(e.target);
    try {
      await api("POST", "/auth/password", { old_password: f.get("old"), new_password: f.get("new") });
      e.target.reset(); $("#pw-msg").textContent = "Passwort geändert.";
    } catch (err) { $("#pw-msg").textContent = err.message; }
  };

  $("#totp-btn").onclick = async () => {
    if (me.totp_enabled) {
      dialog(`<h2>2FA deaktivieren</h2><label>Aktueller Code<input name="code" inputmode="numeric" required></label>`,
        (fd) => api("POST", "/auth/totp/disable", { code: fd.get("code") }));
      return;
    }
    const s = await api("POST", "/auth/totp/setup");
    dialog(`<h2>2FA einrichten</h2>
      <p>Diesen Schlüssel in deiner Authenticator-App (z. B. Bitwarden, Aegis, Google Authenticator) hinzufügen:</p>
      ${copyBox(s.secret)}
      <p class="muted">Oder als Link: <span class="mono">${esc(s.otpauth_uri)}</span></p>
      <label>Code aus der App zur Bestätigung<input name="code" inputmode="numeric" required></label>`,
      (fd) => api("POST", "/auth/totp/enable", { code: fd.get("code") }));
    wireCopyButtons($("#dialog"));
  };
}

// ---------------------------------------------------------------------------
// Start
// ---------------------------------------------------------------------------

api("GET", "/auth/me").then((u) => { me = u; start(); }).catch(() => showLogin());
