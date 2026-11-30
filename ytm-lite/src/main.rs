mod audio;
mod icons;
mod images;
mod login;
mod lyrics;
mod web;
mod ytm;

use audio::Audio;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontFamily, FontId, Key, Rect, RichText, Rounding, Sense, Stroke};
use icons::Icon;
use images::Images;
use lyrics::Lyrics;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use ytm::{Account, Body, Client, Item, Next, Page, Section, Target, Track};

// YouTube Music palette.
const BG: Color32 = Color32::from_rgb(3, 3, 3);
const BAR: Color32 = Color32::from_rgb(33, 33, 33);
const HOVER: Color32 = Color32::from_rgb(40, 40, 40);
const CHIP: Color32 = Color32::from_rgb(41, 41, 41);
const DIM: Color32 = Color32::from_rgb(170, 170, 170);
const RED: Color32 = Color32::from_rgb(255, 0, 0);
const CARD_H: f32 = 180.0;

const LIBRARY_TABS: &[(&str, &str)] = &[
    ("Playlists", "FEmusic_liked_playlists"),
    ("Songs", "FEmusic_liked_videos"),
    ("Albums", "FEmusic_liked_albums"),
    ("Artists", "FEmusic_library_corpus_track_artists"),
    ("Subscriptions", "FEmusic_library_corpus_artists"),
    ("History", "FEmusic_history"),
];

fn browse(id: &str) -> Target { Target::Browse { id: id.into(), params: None } }
fn bold(size: f32) -> FontId { FontId::new(size, FontFamily::Name("bold".into())) }
fn black(size: f32) -> FontId { FontId::new(size, FontFamily::Name("black".into())) }

enum Msg {
    Cookie(String),
    LoggedIn(Client, Vec<Account>),
    Page(Target, Result<Page, String>),
    More(Target, Result<Page, String>),
    Reload(Target),
    Next(String, Next),
    Lyrics(String, Option<Lyrics>),
    Error(String),
}

#[derive(Clone, PartialEq)]
enum View {
    Page(Target),
    Library(usize),
    Player,
}

