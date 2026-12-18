//! The game library: installed Steam and Epic games plus games the user added in the PC app.
//!
//! The phone only ever sees ids and names. It asks to launch an id, and the host looks the id up
//! in a fresh scan, so a phone can never make the PC run an arbitrary program.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    /// "steam:<appid>", "epic:<AppName>" or "custom:<hash>".
    pub id: String,
    pub name: String,
    /// "steam", "epic" or "custom".
    pub source: &'static str,
    /// Cover picture URL (portrait 600x900), or "" when there is none.
    pub art: String,
    /// Wide fallback picture URL, or "".
    pub art2: String,
    pub launch: Launch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// A URL handed to Windows (steam://, com.epicgames.launcher://).
    Uri(String),
    /// A program the user picked in the PC app.
    Exe(PathBuf),
}

/// A game the user added by hand, stored in games.json next to the paired phones list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Custom {
    pub name: String,
    pub exe: String,
}

#[derive(Serialize)]
struct PhoneGame<'a> {
    id: &'a str,
    name: &'a str,
    source: &'a str,
    art: &'a str,
    art2: &'a str,
}

/// Every installed game, sorted by name.
pub fn scan(data_dir: &Path) -> Vec<Game> {
    let mut games = Vec::new();
    if let Some(steam) = steam_dir() {
        games.extend(scan_steam(&steam));
    }
    games.extend(scan_epic(&epic_manifest_dir()));
    games.extend(load_custom(data_dir).into_iter().map(custom_game));
    games.sort_by_key(|g| g.name.to_lowercase());
    games.dedup_by(|a, b| a.id == b.id);
    games
}

/// The library as the phone receives it (no launch details).
pub fn to_json(games: &[Game]) -> String {
    let list: Vec<PhoneGame> = games
        .iter()
        .map(|g| PhoneGame { id: &g.id, name: &g.name, source: g.source, art: &g.art, art2: &g.art2 })
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
}

/// Starts the game with this id. Returns its name.
pub fn launch(data_dir: &Path, id: &str) -> Result<String, String> {
    let games = scan(data_dir);
    let game = games.iter().find(|g| g.id == id).ok_or_else(|| format!("game '{id}' is not installed on this PC"))?;
    match &game.launch {
        Launch::Uri(u) => open(u, None)?,
        Launch::Exe(p) => {
            if !p.is_file() {
                return Err(format!("{} was moved or deleted ({})", game.name, p.display()));
            }
            open(&p.to_string_lossy(), p.parent())?
        }
    }
    Ok(game.name.clone())
}

// ---------- Steam ----------

fn steam_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = registry_string("Software\\Valve\\Steam", "SteamPath") {
            let p = PathBuf::from(p.replace('/', "\\"));
            if p.is_dir() {
                return Some(p);
            }
        }
        let p = PathBuf::from("C:\\Program Files (x86)\\Steam");
        p.is_dir().then_some(p)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("STEAM_DIR").map(PathBuf::from).filter(|p| p.is_dir())
    }
}

/// Steam's own tools that show up as "apps" but aren't games.
const STEAM_NOT_GAMES: &[&str] = &["228980", "1070560", "1391110", "1628350", "1493710", "250820"];

pub fn scan_steam(steam: &Path) -> Vec<Game> {
    let mut libraries = vec![steam.join("steamapps")];
    if let Ok(text) = fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        for (k, v) in vdf_pairs(&text) {
            if k.eq_ignore_ascii_case("path") {
                libraries.push(PathBuf::from(v.replace("\\\\", "\\")).join("steamapps"));
            }
        }
    }
    libraries.sort();
    libraries.dedup();
    let mut games = Vec::new();
    for lib in libraries {
        let Ok(entries) = fs::read_dir(&lib) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = fs::read_to_string(e.path()) else { continue };
            if let Some(g) = steam_game(&text) {
                games.push(g);
            }
        }
    }
    games
}

