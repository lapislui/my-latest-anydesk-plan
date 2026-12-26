// Remote Play PC app window. Talks to the Rust side through Tauri commands and events.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

let pairingExpiresAt = 0;
let currentSettings = null;
let lastStatus = null;
let lastUpdate = null;
let phoneNoteClosed = false;

function vpnText(allow, vpns) {
  if (allow.allow_vpn === false) return "VPN: off (not the chosen connection mode).";
  if (!vpns.length) {
    return "VPN: none running on this PC. Install Tailscale or ZeroTier here and on the phone to connect from anywhere.";
  }
  return vpns
    .map((v) => v.phone
      ? `${v.name}: ready at ${v.address}. Works from anywhere when ${v.name} is on in the phone.`
      : `${v.name}: found at ${v.address}. Windows PCs only, it has no Android app, so your phone can't use it.`)
    .join("\n");
}

function renderStatus(s) {
  lastStatus = s;
  $("dot").className = "dot " + s.state;
  const title = {
    starting: "Starting…",
    ready: "Waiting for your phone",
    streaming: `${s.phone || "Phone"} is connected`,
    stopped: "Stopped",
  }[s.state] || s.state;
  $("status-title").textContent = title;

  let sub = "";
  if (s.state === "ready" && s.address) sub = `Home network address ${s.address}`;
  if (s.state === "streaming") {
    sub = s.fps != null ? `${s.fps.toFixed(0)} fps · ${s.mbps.toFixed(1)} Mbit/s · ${s.video}` : "Starting video…";
  }
  $("status-sub").textContent = sub;
  $("disconnect").hidden = s.state !== "streaming";
  $("retry").hidden = s.state !== "stopped";
  $("pair").disabled = s.state === "starting" || s.state === "stopped";

  const allow = currentSettings || {};
  renderMode();
  $("reach-vpn").textContent = vpnText(allow, s.vpns || []);
  $("reach-router").textContent = allow.allow_internet === false
    ? "Internet (router port): off (not the chosen connection mode)."
    : s.router
      ? s.router.charAt(0).toUpperCase() + s.router.slice(1)
      : "Router port: checking…";
  $("reach-lan").textContent = allow.allow_lan === false
    ? "Home Wi-Fi: off (not the chosen connection mode)."
    : "Home Wi-Fi: allowed.";

  const pad = allow.gamepad === false ? "off" : s.gamepad;
  $("pad-text").textContent = {
    ready: "Ready. The phone's on-screen gamepad (or a Bluetooth controller on the phone) shows up in games as an Xbox 360 controller.",
    missing: "One-time setup: install the free ViGEmBus driver so games can see the phone as an Xbox controller. Download, run the installer, then press check again.",
    off: "Turned off in settings.",
  }[pad] || "Checking…";
  $("pad-actions").hidden = pad !== "missing";

  $("send-file").disabled = s.state !== "streaming";
  $("files-text").textContent = s.received
    ? `Last file from the phone: ${s.received}`
    : "Files from the phone are saved in Downloads\\Remote Play. Connect the phone to send it a file.";

  const sel = $("display-select");
  const count = Math.max(1, s.displays || 1);
  if (sel.options.length !== count) {
    const keep = currentSettings ? currentSettings.display : 0;
    sel.innerHTML = "";
    for (let i = 0; i < count; i++) {
      const o = document.createElement("option");
      o.value = i;
      o.textContent = i === 0 ? "Monitor 1 (main)" : `Monitor ${i + 1}`;
      sel.append(o);
    }
    sel.value = Math.min(keep, count - 1);
  }

  $("pc-id").textContent = s.pc_id || "…";
  $("check-code").textContent = s.code || "…";
  renderRequest(s.request);
  $("phone-note").hidden = !s.phone_app_old || phoneNoteClosed;

  $("error").hidden = !s.error;
  $("error").textContent = s.error || "";

  const p = s.pairing;
  $("pair-modal").hidden = !p;
  if (p) {
    $("qr").innerHTML = p.qr_svg;
    $("link").textContent = p.link;
    pairingExpiresAt = p.expires_at_ms;
    tick();
  } else {
    pairingExpiresAt = 0;
  }
}