enum Action {
    Play(Vec<Track>, usize, String),
    PlayItem(Item, String),
    Shuffle(Vec<Track>, String),
    Radio(Track),
    PlayNext(Track),
    Enqueue(Track),
    Jump(usize),
    Remove(usize),
    Open(Target),
    View(View),
    Like(String, bool),
    Dislike(String),
    CreatePlaylist(String),
    SwitchAccount(u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Repeat { Off, All, One }

#[derive(Clone, Copy, PartialEq)]
enum PlayerTab { UpNext, Lyrics, Related }

struct Slot {
    page: Option<Page>,
    loading_more: bool,
}

struct App {
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    client: Option<Client>,
    accounts: Vec<Account>,
    cookie_input: String,
    logging_in: bool,
    browser: login::Browser,
    waiting: Option<Arc<AtomicBool>>,
    error: Option<String>,

    pages: HashMap<Target, Slot>,
    view: View,
    back: Vec<View>,
    fwd: Vec<View>,
    search_q: String,
    focus_search: bool,
    new_playlist: Option<String>,
    carousels: HashMap<egui::Id, (f32, f32)>,
    scroll_to: HashMap<egui::Id, f32>,
    hover: Option<(String, std::time::Instant)>,
    warmed: HashSet<String>,

    queue: Vec<Track>,
    unshuffled: Option<Vec<Track>>,
    idx: Option<usize>,
    source: String,
    shuffle: bool,
    repeat: Repeat,
    autoplay: bool,
    liked: HashSet<String>,
    disliked: HashSet<String>,
    prefetched: Option<String>,
    next_for: Option<String>,
    next_info: Option<(String, Next)>,
    audio: Audio,
    cookie_file: Arc<Mutex<Option<PathBuf>>>,
    volume: f32,

    images: Images,
    tab: PlayerTab,
    lyrics: Option<(String, Option<Lyrics>)>,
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

fn saved_authuser() -> Option<u32> {
    std::fs::read_to_string(config_dir().join("authuser")).ok()?.trim().parse().ok()
}

/// yt-dlp wants a Netscape cookie file.
fn netscape(cookie: &str) -> String {
    let mut s = String::from("# Netscape HTTP Cookie File\n");
    for (k, v) in ytm::cookie_pairs(cookie) {
        s += &format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{k}\t{v}\n");
    }
    s
}

fn fmt(t: f64) -> String { format!("{}:{:02}", t as u64 / 60, t as u64 % 60) }

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        style(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let cookie_file = Arc::new(Mutex::new(None));
        let ctx = cc.egui_ctx.clone();
        let audio = Audio::new(cookie_file.clone(), move || ctx.request_repaint());
        audio.volume(0.64);
        let mut app = Self {
            tx, rx, client: None, accounts: vec![], cookie_input: String::new(), logging_in: false,
            browser: login::default_browser(), waiting: None, error: None,
            pages: HashMap::new(), view: View::Page(browse("FEmusic_home")), back: vec![], fwd: vec![],
            search_q: String::new(), focus_search: false, new_playlist: None, carousels: HashMap::new(), scroll_to: HashMap::new(), hover: None, warmed: HashSet::new(),
            queue: vec![], unshuffled: None, idx: None, source: String::new(), shuffle: false, repeat: Repeat::Off,
            autoplay: true, liked: HashSet::new(), disliked: HashSet::new(), prefetched: None, next_for: None, next_info: None,
            audio, cookie_file, volume: 0.8,
            images: Images::new(&cc.egui_ctx), tab: PlayerTab::UpNext, lyrics: None,
        };
        if let Ok(c) = std::fs::read_to_string(config_dir().join("cookie")) {
            app.login(c, &cc.egui_ctx);
        }
        app
    }

    fn spawn(&self, ctx: &egui::Context, f: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || { let _ = tx.send(f()); ctx.request_repaint(); });
    }

    fn login(&mut self, cookie: String, ctx: &egui::Context) {
        self.logging_in = true;
        self.spawn(ctx, move || {
            let mut c = match Client::new(&cookie) { Ok(c) => c, Err(e) => return Msg::Error(e) };
            let accounts = c.accounts();
            if accounts.is_empty() { return Msg::Error("Couldn't reach YouTube Music with this session.".into()) }
            // Use the saved account, else the one that actually has a YouTube Music library.
            c.authuser = match saved_authuser().filter(|i| accounts.iter().any(|a| a.index == *i)) {
                Some(i) => i,
                None => c.best_account(&accounts),
            };
            Msg::LoggedIn(c, accounts)
        });
    }

    fn on_login(&mut self, c: Client, accounts: Vec<Account>, ctx: &egui::Context) {
        write_private("cookie", c.cookie());
        write_private("authuser", &c.authuser.to_string());
        *self.cookie_file.lock().unwrap() = write_private("cookies.txt", &netscape(c.cookie()));
        self.client = Some(c);
        self.accounts = accounts;
        self.pages.clear();
        self.ensure(&browse("FEmusic_liked_playlists"), ctx);
        self.ensure(&browse("FEmusic_home"), ctx);
    }

    fn account(&self) -> Option<&Account> {
        let i = self.client.as_ref()?.authuser;
        self.accounts.iter().find(|a| a.index == i)
    }

    fn logout(&mut self) {
        for f in ["cookie", "cookies.txt", "authuser"] { let _ = std::fs::remove_file(config_dir().join(f)); }
        self.client = None;
        self.pages.clear();
    }

    /// Start loading a page if it isn't cached.
    fn ensure(&mut self, t: &Target, ctx: &egui::Context) {
        if self.pages.contains_key(t) || matches!(t, Target::Song { .. }) { return }
        let Some(c) = self.client.clone() else { return };
        self.pages.insert(t.clone(), Slot { page: None, loading_more: false });
        let t = t.clone();
        self.spawn(ctx, move || { let r = c.open(&t); Msg::Page(t, r) });
    }

    fn load_more(&mut self, t: &Target, ep: String, tok: String, ctx: &egui::Context) {
        let Some(c) = self.client.clone() else { return };
        let t = t.clone();
        self.spawn(ctx, move || { let r = c.more(&ep, &tok); Msg::More(t, r) });
    }

    fn go(&mut self, v: View, ctx: &egui::Context) {
        if v == self.view { return }
        match &v {
            View::Page(t) => self.ensure(t, ctx),
            View::Library(i) => self.ensure(&browse(LIBRARY_TABS[*i].1), ctx),
            View::Player => {}
        }
        self.back.push(std::mem::replace(&mut self.view, v));
        self.fwd.clear();
    }

    /// Start loading a song the pointer rests on, so clicking it plays at once.
    fn note_hover(&mut self, id: String, ctx: &egui::Context) {
        match &self.hover {
            Some((h, t)) if *h == id => {
                if t.elapsed() >= Duration::from_millis(200) && !self.warmed.contains(&id) {
                    if self.warmed.len() > 64 { self.warmed.clear() }
                    self.warmed.insert(id.clone());
                    self.audio.prefetch(&id);
                }
            }
            _ => {
                self.hover = Some((id, std::time::Instant::now()));
                ctx.request_repaint_after(Duration::from_millis(220));
            }
        }
    }

    fn current(&self) -> Option<&Track> { self.idx.and_then(|i| self.queue.get(i)) }

    fn play_index(&mut self, i: usize) {
        if let Some(t) = self.queue.get(i) {
            self.idx = Some(i);
            self.audio.load(&t.video_id);
            self.prefetched = None;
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
            let start = self.idx.map_or(0, |i| i + 1);
            let n = self.queue.len();
            shuffle(&mut self.queue[start.min(n)..]);
        } else if let Some(orig) = self.unshuffled.take() {
            self.queue = orig;
            self.idx = cur.and_then(|c| self.queue.iter().position(|t| *t == c));
        }
        self.prefetched = None;
    }

    fn act(&mut self, a: Action, ctx: &egui::Context) {
        match a {
            Action::Play(list, i, src) => {
                self.queue = list;
                self.source = src;
                self.unshuffled = None;
                self.shuffle = false;
                self.play_index(i);
            }
            Action::PlayItem(item, src) => {
                if let Some(t) = item.track { self.act(Action::Radio(t), ctx); self.source = src; }
                else { self.act(Action::Open(item.target), ctx) }
            }
            Action::Shuffle(list, src) => {
                if list.is_empty() { return }
                self.queue = list;
                self.source = src;
                self.idx = None;
                self.set_shuffle(true);
                self.play_index(0);
            }
            Action::Radio(t) => {
                self.source = if t.title.is_empty() { "Radio".into() } else { format!("{} radio", t.title) };
                self.queue = vec![t];
                self.unshuffled = None;
                self.play_index(0);
            }
            Action::PlayNext(t) => {
                let at = self.idx.map_or(0, |i| i + 1);
                self.queue.insert(at, t);
                if self.idx.is_none() { self.play_index(0) }
                self.prefetched = None;
            }
            Action::Enqueue(t) => {
                self.queue.push(t);
                if self.idx.is_none() { self.play_index(self.queue.len() - 1) }
            }
            Action::Jump(i) => self.play_index(i),
            Action::Remove(i) => {
                self.queue.remove(i);
                if let Some(c) = self.idx { if i < c { self.idx = Some(c - 1) } }
                self.prefetched = None;
            }
            Action::Open(Target::Song { id }) => {
                let t = Track { video_id: id, title: String::new(), artist: String::new(), album: String::new(),
                    duration: String::new(), secs: 0, thumb: None, explicit: false };
                self.act(Action::Radio(t), ctx)
            }
            Action::Open(t) => self.go(View::Page(t), ctx),
            Action::View(v) => self.go(v, ctx),
            Action::Like(id, on) => {
                self.disliked.remove(&id);
                if on { self.liked.insert(id.clone()); } else { self.liked.remove(&id); }
                if let Some(c) = self.client.clone() {
                    self.spawn(ctx, move || c.rate(&id, on).err().map(Msg::Error).unwrap_or(Msg::Error(String::new())));
                }
            }
            Action::Dislike(id) => {
                self.liked.remove(&id);
                self.disliked.insert(id.clone());
                if self.current().is_some_and(|t| t.video_id == id) { self.next(true) }
                if let Some(c) = self.client.clone() {
                    self.spawn(ctx, move || c.dislike(&id).err().map(Msg::Error).unwrap_or(Msg::Error(String::new())));
                }
            }
            Action::CreatePlaylist(title) => {
                if let Some(c) = self.client.clone() {
                    self.spawn(ctx, move || match c.create_playlist(&title) {
                        Ok(()) => Msg::Reload(browse("FEmusic_liked_playlists")),
                        Err(e) => Msg::Error(e),
                    });
                }
            }
            Action::SwitchAccount(i) => {
                if let Some(mut c) = self.client.clone() {
                    c.authuser = i;
                    let accounts = std::mem::take(&mut self.accounts);
                    self.back.clear();
                    self.fwd.clear();
                    self.view = View::Page(browse("FEmusic_home"));
                    self.on_login(c, accounts, ctx);
                }
            }
        }
    }

    fn handle_msgs(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Cookie(c) => { self.waiting = None; self.login(c, ctx) }
                Msg::LoggedIn(c, a) => { self.logging_in = false; self.error = None; self.on_login(c, a, ctx) }
                Msg::Page(t, Ok(p)) => { self.pages.insert(t, Slot { page: Some(p), loading_more: false }); }
                Msg::Page(t, Err(e)) => { self.pages.remove(&t); self.error = Some(e) }
                Msg::Reload(t) => { self.pages.remove(&t); self.ensure(&t, ctx) }
                Msg::More(t, r) => if let Some(slot) = self.pages.get_mut(&t) {
                    slot.loading_more = false;
                    match (r, slot.page.as_mut()) {
                        (Ok(more), Some(p)) => ytm::merge(p, more),
                        (Err(e), Some(p)) => { p.cont = None; self.error = Some(e) }
                        _ => {}
                    }
                },
                Msg::Next(id, n) => {
                    if let (Some(i), Some(first)) = (self.idx, n.tracks.first()) {
                        if self.queue[i].video_id == id && self.queue[i].title.is_empty() { self.queue[i] = first.clone() }
                    }
                    let near_end = self.idx.is_some_and(|i| self.queue.len() - i <= 3);
                    if self.autoplay && near_end && self.current().is_some_and(|c| c.video_id == id) {
                        let have: HashSet<String> = self.queue.iter().map(|t| t.video_id.clone()).collect();
                        self.queue.extend(n.tracks.iter().filter(|t| !have.contains(&t.video_id)).cloned());
                    }
                    self.next_info = Some((id, n));
                }
                Msg::Lyrics(id, l) => self.lyrics = Some((id, l)),
                Msg::Error(e) => { self.logging_in = false; self.waiting = None; if !e.is_empty() { self.error = Some(e) } }
            }
        }
    }

    fn tick_playback(&mut self, ctx: &egui::Context) {
        let (ended, pos, err) = {
            let mut s = self.audio.state.lock().unwrap();
            (std::mem::take(&mut s.ended), s.pos, s.error.take())
        };
        if let Some(e) = err { self.error = Some(e) }
        if ended { self.next(false) }
        let cur = self.current().cloned();
        if let Some(t) = &cur {
            if self.next_for.as_ref() != Some(&t.video_id) {
                self.next_for = Some(t.video_id.clone());
                if let Some(c) = self.client.clone() {
                    let id = t.video_id.clone();
                    self.spawn(ctx, move || c.next(&id).map(|n| Msg::Next(id, n)).unwrap_or_else(Msg::Error));
                }
            }
        }
        if pos > 5.0 {
            if let Some(n) = self.idx.and_then(|i| self.queue.get(i + 1)) {
                if self.prefetched.as_ref() != Some(&n.video_id) {
                    self.prefetched = Some(n.video_id.clone());
                    self.audio.prefetch(&n.video_id);
                }
            }
        }
        if self.view == View::Player && self.tab == PlayerTab::Lyrics {
            if let (Some(t), Some((nid, n))) = (&cur, &self.next_info) {
                if *nid == t.video_id && self.lyrics.as_ref().map(|l| &l.0) != Some(&t.video_id) {
                    self.lyrics = Some((t.video_id.clone(), None));
                    let (t, ly, c) = (t.clone(), n.lyrics.clone(), self.client.clone());
                    self.spawn(ctx, move || {
                        let l = lyrics::fetch(&t.artist, &t.title, t.secs).or_else(|| {
                            let text = c?.lyrics(&ly?).ok()??;
                            Some(Lyrics { lines: text.lines().map(|l| (0.0, l.to_string())).collect(), synced: false })
                        });
                        Msg::Lyrics(t.video_id.clone(), l)
                    });
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() { return }
        let pos = self.audio.state.lock().unwrap().pos;
        let (space, k, j, l, n, p, slash, reload) = ctx.input(|i| (i.key_pressed(Key::Space), i.key_pressed(Key::K), i.key_pressed(Key::J),
            i.key_pressed(Key::L), i.modifiers.shift && i.key_pressed(Key::N), i.modifiers.shift && i.key_pressed(Key::P),
            i.key_pressed(Key::Slash), i.modifiers.command && i.key_pressed(Key::R)));
        if space || k { self.audio.toggle_pause() }
        if j { self.audio.seek((pos - 10.0).max(0.0)) }
        if l { self.audio.seek(pos + 10.0) }
        if n { self.next(true) }
        if p { self.prev() }
        if slash { self.focus_search = true }
        if reload {
            let t = match &self.view { View::Page(t) => Some(t.clone()), View::Library(i) => Some(browse(LIBRARY_TABS[*i].1)), _ => None };
            if let Some(t) = t { self.pages.remove(&t); self.ensure(&t, ctx) }
        }
    }
}

// ---------- UI ----------

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.handle_msgs(ctx);
        self.images.tick(ctx);
        if self.client.is_none() {
            egui::CentralPanel::default().frame(egui::Frame::none().fill(BG).inner_margin(24.0)).show(ctx, |ui| self.login_ui(ui));
            return;
        }
        self.tick_playback(ctx);
        self.shortcuts(ctx);
        let mut acts = Vec::new();

        egui::TopBottomPanel::bottom("player").exact_height(72.0)
            .frame(egui::Frame::none().fill(BAR))
            .show(ctx, |ui| self.player_bar(ui, &mut acts));

        egui::SidePanel::left("nav").exact_width(240.0).resizable(false)
            .frame(egui::Frame::none().fill(BG).inner_margin(egui::Margin { left: 8.0, right: 8.0, top: 10.0, bottom: 0.0 })
                .stroke(Stroke::new(1.0_f32, Color32::from_gray(28))))
            .show(ctx, |ui| self.sidebar(ui, &mut acts));

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG))
            .show(ctx, |ui| {
                gradient(ui);
                egui::TopBottomPanel::top("top").exact_height(64.0).show_separator_line(false)
                    .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(56.0, 12.0)))
                    .show_inside(ui, |ui| self.top_bar(ui, &mut acts));
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().inner_margin(egui::Margin { left: 56.0, right: 40.0, top: 4.0, bottom: 0.0 }))
                    .show_inside(ui, |ui| {
                        if let Some(e) = self.error.clone() {
                            ui.horizontal(|ui| {
                                ui.colored_label(Color32::from_rgb(255, 120, 120), e);
                                if ui.small_button("✕").clicked() { self.error = None }
                            });
                        }
                        match self.view.clone() {
                            View::Page(t) => self.page(ui, &t, &mut acts),
                            View::Library(i) => {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    for (j, (label, _)) in LIBRARY_TABS.iter().enumerate() {
                                        if chip(ui, label, i == j).clicked() { acts.push(Action::View(View::Library(j))) }
                                    }
                                });
                                ui.add_space(20.0);
                                self.page(ui, &browse(LIBRARY_TABS[i].1), &mut acts);
                            }
                            View::Player => self.player_page(ui, &mut acts),
                        }
                    });
            });

        for a in acts { self.act(a, ctx) }
    }
}

