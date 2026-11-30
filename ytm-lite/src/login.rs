//! Sign in through the Mac's default browser: open YouTube Music's sign-in page
//! there, then read the resulting session cookies from that browser's cookie
//! store. Chromium browsers (Arc, Chrome, Brave, Edge, Vivaldi, Opera) are read
//! directly (Keychain asks once); Safari and Firefox go through yt-dlp.
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SIGN_IN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&passive=true&continue=https%3A%2F%2Fmusic.youtube.com%2F";

#[derive(Clone)]
pub enum Kind {
    /// Folder under ~/Library/Application Support, Keychain "<name> Safe Storage" service.
    Chromium { dir: &'static str, keychain: &'static str },
    YtDlp(&'static str),
}

#[derive(Clone)]
pub struct Browser {
    pub name: &'static str,
    pub kind: Kind,
}

/// The browser macOS opens https links with.
pub fn default_browser() -> Browser {
    let plist = dirs::home_dir().unwrap_or_default()
        .join("Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist");
    let bundle = Command::new("plutil").args(["-convert", "json", "-o", "-"]).arg(&plist).output().ok()
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v["LSHandlers"].as_array()?.iter()
            .find(|h| h["LSHandlerURLScheme"] == "https")
            .and_then(|h| h["LSHandlerRoleAll"].as_str().map(str::to_lowercase)))
        .unwrap_or_default();
    let c = |name, dir, keychain| Browser { name, kind: Kind::Chromium { dir, keychain } };
    match bundle.as_str() {
        "company.thebrowser.browser" => c("Arc", "Arc/User Data", "Arc"),
        "com.google.chrome" => c("Chrome", "Google/Chrome", "Chrome"),
        "com.brave.browser" => c("Brave", "BraveSoftware/Brave-Browser", "Brave"),
        "com.microsoft.edgemac" => c("Edge", "Microsoft Edge", "Microsoft Edge"),
        "com.vivaldi.vivaldi" => c("Vivaldi", "Vivaldi", "Vivaldi"),
        "com.operasoftware.opera" => c("Opera", "com.operasoftware.Opera", "Opera"),
        "org.chromium.chromium" => c("Chromium", "Chromium", "Chromium"),
        "org.mozilla.firefox" => Browser { name: "Firefox", kind: Kind::YtDlp("firefox") },
        _ => Browser { name: "Safari", kind: Kind::YtDlp("safari") },
    }
}

/// Open the sign-in page in the default browser.
pub fn open_sign_in() { let _ = Command::new("open").arg(SIGN_IN_URL).status(); }

/// Reads the browser's YouTube cookies; `Ok(Some)` once it holds a signed-in session.
pub struct Reader {
    browser: Browser,
    key: Option<[u8; 16]>,
}

impl Reader {
    pub fn new(browser: Browser) -> Self { Self { browser, key: None } }

    pub fn session(&mut self) -> Result<Option<String>, String> {
        let pairs = match self.browser.kind.clone() {
            Kind::Chromium { dir, keychain } => self.chromium(dir, keychain)?,
            Kind::YtDlp(b) => ytdlp(b)?,
        };
        let signed_in = pairs.iter().any(|(k, _)| k == "SAPISID" || k == "__Secure-3PAPISID");
        Ok(signed_in.then(|| pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")))
    }

    fn chromium(&mut self, dir: &str, keychain: &str) -> Result<Vec<(String, String)>, String> {
        let base = dirs::home_dir().unwrap_or_default().join("Library/Application Support").join(dir);
        let mut profiles: Vec<PathBuf> = std::fs::read_dir(&base)
            .map_err(|_| format!("{} profile folder not found", self.browser.name))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == "Default" || n.starts_with("Profile ")))
            .collect();
        profiles.sort();
        if self.key.is_none() {
            let out = Command::new("security")
                .args(["find-generic-password", "-w", "-s", &format!("{keychain} Safe Storage")])
                .output().map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(format!("Keychain access to “{keychain} Safe Storage” was denied. Click Sign in again and choose Always Allow."));
            }
            let pass = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let mut key = [0u8; 16];
            pbkdf2::pbkdf2_hmac::<sha1::Sha1>(pass.as_bytes(), b"saltysalt", 1003, &mut key);
            self.key = Some(key);
        }
        let key = self.key.unwrap();
        let mut best = Vec::new();
        for p in profiles {
            let db = [p.join("Network/Cookies"), p.join("Cookies")].into_iter().find(|f| f.exists());
            let Some(db) = db else { continue };
            let pairs = read_chromium_db(&db, &key)?;
            if pairs.iter().any(|(k, _)| k == "SAPISID") { return Ok(pairs) }
            if best.is_empty() { best = pairs }
        }
        Ok(best)
    }
}

fn read_chromium_db(db: &Path, key: &[u8; 16]) -> Result<Vec<(String, String)>, String> {
    // The browser keeps the database locked; read a copy.
    let tmp = std::env::temp_dir().join(format!("ytm-lite-cookies-{}.db", std::process::id()));
    std::fs::copy(db, &tmp).map_err(|e| e.to_string())?;
    let q = |sql: &str| Command::new("sqlite3").args(["-readonly", "-separator", "\t"]).arg(&tmp).arg(sql).output();
    let version: u32 = q("select value from meta where key='version'").ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0);
    let rows = q("select host_key, name, hex(encrypted_value), value from cookies where host_key like '%youtube.com' order by length(host_key)");
    let _ = std::fs::remove_file(&tmp);
    let rows = rows.map_err(|e| format!("sqlite3: {e}"))?;
    let mut out = BTreeMap::new();
    for line in String::from_utf8_lossy(&rows.stdout).lines() {
        let f: Vec<&str> = line.splitn(4, '\t').collect();
        if f.len() < 4 { continue }
        let value = if !f[3].is_empty() { Some(f[3].to_string()) } else { decrypt(f[2], key, version) };
        if let Some(v) = value { out.insert(f[1].to_string(), v); }
    }
    Ok(out.into_iter().collect())
}

fn decrypt(hex: &str, key: &[u8; 16], version: u32) -> Option<String> {
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect();
    let mut data = bytes.strip_prefix(b"v10")?.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
        .decrypt_padded_mut::<Pkcs7>(&mut data).ok()?;
    // Chromium 130+ (db version 24) prefixes the value with SHA-256(host).
    let plain = if version >= 24 && plain.len() >= 32 { &plain[32..] } else { plain };
    String::from_utf8(plain.to_vec()).ok()
}

fn ytdlp(browser: &str) -> Result<Vec<(String, String)>, String> {
    let file = std::env::temp_dir().join(format!("ytm-lite-ck-{}.txt", std::process::id()));
    let out = Command::new("yt-dlp")
        .args(["-q", "--no-warnings", "--skip-download", "--flat-playlist", "--cookies-from-browser", browser, "--cookies"])
        .arg(&file)
        .arg("https://music.youtube.com/")
        .output()
        .map_err(|e| format!("yt-dlp not found ({e})"))?;
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    let pairs: Vec<(String, String)> = text.lines()
        .filter(|l| !l.starts_with('#') || l.starts_with("#HttpOnly_"))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 7 && f[0].ends_with("youtube.com")).then(|| (f[5].to_string(), f[6].to_string()))
        })
        .collect();
    if pairs.is_empty() && !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let hint = if browser == "safari" { " Give this app Full Disk Access in System Settings → Privacy & Security." } else { "" };
        return Err(format!("Couldn't read {browser} cookies.{hint} {}", err.lines().last().unwrap_or("")));
    }
    Ok(pairs)
}
