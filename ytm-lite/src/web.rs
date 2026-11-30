//! WebKit front end: a native window whose UI is `ui.html` (glass design),
//! driven by the Rust backend over JSON messages.
//!   JS → Rust:  window.ipc.postMessage(JSON.stringify({cmd, ...}))
//!   Rust → JS:  window.__recv({type, ...})
//! All YouTube Music data, sign-in and audio stay in Rust; the page runs no
//! YouTube code, so the WebKit process stays small.
use crate::audio::Audio;
use crate::{login, lyrics, ytm};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use ytm::{Account, Client, Next, Target, Track};

const HTML: &str = include_str!("ui.html");

pub enum Ev {
    Ipc(String),
    Js(String),
    Cookie(String),
    LoggedIn(Client, Vec<Account>),
    LoginError(String),
    Next(String, Next),
}

#[derive(Clone, Copy, PartialEq)]
enum Repeat { Off, All, One }

struct Core {
    proxy: EventLoopProxy<Ev>,
    client: Option<Client>,
    accounts: Vec<Account>,
    waiting: Option<Arc<AtomicBool>>,
    browser: login::Browser,

    queue: Vec<Track>,
    unshuffled: Option<Vec<Track>>,
    idx: Option<usize>,
    source: String,
    shuffle: bool,
    repeat: Repeat,
    autoplay: bool,
    liked: HashSet<String>,
    next_for: Option<String>,
    prefetched: Option<String>,
    audio: Audio,
    cookie_file: Arc<Mutex<Option<PathBuf>>>,
    queue_ver: u64,
    last_player: String,
    sent_queue_ver: u64,
}

fn config_dir() -> PathBuf { dirs::config_dir().unwrap_or_default().join("ytm-lite") }

fn write_private(name: &str, data: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let p = config_dir().join(name);
    std::fs::create_dir_all(config_dir()).ok()?;
    std::fs::write(&p, data).ok()?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).ok()?;
    Some(p)
}

fn netscape(cookie: &str) -> String {
    let mut s = String::from("# Netscape HTTP Cookie File\n");
    for (k, v) in ytm::cookie_pairs(cookie) {
        s += &format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{k}\t{v}\n");
    }
    s
}

fn bare_track(id: String) -> Track {
    Track { video_id: id, title: String::new(), artist: String::new(), album: String::new(),
        duration: String::new(), secs: 0, thumb: None, explicit: false }
}

impl Core {
    fn send(&self, v: Value) { let _ = self.proxy.send_event(Ev::Js(v.to_string())); }

    fn spawn(&self, f: impl FnOnce() -> Value + Send + 'static) {
        let p = self.proxy.clone();
        std::thread::spawn(move || { let _ = p.send_event(Ev::Js(f().to_string())); });
    }

    fn error(&self, e: impl ToString) { self.send(json!({ "type": "error", "msg": e.to_string() })) }

    // ----- sign-in -----