impl App {
    fn login_ui(&mut self, ui: &mut egui::Ui) {
        let name = self.browser.name;
        ui.vertical_centered(|ui| {
            ui.add_space(80.0);
            logo(ui, 40.0);
            ui.add_space(20.0);
            ui.heading("Sign in to YouTube Music");
            ui.add_space(6.0);
            ui.label(RichText::new(format!("You'll sign in with Google in {name}, your default browser.")).color(DIM));
            ui.add_space(20.0);
            if self.waiting.is_none() {
                let btn = egui::Button::new(RichText::new(format!("Sign in with {name}")).size(16.0).color(Color32::BLACK))
                    .fill(Color32::WHITE).rounding(22.0).min_size(vec2(260.0, 44.0));
                if ui.add_enabled(!self.logging_in, btn).clicked() { self.start_browser_login(ui.ctx()) }
            } else {
                ui.spinner();
                ui.add_space(6.0);
                ui.label(format!("Finish signing in to YouTube Music in {name}."));
                ui.label(RichText::new("This window continues by itself once you're signed in.").color(DIM).small());
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 190.0) / 2.0);
                    if ui.button("Open sign-in page again").clicked() { login::open_sign_in() }
                    if ui.button("Cancel").clicked() {
                        if let Some(w) = self.waiting.take() { w.store(true, Ordering::Relaxed) }
                    }
                });
            }
            if self.logging_in && self.waiting.is_none() { ui.add_space(8.0); ui.spinner(); }
            if let Some(e) = &self.error { ui.add_space(10.0); ui.colored_label(Color32::from_rgb(255, 120, 120), e); }
            ui.add_space(30.0);
        });
        egui::CollapsingHeader::new("Advanced: paste a cookie header").show(ui, |ui| {
            ui.label("DevTools → Network → any request to music.youtube.com → Request Headers → cookie.");
            ui.add(egui::TextEdit::multiline(&mut self.cookie_input).password(true)
                .desired_rows(3).desired_width(f32::INFINITY).hint_text("Paste cookie…"));
            let ok = !self.logging_in && !self.cookie_input.trim().is_empty();
            if ui.add_enabled(ok, egui::Button::new("Sign in")).clicked() {
                let c = std::mem::take(&mut self.cookie_input);
                self.login(c, ui.ctx());
            }
        });
        ui.add_space(8.0);
        ui.small("Your session is stored only on this computer, readable only by your user account.");
    }

    /// Use the default browser's session; if it isn't signed in, open the
    /// sign-in page there and watch its cookies until it is.
    fn start_browser_login(&mut self, ctx: &egui::Context) {
        self.error = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.waiting = Some(cancel.clone());
        let browser = self.browser.clone();
        self.spawn(ctx, move || {
            let mut reader = login::Reader::new(browser);
            let mut opened = false;
            for _ in 0..100 {
                if cancel.load(Ordering::Relaxed) { return Msg::Error(String::new()) }
                match reader.session() {
                    Ok(Some(c)) => return Msg::Cookie(c),
                    Ok(None) => {}
                    Err(e) => return Msg::Error(e),
                }
                if !opened { login::open_sign_in(); opened = true }
                std::thread::sleep(Duration::from_secs(3));
            }
            Msg::Error("Timed out waiting for sign-in.".into())
        });
    }


    fn top_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Action>) {
        ui.horizontal_centered(|ui| {
            if icons::button(ui, Icon::Back, 36.0, if self.back.is_empty() { Color32::from_gray(80) } else { Color32::WHITE }, false).clicked() {
                if let Some(v) = self.back.pop() { self.fwd.push(std::mem::replace(&mut self.view, v)) }
            }
            if icons::button(ui, Icon::Forward, 36.0, if self.fwd.is_empty() { Color32::from_gray(80) } else { Color32::WHITE }, false).clicked() {
                if let Some(v) = self.fwd.pop() { self.back.push(std::mem::replace(&mut self.view, v)) }
            }
            ui.add_space(12.0);
            // Search box: dark field with a light border and a magnifier.
            let w = (ui.available_width() - 80.0).clamp(300.0, 650.0);
            let (rect, _) = ui.allocate_exact_size(vec2(w, 44.0), Sense::hover());
            ui.painter().rect(rect, 8.0, Color32::from_white_alpha(18), Stroke::new(1.0_f32, Color32::from_white_alpha(40)));
            icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.min.x + 26.0, rect.center().y), vec2(22.0, 22.0)), Icon::Search, DIM, false);
            let field = Rect::from_min_max(pos2(rect.min.x + 52.0, rect.min.y + 6.0), pos2(rect.max.x - 12.0, rect.max.y - 6.0));
            let r = ui.put(field, egui::TextEdit::singleline(&mut self.search_q).frame(false)
                .hint_text(RichText::new("Search songs, albums, artists, podcasts").color(DIM)).font(FontId::proportional(16.0))
                .vertical_align(egui::Align::Center));
            if std::mem::take(&mut self.focus_search) { r.request_focus() }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.search_q.trim().is_empty() {
                acts.push(Action::Open(Target::Search { q: self.search_q.trim().into(), params: None }));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let photo = self.account().and_then(|a| a.photo.clone());
                let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
                paint_art(ui, &mut self.images, photo.as_deref(), rect, 17.0, 96, false);
                let id = ui.make_persistent_id("account_menu");
                if resp.clicked() { ui.memory_mut(|m| m.toggle_popup(id)) }
                egui::popup::popup_below_widget(ui, id, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
                    ui.set_min_width(260.0);
                    if let Some(a) = self.account() {
                        ui.label(RichText::new(&a.name).font(bold(15.0)));
                        if !a.handle.is_empty() { ui.label(RichText::new(&a.handle).color(DIM)); }
                    }
                    ui.separator();
                    ui.label(RichText::new("Switch account").color(DIM).small());
                    let cur = self.client.as_ref().map_or(0, |c| c.authuser);
                    for a in self.accounts.clone() {
                        let label = if a.handle.is_empty() { a.name.clone() } else { format!("{}  ·  {}", a.name, a.handle) };
                        if ui.selectable_label(a.index == cur, label).clicked() {
                            acts.push(Action::SwitchAccount(a.index));
                            ui.memory_mut(|m| m.close_popup());
                        }
                    }
                    ui.separator();
                    if ui.button("Sign out").clicked() { self.logout(); ui.memory_mut(|m| m.close_popup()) }
                });
            });
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            icons::button(ui, Icon::Menu, 40.0, Color32::WHITE, false);
            ui.add_space(4.0);
            logo(ui, 26.0);
        });
        ui.add_space(14.0);
        let nav = [(Icon::Home, "Home", View::Page(browse("FEmusic_home"))),
            (Icon::Explore, "Explore", View::Page(browse("FEmusic_explore"))),
            (Icon::Library, "Library", View::Library(0))];
        for (icon, label, v) in nav {
            let on = match (&v, &self.view) { (View::Library(_), View::Library(_)) => true, _ => v == self.view };
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
            if on || r.hovered() { ui.painter().rect_filled(rect, 8.0, if on { CHIP } else { HOVER }); }
            icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.min.x + 30.0, rect.center().y), vec2(26.0, 26.0)), icon, Color32::WHITE, on);
            ui.painter().text(pos2(rect.min.x + 72.0, rect.center().y), Align2::LEFT_CENTER, label, bold(16.0), Color32::WHITE);
            if r.clicked() { acts.push(Action::View(v)) }
        }
        ui.add_space(16.0);
        ui.painter().hline(ui.max_rect().x_range().shrink(16.0), ui.cursor().min.y, Stroke::new(1.0_f32, Color32::from_gray(45)));
        ui.add_space(20.0);
        // New playlist pill.
        match self.new_playlist.as_mut() {
            None => {
                let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width() - 16.0, 40.0), Sense::click());
                let rect = rect.translate(vec2(8.0, 0.0));
                ui.painter().rect_filled(rect, 20.0, if r.hovered() { Color32::from_gray(55) } else { CHIP });
                let tw = 120.0;
                icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.center().x - tw / 2.0, rect.center().y), vec2(20.0, 20.0)), Icon::Plus, Color32::WHITE, false);
                ui.painter().text(pos2(rect.center().x - tw / 2.0 + 18.0, rect.center().y), Align2::LEFT_CENTER, "New playlist", bold(15.0), Color32::WHITE);
                if r.clicked() { self.new_playlist = Some(String::new()) }
            }
            Some(title) => {
                let r = ui.add(egui::TextEdit::singleline(title).hint_text("Playlist name, then Enter").desired_width(f32::INFINITY));
                r.request_focus();
                if ui.input(|i| i.key_pressed(Key::Escape)) { self.new_playlist = None }
                else if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let t = self.new_playlist.take().unwrap_or_default();
                    if !t.trim().is_empty() { acts.push(Action::CreatePlaylist(t.trim().into())) }
                }
            }
        }
        ui.add_space(14.0);
        let playlists: Vec<Item> = self.pages.get(&browse("FEmusic_liked_playlists"))
            .and_then(|s| s.page.as_ref())
            .map(|p| p.sections.iter().flat_map(|s| match &s.body { Body::Cards(c) | Body::Rows(c) => c.clone(), _ => vec![] })
                .filter(|i| matches!(&i.target, Target::Browse { id, .. } if id.starts_with("VL"))).collect())
            .unwrap_or_default();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for it in playlists {
                let on = matches!(&self.view, View::Page(t) if *t == it.target);
                let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
                if on || r.hovered() { ui.painter().rect_filled(rect, 8.0, HOVER); }
                let w = rect.width() - 36.0;
                ui.painter().galley(rect.min + vec2(18.0, 12.0), galley(ui, &it.title, bold(16.0), Color32::WHITE, w, 1), Color32::WHITE);
                let pinned = it.subtitle.starts_with("Auto playlist");
                let x = if pinned {
                    icons::paint(ui.painter(), Rect::from_center_size(rect.min + vec2(25.0, 44.0), vec2(14.0, 14.0)), Icon::Pin, DIM, true);
                    36.0
                } else { 18.0 };
                ui.painter().galley(rect.min + vec2(x, 35.0), galley(ui, &it.subtitle, FontId::proportional(14.0), DIM, w, 1), DIM);
                if r.clicked() { acts.push(Action::Open(it.target.clone())) }
            }
        });
    }

    /// Render any YouTube Music page: header, chips, sections, infinite scroll.
    fn page(&mut self, ui: &mut egui::Ui, t: &Target, acts: &mut Vec<Action>) {
        let Some(slot) = self.pages.remove(t) else {
            self.ensure(t, ui.ctx());
            return;
        };
        let Some(page) = slot.page.as_ref() else {
            self.pages.insert(t.clone(), slot);
            ui.add_space(60.0);
            ui.vertical_centered(|ui| ui.spinner());
            return;
        };
        let src = page.header.as_ref().map(|h| h.title.clone()).unwrap_or_else(|| match t {
            Target::Search { q, .. } => format!("Search: {q}"),
            _ => String::new(),
        });
        let grid = page.header.is_none() && page.sections.len() <= 2;
        let mut want_more = false;
        egui::ScrollArea::vertical().id_salt(t).auto_shrink(false).show(ui, |ui| {
            if let Some(h) = &page.header { self.header(ui, h, page, &src, acts) }
            if !page.chips.is_empty() {
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(12.0, 10.0);
                    for c in &page.chips {
                        if chip(ui, &c.label, c.selected).clicked() { acts.push(Action::Open(c.target.clone())) }
                    }
                });
                ui.add_space(40.0);
            }
            for (si, s) in page.sections.iter().enumerate() {
                self.section(ui, s, egui::Id::new((t, si)), grid, &src, acts);
            }
            if page.sections.is_empty() {
                ui.label(RichText::new("Nothing here yet.").color(DIM));
            }
            if page.cont.is_some() {
                let r = ui.allocate_response(vec2(10.0, 40.0), Sense::hover());
                if ui.is_rect_visible(r.rect) { want_more = true; ui.spinner(); }
            }
            ui.add_space(40.0);
        });
        let mut slot = slot;
        if want_more && !slot.loading_more {
            if let Some((ep, tok)) = slot.page.as_ref().and_then(|p| p.cont.clone()) {
                slot.loading_more = true;
                self.load_more(t, ep, tok, ui.ctx());
            }
        }
        self.pages.insert(t.clone(), slot);
    }

    fn header(&mut self, ui: &mut egui::Ui, h: &ytm::Header, page: &Page, src: &str, acts: &mut Vec<Action>) {
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            let size = if h.round { 220.0 } else { 264.0 };
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            paint_art(ui, &mut self.images, h.thumb.as_deref(), rect, if h.round { size / 2.0 } else { 8.0 }, 512, false);
            ui.add_space(32.0);
            ui.vertical(|ui| {
                ui.add_space(if h.round { 50.0 } else { 24.0 });
                ui.label(RichText::new(&h.title).font(black(44.0)));
                ui.add_space(4.0);
                if !h.subtitle.is_empty() { ui.label(RichText::new(&h.subtitle).size(16.0).color(DIM)); }
                if !h.second.is_empty() { ui.label(RichText::new(&h.second).size(16.0).color(DIM)); }
                if !h.description.is_empty() {
                    let short: String = h.description.chars().take(240).collect();
                    let more = h.description.chars().count() > 240;
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(RichText::new(if more { format!("{short}…") } else { short }).size(15.0).color(DIM)).wrap())
                        .on_hover_text(&h.description);
                }
                ui.add_space(18.0);
                let tracks = page.tracks();
                ui.horizontal(|ui| {
                    if pill(ui, Some(Icon::Play), "Play", true).clicked() && !tracks.is_empty() { acts.push(Action::Play(tracks.clone(), 0, src.into())) }
                    if pill(ui, Some(Icon::Shuffle), "Shuffle", false).clicked() && !tracks.is_empty() { acts.push(Action::Shuffle(tracks.clone(), src.into())) }
                    if let Some(first) = tracks.first() {
                        if pill(ui, Some(Icon::Radio), "Radio", false).clicked() { acts.push(Action::Radio(first.clone())) }
                    }
                });
            });
        });
        ui.add_space(40.0);
    }

    fn section(&mut self, ui: &mut egui::Ui, s: &Section, id: egui::Id, grid: bool, src: &str, acts: &mut Vec<Action>) {
        let is_carousel = s.carousel && !grid;
        if !s.title.is_empty() {
            ui.horizontal(|ui| {
                if s.thumb.is_some() {
                    let (rect, _) = ui.allocate_exact_size(vec2(76.0, 76.0), Sense::hover());
                    paint_art(ui, &mut self.images, s.thumb.as_deref(), rect, 38.0, 128, false);
                    ui.add_space(14.0);
                }
                ui.vertical(|ui| {
                    if s.thumb.is_some() { ui.add_space(8.0) }
                    if !s.strapline.is_empty() { ui.label(RichText::new(s.strapline.to_uppercase()).size(16.0).color(DIM)); }
                    ui.label(RichText::new(&s.title).font(black(34.0)));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_carousel {
                        let (off, max) = self.carousels.get(&id).copied().unwrap_or((0.0, 0.0));
                        let step = (ui.max_rect().width() * 0.8).max(300.0);
                        if circle_btn(ui, Icon::Forward, off < max - 1.0).clicked() { self.scroll_to.insert(id, (off + step).min(max)); }
                        if circle_btn(ui, Icon::Back, off > 1.0).clicked() { self.scroll_to.insert(id, (off - step).max(0.0)); }
                        ui.add_space(14.0);
                    }
                    let playable: Vec<Track> = match &s.body {
                        Body::Cards(items) => items.iter().filter_map(|i| i.track.clone()).collect(),
                        Body::Tracks(t) => t.clone(),
                        _ => vec![],
                    };
                    if s.more_label == "Play all" && !playable.is_empty() {
                        if outline_pill(ui, "Play all").clicked() { acts.push(Action::Play(playable, 0, s.title.clone())) }
                    } else if let Some(m) = &s.more {
                        if outline_pill(ui, &s.more_label).clicked() { acts.push(Action::Open(m.clone())) }
                    }
                });
            });
            ui.add_space(20.0);
        }
        let playing = self.current().map(|t| t.video_id.clone());
        let mut hov: Option<String> = None;
        match &s.body {
            Body::Cards(items) if !is_carousel => {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(24.0, 24.0);
                    for it in items {
                        let r = card(ui, &mut self.images, it, playing.as_deref());
                        if r.hovered() { hov = it.track.as_ref().map(|t| t.video_id.clone()) }
                        if r.clicked() { acts.push(Action::PlayItem(it.clone(), s.title.clone())) }
                    }
                });
            }
            Body::Cards(items) => {
                self.carousel_row(ui, id, |this, ui| {
                    for it in items {
                        let r = card(ui, &mut this.images, it, playing.as_deref());
                        if r.hovered() { hov = it.track.as_ref().map(|t| t.video_id.clone()) }
                        if r.clicked() { acts.push(Action::PlayItem(it.clone(), s.title.clone())) }
                    }
                });
            }
            // Carousel of songs (Quick picks, Song mixes…): columns of 4 rows.
            Body::Tracks(list) if is_carousel => {
                let liked = self.liked.clone();
                let mut picked = None;
                self.carousel_row(ui, id, |this, ui| {
                    for (ci, chunk) in list.chunks(4).enumerate() {
                        ui.vertical(|ui| {
                            ui.set_width(420.0);
                            for (ri, t) in chunk.iter().enumerate() {
                                let r = track_row(ui, &mut this.images, t, None, playing.as_deref() == Some(&t.video_id), false, liked.contains(&t.video_id));
                                track_menu(&r, t, &liked, acts);
                                if r.hovered() { hov = Some(t.video_id.clone()) }
                                if r.clicked() { picked = Some(ci * 4 + ri) }
                            }
                        });
                    }
                });
                if let Some(i) = picked { acts.push(Action::Play(list.clone(), i, s.title.clone())) }
            }
            Body::Tracks(list) => {
                let numbered = src.is_empty() || s.title.to_lowercase().contains("top");
                let src = if s.title.is_empty() { src.to_string() } else { s.title.clone() };
                for (i, t) in list.iter().enumerate() {
                    let r = track_row(ui, &mut self.images, t, numbered.then_some(i + 1), playing.as_deref() == Some(&t.video_id), true, self.liked.contains(&t.video_id));
                    track_menu(&r, t, &self.liked, acts);
                    if r.hovered() { hov = Some(t.video_id.clone()) }
                    if r.clicked() { acts.push(Action::Play(list.clone(), i, src.clone())) }
                }
            }
            Body::Rows(items) => {
                for it in items {
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        if r.hovered() { ui.painter().rect_filled(rect, 4.0, HOVER); }
                        let img = Rect::from_min_size(rect.min + vec2(4.0, 8.0), vec2(56.0, 56.0));
                        paint_art(ui, &mut self.images, it.thumb.as_deref(), img, if it.round { 28.0 } else { 4.0 }, 128, false);
                        let w = rect.width() - 90.0;
                        ui.painter().galley(pos2(img.max.x + 18.0, rect.min.y + 15.0), galley(ui, &it.title, bold(16.0), Color32::WHITE, w, 1), Color32::WHITE);
                        ui.painter().galley(pos2(img.max.x + 18.0, rect.min.y + 39.0), galley(ui, &it.subtitle, FontId::proportional(14.0), DIM, w, 1), DIM);
                    }
                    if r.clicked() { acts.push(Action::PlayItem(it.clone(), s.title.clone())) }
                }
            }
            Body::Buttons(buttons) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(18.0, 18.0);
                    for b in buttons {
                        let (rect, r) = ui.allocate_exact_size(vec2(210.0, 52.0), Sense::click());
                        ui.painter().rect_filled(rect, 6.0, if r.hovered() { Color32::from_gray(60) } else { CHIP });
                        let stripe = Rect::from_min_size(rect.min, vec2(7.0, rect.height()));
                        ui.painter().rect_filled(stripe, Rounding { nw: 6.0, sw: 6.0, ne: 0.0, se: 0.0 }, Color32::from_rgb(b.color[0], b.color[1], b.color[2]));
                        let g = galley(ui, &b.label, bold(16.0), Color32::WHITE, 180.0, 1);
                        ui.painter().galley(pos2(rect.min.x + 22.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
                        if r.clicked() { acts.push(Action::Open(b.target.clone())) }
                    }
                });
            }
            Body::Text(text) => { ui.add(egui::Label::new(RichText::new(text).size(15.0).color(DIM)).wrap()); }
        }
        if let Some(h) = hov { self.note_hover(h, ui.ctx()) }
        ui.add_space(if s.title.is_empty() { 16.0 } else { 64.0 });
    }

    /// Horizontal carousel without a scrollbar; the ‹ › buttons scroll it.
    fn carousel_row(&mut self, ui: &mut egui::Ui, id: egui::Id, add: impl FnOnce(&mut Self, &mut egui::Ui)) {
        let mut area = egui::ScrollArea::horizontal().id_salt(id)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(x) = self.scroll_to.remove(&id) { area = area.horizontal_scroll_offset(x) }
        let out = area.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                add(self, ui);
            });
        });
        let max = (out.content_size.x - out.inner_rect.width()).max(0.0);
        self.carousels.insert(id, (out.state.offset.x, max));
    }

    fn player_page(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Action>) {
        let Some(cur) = self.current().cloned() else {
            ui.label(RichText::new("Nothing is playing.").color(DIM));
            return;
        };
        let avail = ui.available_size();
        let side = 460.0f32.min(avail.x * 0.45);
        ui.horizontal_top(|ui| {
            let art = (avail.x - side - 80.0).min(avail.y - 60.0).max(160.0);
            ui.vertical(|ui| {
                ui.add_space(((avail.y - art) / 2.0 - 20.0).max(0.0));
                ui.horizontal(|ui| {
                    ui.add_space(((avail.x - side - 60.0 - art) / 2.0).max(0.0));
                    let (rect, _) = ui.allocate_exact_size(vec2(art, art), Sense::hover());
                    let big = cur.thumb.as_deref().map(|u| ytm::resize(u, 544));
                    paint_art(ui, &mut self.images, big.as_deref(), rect, 8.0, 512, false);
                });
            });
            ui.add_space(40.0);
            ui.vertical(|ui| {
                ui.set_width(side);
                ui.horizontal(|ui| {
                    for (tab, label) in [(PlayerTab::UpNext, "UP NEXT"), (PlayerTab::Lyrics, "LYRICS"), (PlayerTab::Related, "RELATED")] {
                        let on = self.tab == tab;
                        let r = ui.add_sized([side / 3.0 - 6.0, 48.0], egui::Button::new(
                            RichText::new(label).font(bold(14.0)).color(if on { Color32::WHITE } else { DIM })).frame(false));
                        if on { ui.painter().hline(r.rect.x_range(), r.rect.bottom(), Stroke::new(2.0_f32, Color32::WHITE)); }
                        if r.clicked() { self.tab = tab }
                    }
                });
                ui.separator();
                match self.tab {
                    PlayerTab::UpNext => self.up_next(ui, acts),
                    PlayerTab::Lyrics => self.lyrics_tab(ui, &cur),
                    PlayerTab::Related => {
                        let rel = self.next_info.as_ref().filter(|(id, _)| *id == cur.video_id).and_then(|(_, n)| n.related.clone());
                        match rel {
                            Some(id) => self.page(ui, &browse(&id), acts),
                            None => { ui.spinner(); }
                        }
                    }
                }
            });
        });
    }

    fn up_next(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Action>) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if !self.source.is_empty() {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Playing from").color(DIM).small());
                    ui.label(RichText::new(&self.source).font(bold(15.0)));
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.autoplay, "Autoplay");
            });
        });
        ui.add_space(6.0);
        let cur = self.idx.unwrap_or(0);
        let liked = self.liked.clone();
        egui::ScrollArea::vertical().id_salt("upnext").auto_shrink(false).show(ui, |ui| {
            for i in 0..self.queue.len() {
                let t = self.queue[i].clone();
                let r = track_row(ui, &mut self.images, &t, None, i == cur, false, liked.contains(&t.video_id));
                if r.clicked() { acts.push(Action::Jump(i)) }
                r.context_menu(|ui| {
                    if ui.button("Play now").clicked() { acts.push(Action::Jump(i)); ui.close_menu() }
                    if ui.button("Remove from queue").clicked() { acts.push(Action::Remove(i)); ui.close_menu() }
                    if ui.button("Start radio").clicked() { acts.push(Action::Radio(t.clone())); ui.close_menu() }
                });
            }
        });
    }

    fn lyrics_tab(&mut self, ui: &mut egui::Ui, t: &Track) {
        let pos = self.audio.state.lock().unwrap().pos;
        match &self.lyrics {
            Some((id, Some(l))) if *id == t.video_id => {
                let cur = if l.synced { l.lines.iter().rposition(|(s, _)| *s <= pos + 0.3) } else { None };
                egui::ScrollArea::vertical().id_salt("lyrics").auto_shrink(false).show(ui, |ui| {
                    ui.add_space(12.0);
                    for (i, (start, line)) in l.lines.iter().enumerate() {
                        let active = Some(i) == cur;
                        let color = if !l.synced || active { Color32::WHITE } else if cur.is_some_and(|c| i < c) { DIM } else { Color32::from_gray(110) };
                        let text = if line.is_empty() { "♪" } else { line };
                        let font = if l.synced { bold(22.0) } else { FontId::proportional(16.0) };
                        let r = ui.add(egui::Label::new(RichText::new(text).font(font).color(color)).wrap().sense(Sense::click()));
                        if l.synced && r.clicked() { self.audio.seek(*start) }
                        if active { r.scroll_to_me(Some(egui::Align::Center)) }
                    }
                    ui.add_space(10.0);
                    ui.label(RichText::new(if l.synced { "Source: LRCLIB" } else { "Source: YouTube Music / LRCLIB" }).small().color(DIM));
                });
            }
            Some((id, None)) if *id == t.video_id => { ui.spinner(); }
            Some((id, _)) if *id == t.video_id => { ui.label(RichText::new("Lyrics aren't available for this song.").color(DIM)); }
            _ => { ui.spinner(); }
        }
    }

    #[allow(deprecated)]
    fn player_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Action>) {
        let st = self.audio.state.lock().unwrap().clone();
        let cur = self.current().cloned();
        let dur = if st.dur > 0.0 { st.dur } else { cur.as_ref().map_or(0.0, |t| t.secs as f64) };
        let full = ui.max_rect();
        // Red progress line along the top edge.
        let line = Rect::from_min_size(full.min - vec2(0.0, 4.0), vec2(full.width(), 10.0));
        let r = ui.interact(line, ui.id().with("seek"), Sense::click_and_drag());
        let frac = if dur > 0.0 { (st.pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let thick = if r.hovered() || r.dragged() { 4.0 } else { 2.0 };
        ui.painter().rect_filled(Rect::from_min_size(full.min, vec2(full.width(), thick)), 0.0, Color32::from_gray(70));
        ui.painter().rect_filled(Rect::from_min_size(full.min, vec2(full.width() * frac, thick)), 0.0, RED);
        if r.hovered() || r.dragged() { ui.painter().circle_filled(pos2(full.min.x + full.width() * frac, full.min.y + 2.0), 7.0, RED); }
        if let Some(p) = r.interact_pointer_pos() {
            if r.clicked() || r.drag_stopped() { self.audio.seek(((p.x - full.min.x) / full.width()) as f64 * dur) }
        }

        // Left: transport + time.
        let left = Rect::from_min_size(full.min + vec2(8.0, 0.0), vec2(320.0, full.height()));
        ui.allocate_ui_at_rect(left, |ui| {
            ui.horizontal_centered(|ui| {
                if icons::button(ui, Icon::Prev, 44.0, Color32::WHITE, true).clicked() { self.prev() }
                let icon = if st.paused || st.loading { Icon::Play } else { Icon::Pause };
                if icons::button(ui, icon, 56.0, Color32::WHITE, true).clicked() { self.audio.toggle_pause() }
                if icons::button(ui, Icon::Next, 44.0, Color32::WHITE, true).clicked() { self.next(true) }
                ui.add_space(12.0);
                let t = if st.loading { "Loading…".to_string() } else { format!("{} / {}", fmt(st.pos), fmt(dur)) };
                ui.label(RichText::new(t).size(13.0).color(DIM));
            });
        });

        // Center: art, title, artist • album, like/dislike/more.
        if let Some(t) = &cur {
            let cw = (full.width() - 640.0).clamp(300.0, 620.0);
            let center = Rect::from_center_size(full.center(), vec2(cw, full.height()));
            ui.allocate_ui_at_rect(center, |ui| {
                ui.horizontal_centered(|ui| {
                    let (rect, ir) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
                    paint_art(ui, &mut self.images, t.thumb.as_deref(), rect, 3.0, 128, false);
                    ui.add_space(8.0);
                    let tw = (cw - 220.0).max(120.0);
                    let (trect, tr) = ui.allocate_exact_size(vec2(tw, 48.0), Sense::click());
                    ui.painter().galley(trect.min + vec2(0.0, 4.0), galley(ui, &t.title, bold(16.0), Color32::WHITE, tw, 1), Color32::WHITE);
                    let sub = [t.artist.as_str(), t.album.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" • ");
                    ui.painter().galley(trect.min + vec2(0.0, 26.0), galley(ui, &sub, FontId::proportional(15.0), DIM, tw, 1), DIM);
                    if tr.clicked() || ir.clicked() { acts.push(Action::View(View::Player)) }
                    let liked = self.liked.contains(&t.video_id);
                    let disliked = self.disliked.contains(&t.video_id);
                    if icons::button(ui, Icon::ThumbUp, 40.0, Color32::WHITE, liked).on_hover_text("Like").clicked() {
                        acts.push(Action::Like(t.video_id.clone(), !liked));
                    }
                    if icons::button(ui, Icon::ThumbDown, 40.0, Color32::WHITE, disliked).on_hover_text("Dislike").clicked() {
                        acts.push(Action::Dislike(t.video_id.clone()));
                    }
                    let more = icons::button(ui, Icon::More, 40.0, Color32::WHITE, true);
                    let id = ui.make_persistent_id("song_menu");
                    if more.clicked() { ui.memory_mut(|m| m.toggle_popup(id)) }
                    egui::popup::popup_above_or_below_widget(ui, id, &more, egui::AboveOrBelow::Above, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                        ui.set_min_width(200.0);
                        if ui.button("Start radio").clicked() { acts.push(Action::Radio(t.clone())) }
                        if ui.button("Up next").clicked() { self.tab = PlayerTab::UpNext; acts.push(Action::View(View::Player)) }
                        if ui.button("Lyrics").clicked() { self.tab = PlayerTab::Lyrics; acts.push(Action::View(View::Player)) }
                        if ui.button("Share (copy link)").clicked() {
                            ui.ctx().copy_text(format!("https://music.youtube.com/watch?v={}", t.video_id));
                        }
                    });
                });
            });
        }

        // Right: volume, repeat, shuffle, open player.
        let right = Rect::from_min_size(pos2(full.max.x - 330.0, full.min.y), vec2(320.0, full.height()));
        ui.allocate_ui_at_rect(right, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let open = self.view == View::Player;
                if icons::button(ui, if open { Icon::Down } else { Icon::Up }, 40.0, Color32::WHITE, true).clicked() {
                    if open { if let Some(v) = self.back.pop() { self.view = v } } else { acts.push(Action::View(View::Player)) }
                }
                let tint = |on: bool| if on { Color32::WHITE } else { DIM };
                if icons::button(ui, Icon::Shuffle, 40.0, tint(self.shuffle), true).clicked() { self.set_shuffle(!self.shuffle) }
                let ri = if self.repeat == Repeat::One { Icon::RepeatOne } else { Icon::Repeat };
                if icons::button(ui, ri, 40.0, tint(self.repeat != Repeat::Off), true).clicked() {
                    self.repeat = match self.repeat { Repeat::Off => Repeat::All, Repeat::All => Repeat::One, Repeat::One => Repeat::Off };
                }
                ui.spacing_mut().slider_width = 90.0;
                if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false)).changed() {
                    self.audio.volume(self.volume * self.volume);
                }
                let vi = if self.volume == 0.0 { Icon::Mute } else { Icon::Volume };
                if icons::button(ui, vi, 40.0, Color32::WHITE, true).clicked() {
                    self.volume = if self.volume == 0.0 { 0.8 } else { 0.0 };
                    self.audio.volume(self.volume * self.volume);
                }
            });
        });
    }
}

