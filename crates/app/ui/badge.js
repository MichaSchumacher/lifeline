"use strict";
// Badge am unterstützten Rechner: wer ist verbunden, seit wann, Trennen.
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const $ = (s) => document.querySelector(s);
let expanded = true;
let lastRows = -1;

function fmt(sec) {
  sec = Math.max(0, Math.floor(sec));
  const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  return (h ? `${h}:` : "") + `${String(m).padStart(h ? 2 : 1, "0")}:${String(s).padStart(2, "0")}`;
}

async function refresh() {
  let st;
  try { st = await invoke("status"); } catch { return; }
  const list = (st.sessions || []).filter((s) => s.role === "host" && s.state === "connected");
  const now = Date.now() / 1000;
  const oldest = Math.min(...list.map((s) => s.started_at), now);
  $("#total").textContent = list.length ? fmt(now - oldest) : "";
  $("#title").textContent = list.length > 1
    ? `${list.length} Personen verbunden`
    : list.length ? `${list[0].peer_name}${list[0].verified ? " ✓" : ""}` : "Fernwartung aktiv";

  const rows = $("#rows");
  rows.innerHTML = "";
  for (const s of list) {
    const r = document.createElement("div");
    r.className = "row";
    r.innerHTML = '<div class="who"><div class="name"></div><div class="sub"></div></div>';
    r.querySelector(".name").textContent = s.peer_name;
    if (s.verified) {
      const ok = document.createElement("span");
      ok.className = "ok";
      ok.textContent = " ✓";
      ok.title = "Verifiziertes Lifeline-Konto";
      r.querySelector(".name").appendChild(ok);
    }
    r.querySelector(".sub").textContent = `seit ${fmt(now - s.started_at)} · ${s.via === "lan" ? "LAN" : "Internet"}`;
    const b = document.createElement("button");
    b.textContent = "Trennen";
    b.onclick = () => invoke("session_close", { sessionId: s.id });
    r.appendChild(b);
    rows.appendChild(r);
  }
  if (expanded && list.length !== lastRows) {
    lastRows = list.length;
    invoke("badge_resize", { expanded: true, rows: list.length });
  }
}

$("#toggle").onclick = () => {
  expanded = !expanded;
  $("#badge").classList.toggle("collapsed", !expanded);
  $("#toggle").textContent = expanded ? "▾" : "▸";
  $("#toggle").title = expanded ? "Einklappen" : "Ausklappen";
  lastRows = -1;
  invoke("badge_resize", { expanded, rows: Math.max(1, $("#rows").children.length) });
};

refresh();
setInterval(refresh, 1000);