function tick() {
  if (!pairingExpiresAt) return;
  const left = Math.max(0, Math.round((pairingExpiresAt - Date.now()) / 1000));
  $("countdown").textContent = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
}
setInterval(tick, 1000);

const PHONE_ICON = '<svg viewBox="0 0 24 24"><rect x="6" y="2" width="12" height="20" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M11 18h2" stroke="currentColor" stroke-width="1.6"/></svg>';
const GAME_ICON = '<svg viewBox="0 0 24 24"><path d="M6 8h12a4 4 0 0 1 4 4v1a3 3 0 0 1-5.4 1.8L15 13H9l-1.6 1.8A3 3 0 0 1 2 13v-1a4 4 0 0 1 4-4z" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M7 10v4M5 12h4" stroke="currentColor" stroke-width="1.6"/></svg>';
const SHADES = [
  ["#3b2a78", "#0f766e"], ["#7c3aed", "#db2777"], ["#0f172a", "#334155"], ["#5b5bd6", "#8b8be8"],
  ["#b91c1c", "#f97316"], ["#0e7490", "#1e3a8a"], ["#065f46", "#16a34a"], ["#7c2d12", "#a16207"],
];
function shade(text) {
  let h = 0;
  for (const c of text) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  const [a, b] = SHADES[h % SHADES.length];
  return `linear-gradient(135deg, ${a}, ${b})`;
}

// One card: big icon, name at the bottom, optional ⋮ menu.
function makeCard({ name, meta, icon, background, tag, menu, action }) {
  const card = document.createElement("div");
  card.className = "card";
  card.style.background = background;
  card.style.backgroundSize = "cover";
  card.style.backgroundPosition = "center";
  const big = document.createElement("div");
  big.className = "big";
  big.innerHTML = icon;
  card.append(big);
  if (tag) {
    const t = document.createElement("span");
    t.className = "tag";
    t.textContent = tag;
    card.append(t);
  }
  if (action) {
    action.classList.add("play");
    card.append(action);
  }
  const foot = document.createElement("div");
  foot.className = "foot";
  const icon2 = document.createElement("span");
  icon2.innerHTML = icon;
  const text = document.createElement("div");
  text.className = "grow";
  const n = document.createElement("div");
  n.className = "name";
  n.textContent = name;
  text.append(n);
  if (meta) {
    const m = document.createElement("div");
    m.className = "meta";
    m.textContent = meta;
    text.append(m);
  }
  foot.append(icon2, text);
  if (menu && menu.length) {
    const more = document.createElement("button");
    more.className = "icon more";
    more.title = "More";
    more.textContent = "⋮";
    more.onclick = (e) => {
      e.stopPropagation();
      closeMenus();
      const box = document.createElement("div");
      box.className = "menu";
      menu.forEach(([label, fn]) => {
        const b = document.createElement("button");
        b.textContent = label;
        b.onclick = (ev) => { ev.stopPropagation(); closeMenus(); fn(); };
        box.append(b);
      });
      card.append(box);
    };
    foot.append(more);
  }
  card.append(foot);
  return card;
}
function closeMenus() {
  document.querySelectorAll(".menu").forEach((m) => m.remove());
}
document.addEventListener("click", closeMenus);

function toast(msg) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 3000);
}

async function renderPhones(list) {
  const phones = list || (await invoke("list_phones").catch(() => []));
  const fill = (box, items) => {
    box.innerHTML = "";
    items.forEach(({ id, name, full }) => {
      box.append(makeCard({
        name,
        meta: full ? "Paired · lock screen allowed" : "Paired device",
        icon: PHONE_ICON,
        background: shade(name),
        menu: [["Remove", async () => {
          if (!confirm(`Remove ${name}? It will have to pair again.`)) return;
          renderPhones(await invoke("remove_phone", { id }));
        }]],
      }));
    });
  };
  fill($("phones"), phones);
  fill($("recent-phones"), phones.slice(0, 6));
  $("no-phones").hidden = phones.length > 0;
  $("no-recent").hidden = phones.length > 0;
  renderSecure(phones);
}