// ---------- widgets ----------

fn track_menu(r: &egui::Response, t: &Track, liked: &HashSet<String>, acts: &mut Vec<Action>) {
    let is_liked = liked.contains(&t.video_id);
    r.context_menu(|ui| {
        if ui.button("Start radio").clicked() { acts.push(Action::Radio(t.clone())); ui.close_menu() }
        if ui.button("Play next").clicked() { acts.push(Action::PlayNext(t.clone())); ui.close_menu() }
        if ui.button("Add to queue").clicked() { acts.push(Action::Enqueue(t.clone())); ui.close_menu() }
        if ui.button(if is_liked { "Remove from liked songs" } else { "Add to liked songs" }).clicked() {
            acts.push(Action::Like(t.video_id.clone(), !is_liked)); ui.close_menu()
        }
        if ui.button("Share (copy link)").clicked() {
            ui.ctx().copy_text(format!("https://music.youtube.com/watch?v={}", t.video_id));
            ui.close_menu()
        }
    });
}

/// The dim red wash at the top of YouTube Music's content area.
fn gradient(ui: &egui::Ui) {
    let r = ui.max_rect();
    let h = 420.0f32.min(r.height());
    let top = Color32::from_rgb(52, 18, 20);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(r.left_top(), top);
    mesh.colored_vertex(r.right_top(), Color32::from_rgb(30, 14, 16));
    mesh.colored_vertex(pos2(r.max.x, r.min.y + h), BG);
    mesh.colored_vertex(pos2(r.min.x, r.min.y + h), BG);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

fn logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size * 3.8, size), Sense::hover());
    let c = pos2(rect.min.x + size / 2.0, rect.center().y);
    ui.painter().circle_filled(c, size / 2.0, RED);
    ui.painter().circle_stroke(c, size * 0.3, Stroke::new(size * 0.06, Color32::WHITE));
    icons::paint(ui.painter(), Rect::from_center_size(c + vec2(size * 0.03, 0.0), vec2(size * 0.42, size * 0.42)), Icon::Play, Color32::WHITE, true);
    ui.painter().text(pos2(rect.min.x + size * 1.15, rect.center().y), Align2::LEFT_CENTER, "Music", bold(size * 0.92), Color32::WHITE);
}

