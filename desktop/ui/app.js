// Remote Play PC app window. Talks to the Rust side through Tauri commands and events.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

let pairingExpiresAt = 0;
let currentSettings = null;
let lastStatus = null;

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
    sub = s.fps != null ? `${s.fps.toFixed(0)} fps · ${s.mbps.toFixed(1)} Mbit/s` : "Starting video…";
  }
  $("status-sub").textContent = sub;
  $("disconnect").hidden = s.state !== "streaming";
  $("retry").hidden = s.state !== "stopped";
  $("pair").disabled = s.state === "starting" || s.state === "stopped";

  const allow = currentSettings || {};
  renderMode();
  $("reach-ts").textContent = allow.allow_tailscale === false
    ? "Tailscale: off (not the chosen connection mode)."
    : s.tailscale
      ? `Tailscale: ready at ${s.tailscale}. Works from anywhere when Tailscale is on in the phone.`
      : "Tailscale: not running on this PC. Install and sign in to Tailscale to connect from anywhere.";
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
  renderRequest(s.request);

  $("error").hidden = !s.error;
  $("error").textContent = s.error || "";

  const p = s.pairing;
  $("pairing").hidden = !p;
  $("pair").hidden = !!p;
  $("cancel-pair").hidden = !p;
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

async function renderPhones(list) {
  const names = list || (await invoke("list_phones").catch(() => []));
  const ul = $("phones");
  ul.innerHTML = "";
  names.forEach((name, index) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = name;
    const btn = document.createElement("button");
    btn.className = "secondary small";
    btn.textContent = "Remove";
    btn.onclick = async () => {
      if (!confirm(`Remove ${name}? It will have to pair again.`)) return;
      renderPhones(await invoke("remove_phone", { index }));
    };
    li.append(span, btn);
    ul.append(li);
  });
  $("no-phones").hidden = names.length > 0;
}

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
    allow_tailscale: currentSettings.allow_tailscale,
    allow_internet: currentSettings.allow_internet,
    codec: f.elements.codec.value,
    gamepad: f.elements.gamepad.checked,
  };
  $("settings-msg").textContent = "Saving…";
  try {
    await invoke("save_settings", { settings });
    currentSettings = settings;
    $("settings-msg").textContent = "Saved.";
  } catch (err) {
    $("settings-msg").textContent = String(err);
  }
});

function renderGames(list) {
  const ul = $("games");
  ul.innerHTML = "";
  list.forEach((g) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = `${g.name}  ·  ${g.source === "custom" ? "added by you" : g.source === "steam" ? "Steam" : "Epic"}`;
    const actions = document.createElement("span");
    const play = document.createElement("button");
    play.className = "secondary small";
    play.textContent = "Start";
    play.onclick = () => invoke("launch_game", { id: g.id }).catch((e) => alert(e));
    actions.append(play);
    if (g.source === "custom") {
      const rm = document.createElement("button");
      rm.className = "secondary small";
      rm.textContent = "Remove";
      rm.onclick = async () => renderGames(await invoke("remove_game", { id: g.id }));
      actions.append(" ", rm);
    }
    li.append(span, actions);
    ul.append(li);
  });
  $("no-games").hidden = list.length > 0;
}

$("games-box").addEventListener("toggle", async (e) => {
  if (e.target.open) renderGames(await invoke("list_games"));
});
$("rescan").onclick = async () => renderGames(await invoke("list_games"));
$("add-game").onclick = async () => {
  try {
    renderGames(await invoke("add_game", { name: $("game-name").value }));
    $("game-name").value = "";
  } catch (err) {
    alert(err);
  }
};
$("send-file").onclick = () => invoke("send_file").catch((e) => alert(e));
$("open-received").onclick = () => invoke("open_received").catch((e) => alert(e));
$("pad-install").onclick = () => invoke("install_gamepad_driver");
$("pad-recheck").onclick = () => invoke("restart_engine");

function modeCode(s) {
  return (s.allow_lan ? "l" : "") + (s.allow_tailscale ? "t" : "") + (s.allow_internet ? "i" : "");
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
    const next = { ...currentSettings, allow_lan: m.includes("l"), allow_tailscale: m.includes("t"), allow_internet: m.includes("i") };
    $("mode-msg").textContent = "Switching…";
    try {
      await invoke("save_settings", { settings: next });
      currentSettings = next;
      renderMode();
      if (lastStatus) renderStatus(lastStatus);
      $("mode-msg").textContent = m === "lti"
        ? "Phones may connect any way. Pick the same mode on the phone."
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
$("copy-id").onclick = () => navigator.clipboard.writeText(($("pc-id").textContent || "").replace(/ /g, ""));

function renderAccounts(list) {
  const ul = $("accounts");
  ul.innerHTML = "";
  list.forEach((a) => {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = `${a.user}  ·  ${a.kind === "pin" ? "6-digit PIN" : "password"}`;
    const rm = document.createElement("button");
    rm.className = "secondary small";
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
$("copy-link").onclick = () => navigator.clipboard.writeText($("link").textContent);

listen("status", (e) => renderStatus(e.payload));
listen("log", (e) => appendLog(e.payload));
listen("phones-changed", () => renderPhones());

(async () => {
  renderStatus(await invoke("get_status"));
  (await invoke("get_log")).forEach(appendLog);
  renderPhones();
  loadSettings();
})();