    fn login(&self, cookie: String) {
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            let ev = match Client::new(&cookie) {
                Err(e) => Ev::LoginError(e),
                Ok(mut c) => {
                    let accounts = c.accounts();
                    if accounts.is_empty() {
                        Ev::LoginError("Couldn't reach YouTube Music with this session.".into())
                    } else {
                        let saved = std::fs::read_to_string(config_dir().join("authuser")).ok().and_then(|s| s.trim().parse().ok());
                        c.authuser = match saved.filter(|i: &u32| accounts.iter().any(|a| a.index == *i)) {
                            Some(i) => i,
                            None => c.best_account(&accounts),
                        };
                        Ev::LoggedIn(c, accounts)
                    }
                }
            };
            let _ = p.send_event(ev);
        });
    }

    fn browser_login(&mut self) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.waiting = Some(cancel.clone());
        let (browser, p) = (self.browser.clone(), self.proxy.clone());
        std::thread::spawn(move || {
            let mut reader = login::Reader::new(browser);
            let mut opened = false;
            for _ in 0..100 {
                if cancel.load(Ordering::Relaxed) { return }
                match reader.session() {
                    Ok(Some(c)) => { let _ = p.send_event(Ev::Cookie(c)); return }
                    Ok(None) => {}
                    Err(e) => { let _ = p.send_event(Ev::LoginError(e)); return }
                }
                if !opened { login::open_sign_in(); opened = true }
                std::thread::sleep(Duration::from_secs(3));
            }
            let _ = p.send_event(Ev::LoginError("Timed out waiting for sign-in.".into()));
        });
    }

    fn on_login(&mut self, c: Client, accounts: Vec<Account>) {
        write_private("cookie", c.cookie());
        write_private("authuser", &c.authuser.to_string());
        *self.cookie_file.lock().unwrap() = write_private("cookies.txt", &netscape(c.cookie()));
        self.send(json!({ "type": "ready", "accounts": accounts, "current": c.authuser }));
        self.client = Some(c);
        self.accounts = accounts;
        // Test hook: YTM_TEST_PLAY=<videoId> starts a radio right after sign-in.
        if let Ok(id) = std::env::var("YTM_TEST_PLAY") {
            self.queue = vec![bare_track(id)];
            self.source = "Test".into();
            self.play_index(0);
        }
    }

    // ----- playback -----

    fn current(&self) -> Option<&Track> { self.idx.and_then(|i| self.queue.get(i)) }

    fn queue_changed(&mut self) { self.queue_ver += 1 }

    fn play_index(&mut self, i: usize) {
        if let Some(t) = self.queue.get(i) {
            self.idx = Some(i);
            self.audio.load(&t.video_id);
            self.prefetched = None;
            self.queue_changed();
        }
    }

    fn next(&mut self, user: bool) {
        let Some(i) = self.idx else { return };
        if self.repeat == Repeat::One && !user { return self.play_index(i) }
        if i + 1 < self.queue.len() { self.play_index(i + 1) }
        else if self.repeat == Repeat::All && !self.queue.is_empty() { self.play_index(0) }
    }

    fn prev(&mut self) {
        let pos = self.audio.state.lock().unwrap().pos;
        match self.idx {
            Some(i) if pos < 3.0 && i > 0 => self.play_index(i - 1),
            Some(_) => self.audio.seek(0.0),
            None => {}
        }
    }

    fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        let cur = self.current().cloned();
        if on {
            self.unshuffled = Some(self.queue.clone());
            let start = self.idx.map_or(0, |i| i + 1).min(self.queue.len());
            shuffle(&mut self.queue[start..]);
        } else if let Some(orig) = self.unshuffled.take() {
            self.queue = orig;
            self.idx = cur.and_then(|c| self.queue.iter().position(|t| *t == c));
        }
        self.prefetched = None;
        self.queue_changed();
    }

    fn tick(&mut self) {
        let st = self.audio.state.lock().unwrap().clone();
        if st.ended { self.audio.state.lock().unwrap().ended = false; self.next(false) }
        if let Some(e) = self.audio.state.lock().unwrap().error.take() { self.error(e) }
        let cur = self.current().cloned();
        if let Some(t) = &cur {
            if self.next_for.as_ref() != Some(&t.video_id) {
                self.next_for = Some(t.video_id.clone());
                if let Some(c) = self.client.clone() {
                    let (p, id) = (self.proxy.clone(), t.video_id.clone());
                    std::thread::spawn(move || if let Ok(n) = c.next(&id) { let _ = p.send_event(Ev::Next(id, n)); });
                }
            }
        }
        if st.pos > 5.0 {
            if let Some(n) = self.idx.and_then(|i| self.queue.get(i + 1)) {
                if self.prefetched.as_ref() != Some(&n.video_id) {
                    self.prefetched = Some(n.video_id.clone());
                    self.audio.prefetch(&n.video_id);
                }
            }
        }
        if self.sent_queue_ver != self.queue_ver {
            self.sent_queue_ver = self.queue_ver;
            self.send(json!({ "type": "queue", "queue": self.queue, "idx": self.idx, "source": self.source }));
        }
        let dur = if st.dur > 0.0 { st.dur } else { cur.as_ref().map_or(0.0, |t| t.secs as f64) };
        let player = json!({ "type": "player", "pos": (st.pos * 4.0).round() / 4.0, "dur": dur, "paused": st.paused,
            "loading": st.loading, "shuffle": self.shuffle, "autoplay": self.autoplay,
            "repeat": match self.repeat { Repeat::Off => "off", Repeat::All => "all", Repeat::One => "one" },
            "liked": cur.as_ref().is_some_and(|t| self.liked.contains(&t.video_id)) }).to_string();
        if player != self.last_player {
            self.last_player = player.clone();
            let _ = self.proxy.send_event(Ev::Js(player));
        }
    }

    fn on_next(&mut self, id: String, n: Next) {
        if let (Some(i), Some(first)) = (self.idx, n.tracks.first()) {
            if self.queue[i].video_id == id && self.queue[i].title.is_empty() { self.queue[i] = first.clone(); self.queue_changed() }
        }
        let near_end = self.idx.is_some_and(|i| self.queue.len() - i <= 3);
        if self.autoplay && near_end && self.current().is_some_and(|c| c.video_id == id) {
            let have: HashSet<String> = self.queue.iter().map(|t| t.video_id.clone()).collect();
            self.queue.extend(n.tracks.iter().filter(|t| !have.contains(&t.video_id)).cloned());
            self.queue_changed();
        }
        self.send(json!({ "type": "next", "id": id, "related": n.related }));
    }

    // ----- commands from the page -----

    fn handle(&mut self, msg: &str, window: &tao::window::Window) {
        let Ok(m) = serde_json::from_str::<Value>(msg) else { return };
        let cmd = m["cmd"].as_str().unwrap_or("");
        let track = || serde_json::from_value::<Track>(m["track"].clone()).ok();
        match cmd {
            "init" => {
                self.send(json!({ "type": "boot", "browser": self.browser.name }));
                match std::fs::read_to_string(config_dir().join("cookie")) {
                    Ok(c) => self.login(c),
                    Err(_) => self.send(json!({ "type": "signedout" })),
                }
            }
            "drag" => { let _ = window.drag_window(); }
            "login_browser" => self.browser_login(),
            "login_cancel" => if let Some(w) = self.waiting.take() { w.store(true, Ordering::Relaxed) },
            "login_reopen" => login::open_sign_in(),
            "login_cookie" => self.login(m["cookie"].as_str().unwrap_or("").to_string()),
            "logout" => {
                for f in ["cookie", "cookies.txt", "authuser"] { let _ = std::fs::remove_file(config_dir().join(f)); }
                self.client = None;
                self.send(json!({ "type": "signedout" }));
            }
            "switch_account" => if let Some(mut c) = self.client.clone() {
                c.authuser = m["index"].as_u64().unwrap_or(0) as u32;
                let a = std::mem::take(&mut self.accounts);
                self.on_login(c, a);
            },
            "open" | "more" => {
                let Some(c) = self.client.clone() else { return };
                let key = m["key"].clone();
                let more = cmd == "more";
                let (target, ep, tok) = (m["target"].clone(), m["ep"].as_str().unwrap_or("").to_string(), m["tok"].as_str().unwrap_or("").to_string());
                self.spawn(move || {
                    let r = if more { c.more(&ep, &tok) } else {
                        match serde_json::from_value::<Target>(target) { Ok(t) => c.open(&t), Err(e) => Err(e.to_string()) }
                    };
                    match r {
                        Ok(p) => json!({ "type": if more { "more" } else { "page" }, "key": key, "page": p }),
                        Err(e) => json!({ "type": "error", "msg": e, "key": key }),
                    }
                });
            }
            "play" => {
                let list: Vec<Track> = serde_json::from_value(m["tracks"].clone()).unwrap_or_default();
                if list.is_empty() { return }
                self.queue = list;
                self.source = m["source"].as_str().unwrap_or("").into();
                self.unshuffled = None;
                if m["shuffle"].as_bool() == Some(true) {
                    self.idx = None;
                    self.set_shuffle(true);
                    self.play_index(0);
                } else {
                    self.shuffle = false;
                    self.play_index(m["index"].as_u64().unwrap_or(0) as usize);
                }
            }
            "radio" | "song" => {
                let t = if cmd == "song" { bare_track(m["id"].as_str().unwrap_or("").into()) } else { match track() { Some(t) => t, None => return } };
                self.source = if t.title.is_empty() { "Radio".into() } else { format!("{} radio", t.title) };
                self.queue = vec![t];
                self.unshuffled = None;
                self.shuffle = false;
                self.play_index(0);
            }
            "playnext" => if let Some(t) = track() {
                let at = self.idx.map_or(0, |i| i + 1);
                self.queue.insert(at, t);
                if self.idx.is_none() { self.play_index(0) }
                self.prefetched = None;
                self.queue_changed();
            },
            "enqueue" => if let Some(t) = track() {
                self.queue.push(t);
                if self.idx.is_none() { self.play_index(self.queue.len() - 1) }
                self.queue_changed();
            },
            "jump" => self.play_index(m["index"].as_u64().unwrap_or(0) as usize),
            "remove" => {
                let i = m["index"].as_u64().unwrap_or(0) as usize;
                if i < self.queue.len() && Some(i) != self.idx {
                    self.queue.remove(i);
                    if let Some(c) = self.idx { if i < c { self.idx = Some(c - 1) } }
                    self.prefetched = None;
                    self.queue_changed();
                }
            }
            "toggle" => self.audio.toggle_pause(),
            "next" => self.next(true),
            "prev" => self.prev(),
            "seek" => self.audio.seek(m["t"].as_f64().unwrap_or(0.0)),
            "volume" => { let v = m["v"].as_f64().unwrap_or(0.8) as f32; self.audio.volume(v * v) }
            "shuffle" => { let s = !self.shuffle; self.set_shuffle(s) }
            "repeat" => self.repeat = match self.repeat { Repeat::Off => Repeat::All, Repeat::All => Repeat::One, Repeat::One => Repeat::Off },
            "autoplay" => self.autoplay = !self.autoplay,
            "warm" => if let Some(id) = m["id"].as_str() { self.audio.prefetch(id) },
            "like" | "dislike" => {
                let Some(id) = m["id"].as_str().map(String::from).or_else(|| self.current().map(|t| t.video_id.clone())) else { return };
                let Some(c) = self.client.clone() else { return };
                if cmd == "like" {
                    let on = m["on"].as_bool().unwrap_or(!self.liked.contains(&id));
                    if on { self.liked.insert(id.clone()); } else { self.liked.remove(&id); }
                    self.spawn(move || match c.rate(&id, on) { Ok(()) => json!({ "type": "noop" }), Err(e) => json!({ "type": "error", "msg": e }) });
                } else {
                    self.liked.remove(&id);
                    if self.current().is_some_and(|t| t.video_id == id) { self.next(true) }
                    self.spawn(move || match c.dislike(&id) { Ok(()) => json!({ "type": "noop" }), Err(e) => json!({ "type": "error", "msg": e }) });
                }
            }
            "create_playlist" => if let Some(c) = self.client.clone() {
                let title = m["title"].as_str().unwrap_or("New playlist").to_string();
                self.spawn(move || match c.create_playlist(&title) {
                    Ok(()) => json!({ "type": "reload", "key": "library" }),
                    Err(e) => json!({ "type": "error", "msg": e }),
                });
            },
            "lyrics" => {
                let Some(t) = self.current().cloned() else { return };
                let c = self.client.clone();
                self.spawn(move || {
                    let l = lyrics::fetch(&t.artist, &t.title, t.secs).or_else(|| {
                        let c = c?;
                        let n = c.next(&t.video_id).ok()?;
                        let text = c.lyrics(&n.lyrics?).ok()??;
                        Some(lyrics::Lyrics { lines: text.lines().map(|l| (0.0, l.to_string())).collect(), synced: false })
                    });
                    match l {
                        Some(l) => json!({ "type": "lyrics", "id": t.video_id, "synced": l.synced, "lines": l.lines }),
                        None => json!({ "type": "lyrics", "id": t.video_id, "lines": [] }),
                    }
                });
            }
            "copy" => if let Some(text) = m["text"].as_str() {
                use std::io::Write;
                if let Ok(mut p) = std::process::Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                    if let Some(i) = p.stdin.as_mut() { let _ = i.write_all(text.as_bytes()); }
                    let _ = p.wait();
                }
            },
            _ => {}
        }
    }
}

