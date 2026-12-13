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
  $("reach-ts").textContent = allow.allow_tailscale === false
    ? "Tailscale: turned off in settings."
    : s.tailscale
      ? `Tailscale: ready at ${s.tailscale}. Works from anywhere when Tailscale is on in the phone.`
      : "Tailscale: not running on this PC. Install and sign in to Tailscale to connect from anywhere.";
  $("reach-router").textContent = allow.allow_internet === false
    ? "Internet (router port): turned off in settings."
    : s.router
      ? s.router.charAt(0).toUpperCase() + s.router.slice(1)
      : "Router port: checking…";
  $("reach-lan").textContent = allow.allow_lan === false
    ? "Home Wi-Fi: turned off in settings."
    : "Home Wi-Fi: allowed.";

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
    allow_lan: f.elements.allow_lan.checked,
    allow_tailscale: f.elements.allow_tailscale.checked,
    allow_internet: f.elements.allow_internet.checked,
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