fn chip(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let g = galley(ui, label, FontId::proportional(16.0), if on { Color32::BLACK } else { Color32::WHITE }, 400.0, 1);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 32.0, 44.0), Sense::click());
    let fill = if on { Color32::WHITE } else if r.hovered() { Color32::from_gray(60) } else { Color32::from_white_alpha(25) };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter().galley(pos2(rect.min.x + 16.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
    r
}

fn pill(ui: &mut egui::Ui, icon: Option<Icon>, label: &str, primary: bool) -> egui::Response {
    let fg = if primary { Color32::BLACK } else { Color32::WHITE };
    let g = galley(ui, label, bold(15.0), fg, 300.0, 1);
    let iw = if icon.is_some() { 28.0 } else { 0.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + iw + 40.0, 40.0), Sense::click());
    let fill = if primary { if r.hovered() { Color32::from_gray(220) } else { Color32::WHITE } } else if r.hovered() { Color32::from_gray(60) } else { CHIP };
    ui.painter().rect_filled(rect, 20.0, fill);
    if let Some(i) = icon {
        icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.min.x + 30.0, rect.center().y), vec2(20.0, 20.0)), i, fg, true);
    }
    ui.painter().galley(pos2(rect.min.x + 20.0 + iw, rect.center().y - g.size().y / 2.0), g, fg);
    r
}