fn steam_game(acf: &str) -> Option<Game> {
    let mut appid = None;
    let mut name = None;
    let mut flags = 4u32;
    for (k, v) in vdf_pairs(acf) {
        match k.to_ascii_lowercase().as_str() {
            "appid" if appid.is_none() => appid = Some(v),
            "name" if name.is_none() => name = Some(v),
            "stateflags" => flags = v.parse().unwrap_or(4),
            _ => {}
        }
    }
    let appid = appid?;
    let name = name?;
    let lower = name.to_lowercase();
    if flags & 4 == 0
        || STEAM_NOT_GAMES.contains(&appid.as_str())
        || lower.contains("redistributable")
        || lower.starts_with("proton")
        || lower.starts_with("steam linux runtime")
        || lower.contains("dedicated server")
    {
        return None;
    }
    Some(Game {
        id: format!("steam:{appid}"),
        name,
        source: "steam",
        art: format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{appid}/library_600x900.jpg"),
        art2: format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/header.jpg"),
        launch: Launch::Uri(format!("steam://rungameid/{appid}")),
    })
}

/// Every "key" "value" pair in a Valve KeyValues (VDF/ACF) text, at any depth.
fn vdf_pairs(text: &str) -> Vec<(String, String)> {
    let mut tokens: Vec<Option<String>> = Vec::new(); // None = a brace
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(n) = chars.next() {
                                s.push('\\');
                                s.push(n);
                            }
                        }
                        '"' => break,
                        _ => s.push(c),
                    }
                }
                tokens.push(Some(s));
            }
            '{' | '}' => tokens.push(None),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < tokens.len() {
        if let (Some(k), Some(v)) = (&tokens[i], &tokens[i + 1]) {
            out.push((k.clone(), v.clone()));
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

// ---------- Epic ----------

fn epic_manifest_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\ProgramData"));
    base.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests")
}

#[derive(Deserialize)]
struct EpicItem {
    #[serde(rename = "DisplayName", default)]
    display_name: String,
    #[serde(rename = "AppName", default)]
    app_name: String,
    #[serde(rename = "bIsIncompleteInstall", default)]
    incomplete: bool,
    #[serde(rename = "AppCategories", default)]
    categories: Vec<String>,
}

pub fn scan_epic(dir: &Path) -> Vec<Game> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut games = Vec::new();
    for e in entries.flatten() {
        if e.path().extension().is_none_or(|x| x != "item") {
            continue;
        }
        let Ok(text) = fs::read_to_string(e.path()) else { continue };
        if let Some(g) = epic_game(&text) {
            games.push(g);
        }
    }
    games
}

fn epic_game(json: &str) -> Option<Game> {
    let item: EpicItem = serde_json::from_str(json).ok()?;
    let is_game = item.categories.is_empty() || item.categories.iter().any(|c| c == "games");
    let is_addon = item.categories.iter().any(|c| c == "addons");
    if item.incomplete || !is_game || is_addon || item.app_name.is_empty() {
        return None;
    }
    // Only URL-safe app names go into the launch URL.
    if !item.app_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.') {
        return None;
    }
    Some(Game {
        id: format!("epic:{}", item.app_name),
        name: if item.display_name.is_empty() { item.app_name.clone() } else { item.display_name },
        source: "epic",
        art: String::new(),
        art2: String::new(),
        launch: Launch::Uri(format!("com.epicgames.launcher://apps/{}?action=launch&silent=true", item.app_name)),
    })
}

// ---------- Games added by hand ----------

const CUSTOM_FILE: &str = "games.json";

pub fn load_custom(data_dir: &Path) -> Vec<Custom> {
    fs::read_to_string(data_dir.join(CUSTOM_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_custom(data_dir: &Path, list: &[Custom]) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    fs::write(data_dir.join(CUSTOM_FILE), text).map_err(|e| format!("could not save the game list: {e}"))
}

pub fn add_custom(data_dir: &Path, name: &str, exe: &str) -> Result<(), String> {
    let path = Path::new(exe);
    if !path.is_file() {
        return Err(format!("{exe} is not a file"));
    }
    let name = name.trim();
    let name = if name.is_empty() {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| exe.to_string())
    } else {
        name.chars().take(80).collect()
    };
    let mut list = load_custom(data_dir);
    list.retain(|c| !c.exe.eq_ignore_ascii_case(exe));
    list.push(Custom { name, exe: exe.to_string() });
    save_custom(data_dir, &list)
}

pub fn remove_custom(data_dir: &Path, id: &str) -> Result<(), String> {
    let mut list = load_custom(data_dir);
    list.retain(|c| custom_id(&c.exe) != id);
    save_custom(data_dir, &list)
}

fn custom_id(exe: &str) -> String {
    // FNV-1a of the lower-cased path: stable across scans, no extra dependency.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in exe.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("custom:{h:016x}")
}

fn custom_game(c: Custom) -> Game {
    Game {
        id: custom_id(&c.exe),
        name: c.name,
        source: "custom",
        art: String::new(),
        art2: String::new(),
        launch: Launch::Exe(PathBuf::from(c.exe)),
    }
}

// ---------- Windows helpers ----------

/// Opens a URL or starts a program the way Explorer would.
#[cfg(windows)]
fn open(target: &str, dir: Option<&Path>) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let verb = wide("open");
    let file = wide(target);
    let dir_w = dir.map(|d| wide(&d.to_string_lossy()));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            dir_w.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value above 32 on success.
    if r as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open {target} (code {})", r as isize))
    }
}