fn shuffle<T>(v: &mut [T]) {
    let mut s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    for i in (1..v.len()).rev() {
        s ^= s << 13; s ^= s >> 7; s ^= s << 17;
        v.swap(i, (s % (i as u64 + 1)) as usize);
    }
}

pub fn run() {
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title("RustTube Music")
        .with_inner_size(tao::dpi::LogicalSize::new(1440.0, 920.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(1080.0, 680.0));
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::WindowBuilderExtMacOS;
        wb = wb.with_titlebar_transparent(true).with_fullsize_content_view(true).with_title_hidden(true);
    }
    let window = wb.build(&event_loop).expect("window");

    let ipc_proxy = proxy.clone();
    let webview = wry::WebViewBuilder::new()
        .with_html(HTML)
        .with_initialization_script(&format!(
            "document.addEventListener('DOMContentLoaded',()=>{{const s=document.createElement('style');s.textContent={};document.head.appendChild(s)}})",
            serde_json::to_string(&std::env::var("YTM_EXTRA_CSS").unwrap_or_default()).unwrap()))
        .with_initialization_script(&std::env::var("YTM_EXTRA_JS").unwrap_or_default())
        .with_ipc_handler(move |req: wry::http::Request<String>| { let _ = ipc_proxy.send_event(Ev::Ipc(req.body().clone())); })
        .with_devtools(cfg!(debug_assertions))
        .build(&window)
        .expect("webview");

    let cookie_file = Arc::new(Mutex::new(None));
    let rp = proxy.clone();
    let audio = Audio::new(cookie_file.clone(), move || { let _ = rp.send_event(Ev::Js(String::new())); });
    audio.volume(0.64);
    let mut core = Core {
        proxy: proxy.clone(), client: None, accounts: vec![], waiting: None, browser: login::default_browser(),
        queue: vec![], unshuffled: None, idx: None, source: String::new(), shuffle: false, repeat: Repeat::Off,
        autoplay: true, liked: HashSet::new(), next_for: None, prefetched: None, audio, cookie_file,
        queue_ver: 0, last_player: String::new(), sent_queue_ver: 0,
    };
    let mut last_tick = Instant::now();
    let debug = std::env::var_os("YTM_DEBUG").is_some();

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250));
        match event {
            Event::UserEvent(Ev::Ipc(msg)) => {
                if debug { eprintln!("JS→ {}", msg.chars().take(140).collect::<String>()) }
                core.handle(&msg, &window)
            }
            Event::UserEvent(Ev::Js(js)) => {
                if !js.is_empty() {
                    if debug && !js.starts_with("{\"type\":\"player\"") { eprintln!("→JS {}", js.chars().take(140).collect::<String>()) }
                    let _ = webview.evaluate_script(&format!("window.__recv({js})"));
                }
            }
            Event::UserEvent(Ev::Cookie(c)) => { core.waiting = None; core.login(c) }
            Event::UserEvent(Ev::LoggedIn(c, a)) => core.on_login(c, a),
            Event::UserEvent(Ev::LoginError(e)) => { core.waiting = None; core.send(json!({ "type": "loginerror", "msg": e })) }
            Event::UserEvent(Ev::Next(id, n)) => core.on_next(id, n),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {}
            _ => {}
        }
        if last_tick.elapsed() >= Duration::from_millis(250) {
            last_tick = Instant::now();
            core.tick();
        }
    });
}