// Lock screen and admin prompts: off until turned on, then per device.
async function renderSecure(phones) {
  const state = await invoke("secure_state").catch(() => "unsupported");
  const on = state === "on" || state === "update";
  $("secure-on").hidden = state !== "off";
  $("secure-off").hidden = !on;
  $("secure-update").hidden = state !== "update";
  $("service-note").hidden = state !== "update";
  $("secure-box").hidden = state === "unsupported";
  $("secure-text").textContent = {
    off: "Off. Your phone can't use the lock screen, sign in after a restart, or answer admin prompts. Tick the devices that may, then turn it on. Windows asks you once to confirm.",
    on: "On. Ticked devices can unlock this PC with its Windows PIN or password, sign in after a restart, and answer admin prompts.",
    update: "On, but from an older version of this app. Press Update; Windows asks you to confirm.",
    unsupported: "Only available on Windows.",
  }[state];
  $("secure-title").textContent = on ? "Devices that may" : "Devices to allow";
  $("secure-none").hidden = phones.length > 0;
  const box = $("secure-devices");
  const ticked = new Set([...box.querySelectorAll("input:checked")].map((i) => i.value));
  box.innerHTML = "";
  phones.forEach(({ id, name, full }) => {
    const label = document.createElement("label");
    label.className = "check";
    const tick = document.createElement("input");
    tick.type = "checkbox";
    tick.value = id;
    tick.checked = on ? full : ticked.has(id);
    if (on) tick.onchange = () => secureChange(tick.checked ? "Waiting for the Windows prompt…" : "Saving…", "secure_allow", { id, on: tick.checked });
    label.append(tick, ` ${name}`);
    box.append(label);
  });
}

async function secureChange(waiting, command, args) {
  const controls = document.querySelectorAll("#tab-access button[id^=secure], #secure-devices input");
  controls.forEach((c) => (c.disabled = true));
  $("secure-msg").textContent = waiting;
  try {
    const done = await invoke(command, args);
    $("secure-msg").textContent = done ? "Done." : "Nothing changed: the Windows prompt wasn't confirmed.";
  } catch (err) {
    $("secure-msg").textContent = String(err);
  }
  controls.forEach((c) => (c.disabled = false));
  renderPhones();
}
const tickedDevices = () => [...document.querySelectorAll("#secure-devices input:checked")].map((i) => i.value);
$("secure-on").onclick = () => {
  const ids = tickedDevices();
  if (!ids.length) return ($("secure-msg").textContent = "Tick at least one device first.");
  secureChange("Waiting for the Windows prompt…", "secure_turn_on", { ids });
};
$("secure-update").onclick = () => secureChange("Waiting for the Windows prompt…", "secure_turn_on", { ids: [] });
$("service-finish").onclick = () => {
  showTab("access");
  $("secure-update").click();
};
$("secure-off").onclick = () => secureChange("Waiting for the Windows prompt…", "secure_turn_off", {});

// Updates of this app. They install by themselves; the banner is for people who are here.
function renderUpdate(u) {
  lastUpdate = u;
  if (!u) return;
  const auto = !currentSettings || currentSettings.auto_update;
  const working = {
    downloading: `Downloading version ${u.available}… ${u.percent}%`,
    installing: `Installing version ${u.available}. This window closes and Remote Play starts again.`,
  }[u.step];
  $("update-note").hidden = !working && !u.available;
  $("update-text").textContent = working
    || (u.error && `${u.error}.`)
    || `Version ${u.available} is out.${auto && !u.portable ? " It installs by itself once this window is closed and no device is connected." : ""}`;
  $("update-text").title = u.notes;
  $("update-now").hidden = !!working || u.portable;
  $("update-get").hidden = !!working || !u.portable;
  $("update-check").disabled = u.step !== "";
  const news = u.step === "checking" ? "Checking…"
    : u.error || (u.available ? `Version ${u.available} is out.` : u.checked ? "This is the newest version." : "");
  $("version-text").textContent = `Version ${u.current}. ${news}`;
}
$("update-check").onclick = () => invoke("check_update").catch((e) => toast(String(e)));
$("update-now").onclick = () => {
  const phone = lastStatus && lastStatus.phone;
  if (phone && !confirm(`${phone} is connected. Updating disconnects it for about a minute. Update now?`)) return;
  invoke("install_update").catch((e) => toast(String(e)));
};
$("update-get").onclick = () => invoke("open_releases").catch((e) => toast(String(e)));
$("phone-get").onclick = () => invoke("open_releases").catch((e) => toast(String(e)));
$("phone-later").onclick = () => {
  phoneNoteClosed = true;
  $("phone-note").hidden = true;
};