#[cfg(not(windows))]
fn open(target: &str, _dir: Option<&Path>) -> Result<(), String> {
    Err(format!("launching games needs Windows ({target})"))
}

#[cfg(windows)]
fn registry_string(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (k, v) = (wide(subkey), wide(value));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if r != 0 {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_libraries_and_manifests() {
        let dir = std::env::temp_dir().join(format!("rph-lib-{}", std::process::id()));
        let main = dir.join("Steam");
        let other = dir.join("Games");
        fs::create_dir_all(main.join("steamapps")).unwrap();
        fs::create_dir_all(other.join("steamapps")).unwrap();
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t\t\"apps\" {{ \"570\" \"123\" }}\n\t}}\n}}\n",
            main.display(),
            other.display()
        );
        fs::write(main.join("steamapps/libraryfolders.vdf"), vdf).unwrap();
        fs::write(
            main.join("steamapps/appmanifest_570.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"570\"\n\t\"name\"\t\t\"Dota 2\"\n\t\"StateFlags\"\t\t\"4\"\n}\n",
        )
        .unwrap();
        fs::write(
            other.join("steamapps/appmanifest_228980.acf"),
            "\"AppState\" { \"appid\" \"228980\" \"name\" \"Steamworks Common Redistributables\" \"StateFlags\" \"4\" }",
        )
        .unwrap();
        fs::write(
            other.join("steamapps/appmanifest_10.acf"),
            "\"AppState\" { \"appid\" \"10\" \"name\" \"Counter-Strike\" \"StateFlags\" \"4\" }",
        )
        .unwrap();
        fs::write(
            other.join("steamapps/appmanifest_20.acf"),
            "\"AppState\" { \"appid\" \"20\" \"name\" \"Half downloaded\" \"StateFlags\" \"1026\" }",
        )
        .unwrap();
        let mut games = scan_steam(&main);
        games.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<&str> = games.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, vec!["steam:10", "steam:570"]);
        assert_eq!(games[1].name, "Dota 2");
        assert_eq!(games[1].launch, Launch::Uri("steam://rungameid/570".into()));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reads_epic_manifests() {
        let g = epic_game(r#"{"DisplayName":"Fortnite","AppName":"Fortnite","bIsIncompleteInstall":false,"AppCategories":["public","games","applications"]}"#).unwrap();
        assert_eq!(g.id, "epic:Fortnite");
        assert_eq!(g.launch, Launch::Uri("com.epicgames.launcher://apps/Fortnite?action=launch&silent=true".into()));
        assert!(epic_game(r#"{"DisplayName":"DLC","AppName":"x","AppCategories":["addons"]}"#).is_none());
        assert!(epic_game(r#"{"DisplayName":"Half","AppName":"y","bIsIncompleteInstall":true}"#).is_none());
        assert!(epic_game(r#"{"DisplayName":"Bad","AppName":"a b&c"}"#).is_none());
    }

    #[test]
    fn custom_games_round_trip_and_json_hides_paths() {
        let dir = std::env::temp_dir().join(format!("rph-custom-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        fs::write(&exe, b"x").unwrap();
        add_custom(&dir, "", &exe.to_string_lossy()).unwrap();
        let games = scan(&dir);
        let mine: Vec<&Game> = games.iter().filter(|g| g.source == "custom").collect();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].name, "game");
        let json = to_json(&games);
        assert!(json.contains("\"source\":\"custom\""));
        assert!(!json.contains("game.exe"));
        remove_custom(&dir, &mine[0].id).unwrap();
        assert!(load_custom(&dir).is_empty());
        assert!(launch(&dir, "custom:nope").is_err());
        fs::remove_dir_all(&dir).ok();
    }
}