fn outline_pill(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let g = galley(ui, label, bold(15.0), Color32::WHITE, 300.0, 1);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 40.0, 40.0), Sense::click());
    if r.hovered() { ui.painter().rect_filled(rect, 20.0, HOVER); }
    ui.painter().rect_stroke(rect, 20.0, Stroke::new(1.0_f32, Color32::from_gray(80)));
    ui.painter().galley(pos2(rect.center().x - g.size().x / 2.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
    r
}

fn circle_btn(ui: &mut egui::Ui, icon: Icon, enabled: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(40.0, 40.0), if enabled { Sense::click() } else { Sense::hover() });
    let c = if enabled { Color32::WHITE } else { Color32::from_gray(70) };
    if enabled && r.hovered() { ui.painter().circle_filled(rect.center(), 20.0, HOVER); }
    ui.painter().circle_stroke(rect.center(), 19.5, Stroke::new(1.0_f32, Color32::from_gray(if enabled { 80 } else { 45 })));
    icons::paint(ui.painter(), rect.shrink(12.0), icon, c, false);
    r
}

fn galley(ui: &egui::Ui, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(font, color));
    job.wrap = egui::text::TextWrapping { max_width: width.max(10.0), max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    ui.fonts(|f| f.layout_job(job))
}

fn paint_art(ui: &egui::Ui, images: &mut Images, url: Option<&str>, rect: Rect, r: f32, px: u32, wide: bool) {
    match url.and_then(|u| images.get(u, px, wide)) {
        Some(t) => { egui::Image::from_texture(&t).rounding(r).paint_at(ui, rect); }
        None => {
            ui.painter().rect_filled(rect, r, HOVER);
        }
    }
}