function appendLog(line) {
  const pre = $("log");
  const atBottom = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
  pre.textContent += line + "\n";
  const lines = pre.textContent.split("\n");
  if (lines.length > 301) pre.textContent = lines.slice(-301).join("\n");
  if (atBottom) pre.scrollTop = pre.scrollHeight;
}

async function loadSettings() {
  const s = await invoke("get_settings");
  currentSettings = s;
  renderAccessSummary();
  if (lastStatus) renderStatus(lastStatus);
  const f = $("settings");
  for (const [k, v] of Object.entries(s)) {
    const el = f.elements[k];
    if (!el) continue;
    if (el.type === "checkbox") el.checked = v;
    else el.value = v;
    if (k === "display" && el.value === "") el.value = "0";
  }
}

$("settings").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target;
  const num = (k) => Number(f.elements[k].value);
  const settings = {
    port: num("port"),
    bitrate_mbps: num("bitrate_mbps"),
    fps: num("fps"),
    display: num("display"),
    capture_path: f.elements.capture_path.value,
    ffmpeg: f.elements.ffmpeg.value,
    sound: f.elements.sound.checked,
    control: f.elements.control.checked,
    clipboard: f.elements.clipboard.checked,
    start_with_windows: f.elements.start_with_windows.checked,
    allow_lan: currentSettings.allow_lan,
    allow_vpn: currentSettings.allow_vpn,
    allow_internet: currentSettings.allow_internet,
    codec: f.elements.codec.value,
    encoder: f.elements.encoder.value,
    gamepad: f.elements.gamepad.checked,
    allow_requests: currentSettings.allow_requests,
    allow_accounts: currentSettings.allow_accounts,
    auto_update: f.elements.auto_update.checked,
  };
  $("settings-msg").textContent = "Saving…";
  try {
    await invoke("save_settings", { settings });
    currentSettings = settings;
    renderUpdate(lastUpdate);
    $("settings-msg").textContent = "Saved.";
  } catch (err) {
    $("settings-msg").textContent = String(err);
  }
});

function renderGames(list) {
  const box = $("games");
  box.innerHTML = "";
  list.forEach((g) => {
    const source = g.source === "custom" ? "Added by you" : g.source === "steam" ? "Steam" : "Epic";
    const play = document.createElement("button");
    play.className = "small";
    play.textContent = "▶ Start";
    play.onclick = () => invoke("launch_game", { id: g.id }).then(() => toast(`Starting ${g.name}…`)).catch((e) => toast(String(e)));
    const art = g.art && /^https:\/\//.test(g.art) ? `url("${encodeURI(g.art)}") center / cover no-repeat, ` : "";
    const menu = g.source === "custom"
      ? [["Remove", async () => renderGames(await invoke("remove_game", { id: g.id }))]]
      : [];
    box.append(makeCard({ name: g.name, meta: source, icon: GAME_ICON, background: art + shade(g.name), tag: source, menu, action: play }));
  });
  $("no-games").hidden = list.length > 0;
}

let gamesLoaded = false;
async function loadGames() {
  gamesLoaded = true;
  renderGames(await invoke("list_games").catch(() => []));
}
$("rescan").onclick = loadGames;
$("add-game").onclick = async () => {
  try {
    renderGames(await invoke("add_game", { name: $("game-name").value }));
    $("game-name").value = "";
  } catch (err) {
    toast(String(err));
  }
};
$("send-file").onclick = () => invoke("send_file").catch((e) => toast(String(e)));
$("open-received").onclick = () => invoke("open_received").catch((e) => toast(String(e)));
$("pad-install").onclick = () => invoke("install_gamepad_driver");
$("pad-recheck").onclick = () => invoke("restart_engine");

function modeCode(s) {
  return (s.allow_lan ? "l" : "") + (s.allow_vpn ? "t" : "") + (s.allow_internet ? "i" : "");
}