/// A YouTube Music song row: art (or number), title, artist, album, duration.
fn track_row(ui: &mut egui::Ui, images: &mut Images, t: &Track, number: Option<usize>, playing: bool, columns: bool, liked: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
    if !ui.is_rect_visible(rect) { return r }
    if r.hovered() { ui.painter().rect_filled(rect, 4.0, HOVER); }
    let mut x = rect.min.x + 8.0;
    if let Some(n) = number {
        ui.painter().text(pos2(x + 14.0, rect.center().y), Align2::CENTER_CENTER, n.to_string(), bold(16.0), Color32::WHITE);
        x += 40.0;
    }
    let img = Rect::from_min_size(pos2(x, rect.min.y + 8.0), vec2(48.0, 48.0));
    paint_art(ui, images, t.thumb.as_deref(), img, 3.0, 96, false);
    if r.hovered() || playing {
        ui.painter().rect_filled(img, 3.0, Color32::from_black_alpha(150));
        let icon = if playing && !r.hovered() { Icon::Volume } else { Icon::Play };
        icons::paint(ui.painter(), img.shrink(14.0), icon, Color32::WHITE, true);
    }
    x = img.max.x + 18.0;
    let right = if t.duration.is_empty() { 8.0 } else { 70.0 };
    let avail = rect.max.x - x - right;
    let title = if t.explicit { format!("{}  🅴", t.title) } else { t.title.clone() };
    if columns && avail > 560.0 {
        let cw = avail / 3.0;
        ui.painter().galley(pos2(x, rect.center().y - 10.0), galley(ui, &title, bold(16.0), Color32::WHITE, cw - 20.0, 1), Color32::WHITE);
        ui.painter().galley(pos2(x + cw, rect.center().y - 10.0), galley(ui, &t.artist, FontId::proportional(15.0), DIM, cw - 20.0, 1), DIM);
        ui.painter().galley(pos2(x + 2.0 * cw, rect.center().y - 10.0), galley(ui, &t.album, FontId::proportional(15.0), DIM, cw - 20.0, 1), DIM);
    } else {
        let sub = [t.artist.as_str(), t.album.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" • ");
        ui.painter().galley(pos2(x, rect.min.y + 12.0), galley(ui, &title, bold(16.0), Color32::WHITE, avail, 1), Color32::WHITE);
        ui.painter().galley(pos2(x, rect.min.y + 35.0), galley(ui, &sub, FontId::proportional(14.0), DIM, avail, 1), DIM);
    }
    if !t.duration.is_empty() {
        ui.painter().text(pos2(rect.max.x - 12.0, rect.center().y), Align2::RIGHT_CENTER, &t.duration, FontId::proportional(15.0), DIM);
    }
    if liked {
        icons::paint(ui.painter(), Rect::from_center_size(pos2(rect.max.x - 80.0, rect.center().y), vec2(18.0, 18.0)), Icon::ThumbUp, DIM, true);
    }
    r
}