function renderMode() {
  if (!currentSettings) return;
  const code = modeCode(currentSettings);
  document.querySelectorAll("#mode button").forEach((b) => {
    b.classList.toggle("on", b.dataset.mode === code);
  });
}

document.querySelectorAll("#mode button").forEach((b) => {
  b.onclick = async () => {
    if (!currentSettings) return;
    const m = b.dataset.mode;
    const next = { ...currentSettings, allow_lan: m.includes("l"), allow_vpn: m.includes("t"), allow_internet: m.includes("i") };
    $("mode-msg").textContent = "Switching…";
    try {
      await invoke("save_settings", { settings: next });
      currentSettings = next;
      renderMode();
      if (lastStatus) renderStatus(lastStatus);
      $("mode-msg").textContent = m === "lti"
        ? "Phones may connect any way. Pick the same mode on the phone."
        : m === "t"
          ? "Only VPN is open now. Pick VPN on the phone too (an older phone app calls it Tailscale)."
          : `Only ${b.textContent} is open now. Pick the same mode on the phone.`;
    } catch (err) {
      $("mode-msg").textContent = String(err);
    }
  };
});

let requestShownAt = 0;
let requestId = null;
function renderRequest(r) {
  $("request").hidden = !r;
  if (!r) {
    requestId = null;
    return;
  }
  if (requestId !== r.id) {
    requestId = r.id;
    requestShownAt = Date.now();
    $("req-remember").checked = false;
  }
  $("req-name").textContent = r.name;
  $("req-peer").textContent = r.peer;
  $("req-code").textContent = r.code;
}
setInterval(() => {
  if (requestId === null) return;
  const left = Math.max(0, 30 - Math.round((Date.now() - requestShownAt) / 1000));
  $("req-left").textContent = `${left} s`;
}, 500);
$("req-accept").onclick = () => invoke("answer_request", { id: requestId, accept: true, remember: $("req-remember").checked });
$("req-decline").onclick = () => invoke("answer_request", { id: requestId, accept: false, remember: false });
$("copy-id").onclick = async () => {
  await navigator.clipboard.writeText(($("pc-id").textContent || "").replace(/ /g, ""));
  toast("ID copied");
};

function renderAccounts(list) {
  const ul = $("accounts");
  ul.innerHTML = "";
  list.forEach((a) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = `${a.user}  ·  ${a.kind === "pin" ? "6-digit PIN" : "password"}`;
    const rm = document.createElement("button");
    rm.className = "outline small";
    rm.textContent = "Remove";
    rm.onclick = async () => {
      if (!confirm(`Remove account ${a.user}? Devices already logged in with it stay listed under Paired devices.`)) return;
      try { renderAccounts(await invoke("remove_account", { user: a.user })); } catch (e) { lockAccess(String(e)); }
    };
    li.append(span, rm);
    ul.append(li);
  });
  $("no-accounts").hidden = list.length > 0;
}

function lockAccess(msg) {
  $("access").hidden = true;
  $("unlock").hidden = false;
  $("access-msg").textContent = msg || "Locked. Unlock to see or change accounts and access.";
}

$("unlock").onclick = async () => {
  $("access-msg").textContent = "Waiting for Windows Hello…";
  try {
    const ok = await invoke("unlock_access");
    if (!ok) return lockAccess("Windows Hello didn't confirm. Try again.");
    renderAccounts(await invoke("list_accounts"));
    $("allow-requests").checked = currentSettings.allow_requests;
    $("allow-accounts").checked = currentSettings.allow_accounts;
    $("access").hidden = false;
    $("unlock").hidden = true;
    $("access-msg").textContent = "Unlocked for 5 minutes.";
    setTimeout(() => lockAccess(), 5 * 60 * 1000);
  } catch (e) {
    lockAccess(String(e));
  }
};

$("save-access").onclick = async () => {
  try {
    await invoke("save_access", { allowRequests: $("allow-requests").checked, allowAccounts: $("allow-accounts").checked });
    currentSettings.allow_requests = $("allow-requests").checked;
    currentSettings.allow_accounts = $("allow-accounts").checked;
    renderAccessSummary();
    $("acc-msg").textContent = "Access saved.";
  } catch (e) {
    lockAccess(String(e));
  }
};

$("acc-save").onclick = async () => {
  const user = $("acc-user").value.trim();
  const kind = $("acc-kind").value;
  const secret = $("acc-secret").value;
  if (secret !== $("acc-secret2").value) return ($("acc-msg").textContent = "The two entries don't match.");
  if (kind === "pin" && !/^[0-9]{6}$/.test(secret)) return ($("acc-msg").textContent = "The PIN must be exactly 6 digits.");
  try {
    renderAccounts(await invoke("set_account", { user, kind, secret }));
    $("acc-secret").value = "";
    $("acc-secret2").value = "";
    $("acc-msg").textContent = `Saved ${user}.`;
  } catch (e) {
    $("acc-msg").textContent = String(e);
  }
};

$("pair").onclick = () => invoke("open_pairing");
$("cancel-pair").onclick = () => invoke("close_pairing");
$("disconnect").onclick = () => invoke("disconnect");
$("retry").onclick = () => invoke("restart_engine");
$("copy-link").onclick = async () => {
  await navigator.clipboard.writeText($("link").textContent);
  toast("Link copied");
};

function renderAccessSummary() {
  const s = currentSettings || {};
  const ways = [];
  if (s.allow_requests !== false) ways.push("you accept on this PC");
  if (s.allow_accounts !== false) ways.push("an account's PIN or password");
  $("access-summary").textContent = ways.length
    ? `A device that has this ID can get in when ${ways.join(", or with ")}. Paired phones always can.`
    : "Only paired phones can connect. Connecting by ID is off.";
}

// Tabs
function showTab(name) {
  document.querySelectorAll("#tabs button").forEach((b) => b.classList.toggle("on", b.dataset.tab === name));
  document.querySelectorAll("main .panel").forEach((p) => (p.hidden = p.id !== `tab-${name}`));
  if (name === "games" && !gamesLoaded) loadGames();
}
document.querySelectorAll("#tabs button").forEach((b) => (b.onclick = () => showTab(b.dataset.tab)));
document.querySelectorAll("[data-goto]").forEach((a) => (a.onclick = (e) => { e.preventDefault(); showTab(a.dataset.goto); }));

// Drawer with settings and the activity log
function openDrawer(open) {
  $("drawer").hidden = !open;
  $("scrim").hidden = !open;
}
function showDrawerTab(name) {
  document.querySelectorAll("#drawer-tabs button").forEach((b) => b.classList.toggle("on", b.dataset.dtab === name));
  $("dtab-settings").hidden = name !== "settings";
  $("dtab-log").hidden = name !== "log";
  if (name === "log") $("log").scrollTop = $("log").scrollHeight;
}
$("menu-btn").onclick = () => openDrawer(true);
$("drawer-close").onclick = () => openDrawer(false);
$("scrim").onclick = () => openDrawer(false);
document.querySelectorAll("#drawer-tabs button").forEach((b) => (b.onclick = () => showDrawerTab(b.dataset.dtab)));

// The remote address bar. PC-to-PC connections arrive in the next update; say so plainly.
$("remote-form").addEventListener("submit", (e) => {
  e.preventDefault();
  $("remote-note").hidden = false;
  clearTimeout($("remote-form").timer);
  $("remote-form").timer = setTimeout(() => ($("remote-note").hidden = true), 8000);
});

$("id-info").onclick = (e) => {
  e.stopPropagation();
  $("id-popover").hidden = !$("id-popover").hidden;
};
document.addEventListener("click", () => ($("id-popover").hidden = true));
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") { openDrawer(false); closeMenus(); $("id-popover").hidden = true; }
});

listen("status", (e) => renderStatus(e.payload));
listen("log", (e) => appendLog(e.payload));
listen("phones-changed", () => renderPhones());
listen("update", (e) => renderUpdate(e.payload));

(async () => {
  renderStatus(await invoke("get_status"));
  (await invoke("get_log")).forEach(appendLog);
  renderPhones();
  await loadSettings();
  const u = await invoke("get_update");
  renderUpdate(u);
  if (u.just_updated) toast(`Updated to version ${u.current}`);
})();