/// A YouTube Music card: square (or 16:9 for videos), circle for artists, title + subtitle.
fn card(ui: &mut egui::Ui, images: &mut Images, it: &Item, playing: Option<&str>) -> egui::Response {
    let w = if it.wide { CARD_H * 16.0 / 9.0 } else { CARD_H };
    let g1 = galley(ui, &it.title, bold(17.0), Color32::WHITE, w, 2);
    let g2 = galley(ui, &it.subtitle, FontId::proportional(16.0), DIM, w, 2);
    let (rect, r) = ui.allocate_exact_size(vec2(w, CARD_H + 22.0 + g1.size().y + g2.size().y), Sense::click());
    if !ui.is_rect_visible(rect) { return r }
    let img = Rect::from_min_size(rect.min, vec2(w, CARD_H));
    let round = if it.round { CARD_H / 2.0 } else { 6.0 };
    paint_art(ui, images, it.thumb.as_deref(), img, round, if it.wide { 400 } else { 256 }, it.wide);
    let is_playing = it.track.as_ref().is_some_and(|t| Some(t.video_id.as_str()) == playing);
    if r.hovered() || is_playing {
        ui.painter().rect_filled(img, round, Color32::from_black_alpha(if r.hovered() { 110 } else { 70 }));
    }
    if !it.round {
        let icon = if is_playing && !r.hovered() { Icon::Volume } else { Icon::Play };
        let sz = if r.hovered() { 64.0 } else { 56.0 };
        icons::paint(ui.painter(), Rect::from_center_size(img.center(), vec2(sz, sz)), icon, Color32::from_white_alpha(if r.hovered() || is_playing { 255 } else { 0 }), true);
    }
    let center = it.round;
    let x = |g: &egui::Galley| if center { rect.center().x - g.size().x / 2.0 } else { rect.min.x };
    let h1 = g1.size().y;
    ui.painter().galley(pos2(x(&g1), img.max.y + 14.0), g1, Color32::WHITE);
    ui.painter().galley(pos2(x(&g2), img.max.y + 18.0 + h1), g2, DIM);
    r
}

fn shuffle<T>(v: &mut [T]) {
    let mut s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    for i in (1..v.len()).rev() {
        s ^= s << 13; s ^= s >> 7; s ^= s << 17;
        v.swap(i, (s % (i as u64 + 1)) as usize);
    }
}

fn style(ctx: &egui::Context) {
    // System fonts close to YouTube Music's (regular / bold / heavy headings).
    let mut fonts = egui::FontDefinitions::default();
    let sys = "/System/Library/Fonts/Supplemental/";
    for (name, file) in [("arial", "Arial.ttf"), ("arial-bold", "Arial Bold.ttf"), ("arial-black", "Arial Black.ttf")] {
        if let Ok(b) = std::fs::read(format!("{sys}{file}")) {
            fonts.font_data.insert(name.into(), egui::FontData::from_owned(b));
        }
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let fam = |first: &str| {
        let mut v = vec![];
        if fonts.font_data.contains_key(first) { v.push(first.to_string()) }
        v.extend(fallback.iter().cloned());
        v
    };
    let (reg, bld, blk) = (fam("arial"), fam("arial-bold"), fam("arial-bold"));
    fonts.families.insert(FontFamily::Proportional, reg);
    fonts.families.insert(FontFamily::Name("bold".into()), bld);
    fonts.families.insert(FontFamily::Name("black".into()), blk);
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = Color32::from_rgb(33, 33, 33);
    v.extreme_bg_color = Color32::from_rgb(36, 36, 36);
    v.selection.bg_fill = Color32::from_gray(90);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_gray(35));
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.rounding = Rounding::same(8.0);
    }
    v.widgets.inactive.weak_bg_fill = CHIP;
    v.widgets.inactive.bg_fill = Color32::from_gray(80);
    v.widgets.hovered.weak_bg_fill = Color32::from_gray(60);
    v.slider_trailing_fill = true;
    v.selection.bg_fill = Color32::WHITE;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 4.0);
        s.spacing.scroll = egui::style::ScrollStyle::floating();
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
    });
}

fn main() -> eframe::Result {
    if let Some(i) = std::env::args().position(|a| a == "--probe") { probe(std::env::args().nth(i + 1).unwrap_or_default()); return Ok(()) }
    // Default: WebKit glass UI. `--egui` keeps the original native UI.
    if !std::env::args().any(|a| a == "--egui") { web::run(); return Ok(()) }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_min_inner_size([960.0, 600.0])
            .with_title("YouTube Music Lite"),
        ..Default::default()
    };
    eframe::run_native("YTM Lite", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

/// Debug: print the sections a page parses into (`--probe search:QUERY` or `--probe BROWSE_ID`).
fn probe(arg: String) {
    let cookie = std::fs::read_to_string(config_dir().join("cookie")).unwrap_or_else(|_| "SAPISID=anonymous".into());
    let mut c = Client::new(&cookie).unwrap();
    c.authuser = saved_authuser().unwrap_or(0);
    let warm = arg.starts_with("warm:");
    if let Some(id) = arg.strip_prefix("play:").or_else(|| arg.strip_prefix("warm:")) {
        let a = Audio::new(Arc::new(Mutex::new(Some(config_dir().join("cookies.txt")))), || {});
        a.volume(0.0);
        if warm { a.prefetch(id); std::thread::sleep(Duration::from_secs(3)); }
        let t0 = std::time::Instant::now();
        a.load(id);
        let mut started = None;
        for _ in 0..400 {
            std::thread::sleep(Duration::from_millis(50));
            let s = a.state.lock().unwrap().clone();
            if let Some(e) = s.error { println!("ERROR {}", e.chars().take(120).collect::<String>()); return }
            if !s.loading && started.is_none() && s.dur > 0.0 { started = Some(t0.elapsed()) }
            if s.pos > 3.0 { println!("PLAYING: sound after {:.2}s, still playing at {:.1}s of {:.0}s", started.unwrap_or_default().as_secs_f64(), s.pos, s.dur); return }
        }
        println!("TIMEOUT (still loading={})", a.state.lock().unwrap().loading);
        return;
    }
    if arg == "accounts" {
        for a in c.accounts() { println!("{} {:?} {:?} photo={}", a.index, a.name, a.handle, a.photo.is_some()) }
        return;
    }
    let t = match arg.strip_prefix("search:") { Some(q) => Target::Search { q: q.into(), params: None }, None => browse(&arg) };
    match c.open(&t) {
        Ok(p) => {
            if let Some(h) = &p.header { println!("HEADER {:?} | {} | thumb={}", h.title, h.subtitle, h.thumb.is_some()) }
            println!("CHIPS {:?}", p.chips.iter().map(|c| &c.label).collect::<Vec<_>>());
            for s in &p.sections {
                let (kind, n, ex) = match &s.body {
                    Body::Cards(v) => ("cards", v.len(), v.first().map(|i| format!("{} / {} wide={}", i.title, i.subtitle, i.wide))),
                    Body::Rows(v) => ("rows", v.len(), v.first().map(|i| format!("{} / {}", i.title, i.subtitle))),
                    Body::Tracks(v) => ("tracks", v.len(), v.first().map(|t| format!("{} / {} / {} / {}", t.title, t.artist, t.album, t.duration))),
                    Body::Buttons(v) => ("buttons", v.len(), v.first().map(|b| b.label.clone())),
                    Body::Text(t) => ("text", t.len(), None),
                };
                println!("  [{kind} x{n}] {:?} strap={:?} avatar={} carousel={} more={:?} e.g. {:?}", s.title, s.strapline, s.thumb.is_some(), s.carousel, s.more_label, ex);
            }
            println!("CONT {}", p.cont.is_some());
        }
        Err(e) => println!("ERR {e}"),
    }
}
