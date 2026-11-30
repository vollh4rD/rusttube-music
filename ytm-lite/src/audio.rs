//! In-process playback with fast start:
//! 1. Resolve the AAC stream URL with YouTube's iOS player API (~0.2 s),
//!    falling back to yt-dlp when that's refused.
//! 2. Download it as parallel 1 MB `range=` chunks (single requests are throttled).
//! 3. Start decoding as soon as the first chunk lands; reads block until later
//!    chunks arrive. rodio/symphonia play it; no external player process.
use std::io::{Read, Seek, SeekFrom};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

const CHUNK: u64 = 1 << 20;
const IOS_UA: &str = "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";

#[derive(Default, Clone)]
pub struct State {
    pub loading: bool,
    pub paused: bool,
    pub pos: f64,
    pub dur: f64,
    pub ended: bool,
    pub error: Option<String>,
}

type Dec = rodio::Decoder<Stream>;

enum Cmd {
    Load(u64, String),
    Loaded(u64, Result<Dec, String>),
    Prefetch(String),
    TogglePause,
    Seek(f64),
    Volume(f32),
}

pub struct Audio {
    tx: mpsc::Sender<Cmd>,
    pub state: Arc<Mutex<State>>,
    gen: Mutex<u64>,
}

impl Audio {
    pub fn new(cookies: Arc<Mutex<Option<std::path::PathBuf>>>, repaint: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State { paused: true, ..Default::default() }));
        let (st, tx2) = (state.clone(), tx.clone());
        std::thread::spawn(move || run(rx, tx2, st, cookies, repaint));
        Self { tx, state, gen: Mutex::new(0) }
    }

    pub fn load(&self, video_id: &str) {
        let mut g = self.gen.lock().unwrap();
        *g += 1;
        let _ = self.tx.send(Cmd::Load(*g, video_id.into()));
    }
    pub fn prefetch(&self, video_id: &str) { let _ = self.tx.send(Cmd::Prefetch(video_id.into())); }
    pub fn toggle_pause(&self) { let _ = self.tx.send(Cmd::TogglePause); }
    pub fn seek(&self, s: f64) { let _ = self.tx.send(Cmd::Seek(s)); }
    pub fn volume(&self, v: f32) { let _ = self.tx.send(Cmd::Volume(v)); }
}

// ---------- stream URL ----------

/// (url, user agent to download it with)
fn ios_url(video_id: &str) -> Result<(String, &'static str), String> {
    let body = serde_json::json!({
        "context": { "client": { "clientName": "IOS", "clientVersion": "20.10.4", "deviceMake": "Apple",
            "deviceModel": "iPhone16,2", "osName": "iPhone", "osVersion": "18.3.2.22D82", "hl": "en" } },
        "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true,
    });
    let text = ureq::post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .set("User-Agent", IOS_UA)
        .timeout(Duration::from_secs(5))
        .send_json(body).map_err(|e| e.to_string())?
        .into_string().map_err(|e| e.to_string())?;
    // The response can contain raw control characters, which strict JSON rejects.
    let text: String = text.chars().map(|c| if c < ' ' { ' ' } else { c }).collect();
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    v["streamingData"]["adaptiveFormats"].as_array()
        .and_then(|f| f.iter().find(|x| x["itag"] == 140))
        .and_then(|x| x["url"].as_str())
        .map(|u| (u.to_string(), IOS_UA))
        .ok_or_else(|| format!("iOS player: {}", v["playabilityStatus"]["status"].as_str().unwrap_or("no stream")))
}

fn ytdlp_url(video_id: &str, cookies: Option<&std::path::Path>, fast: bool) -> Result<(String, &'static str), String> {
    let mut c = Command::new("yt-dlp");
    c.args(["-q", "--no-warnings", "--no-playlist", "-f", "bestaudio[ext=m4a]/140", "-g"]);
    // Asking only the visionOS client takes ~1.5 s instead of ~5 s for all clients.
    if fast { c.args(["--extractor-args", "youtube:player_client=visionos"]); }
    if let Some(p) = cookies { c.arg("--cookies").arg(p); }
    let out = c.arg(format!("https://music.youtube.com/watch?v={video_id}"))
        .output()
        .map_err(|e| format!("yt-dlp not found ({e}). Install: brew install yt-dlp"))?;
    let url = String::from_utf8_lossy(&out.stdout).lines().find(|l| l.starts_with("http")).unwrap_or("").to_string();
    if !url.is_empty() { return Ok((url, "Mozilla/5.0")) }
    Err(format!("yt-dlp: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("no audio stream")))
}

// ---------- progressive stream ----------

struct Shared {
    len: u64,
    state: Mutex<(Vec<u8>, Vec<bool>, Option<String>)>,
    cv: Condvar,
}

/// A Read+Seek view of a file that is still downloading; reads wait for their chunk.
#[derive(Clone)]
pub struct Stream {
    sh: Arc<Shared>,
    pos: u64,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.sh.len || buf.is_empty() { return Ok(0) }
        let idx = (self.pos / CHUNK) as usize;
        let mut st = self.sh.state.lock().unwrap();
        while !st.1[idx] {
            if let Some(e) = &st.2 { return Err(std::io::Error::other(e.clone())) }
            st = self.sh.cv.wait(st).unwrap();
        }
        let end = ((idx as u64 + 1) * CHUNK).min(self.sh.len);
        let n = (end - self.pos).min(buf.len() as u64) as usize;
        buf[..n].copy_from_slice(&st.0[self.pos as usize..self.pos as usize + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Stream {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.sh.len as i64 + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        self.pos = p.clamp(0, self.sh.len as i64) as u64;
        Ok(self.pos)
    }
}

fn get_range(url: &str, ua: &str, a: u64, b: u64) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    ureq::get(&format!("{url}&range={a}-{b}")).set("User-Agent", ua).timeout(Duration::from_secs(20)).call()
        .map_err(|e| e.to_string())?.into_reader().read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Fetch the first chunk now, the rest on 4 background threads.
fn start(url: &str, ua: &'static str) -> Result<Stream, String> {
    let clen = url.split(['&', '?']).find_map(|kv| kv.strip_prefix("clen=")).and_then(|v| v.parse::<u64>().ok());
    // Fetch the first and last chunk together: the decoder reads both while
    // opening, and some links are refused past the start (fail fast → fallback).
    let last_start = clen.filter(|&l| l > CHUNK).map(|l| (l - 1) / CHUNK * CHUNK);
    let (first, last) = std::thread::scope(|s| {
        let tail = last_start.map(|a| s.spawn(move || get_range(url, ua, a, clen.unwrap() - 1)));
        let first = get_range(url, ua, 0, CHUNK - 1);
        (first, tail.map(|h| h.join().unwrap_or_else(|_| Err("panic".into()))))
    });
    let first = first?;
    let last = last.transpose()?;
    let len = clen.unwrap_or(first.len() as u64);
    let n = len.div_ceil(CHUNK) as usize;
    let mut data = vec![0u8; len as usize];
    let k = first.len().min(data.len());
    data[..k].copy_from_slice(&first[..k]);
    let mut done = vec![false; n.max(1)];
    done[0] = true;
    if let (Some(a), Some(tail)) = (last_start, last) {
        let m = tail.len().min((len - a) as usize);
        data[a as usize..a as usize + m].copy_from_slice(&tail[..m]);
        done[n - 1] = true;
    }
    let sh = Arc::new(Shared { len, state: Mutex::new((data, done, None)), cv: Condvar::new() });
    let next = Arc::new(AtomicUsize::new(1));
    for _ in 0..4 {
        let (sh, next, url) = (sh.clone(), next.clone(), url.to_string());
        std::thread::spawn(move || loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n { return }
            if sh.state.lock().unwrap().1[i] { continue }
            let (a, b) = (i as u64 * CHUNK, ((i as u64 + 1) * CHUNK).min(len) - 1);
            let r = get_range(&url, ua, a, b).or_else(|_| get_range(&url, ua, a, b));
            let mut st = sh.state.lock().unwrap();
            match r {
                Ok(part) => {
                    let m = part.len().min((b - a + 1) as usize);
                    st.0[a as usize..a as usize + m].copy_from_slice(&part[..m]);
                    st.1[i] = true;
                }
                Err(e) => st.2 = Some(e),
            }
            drop(st);
            sh.cv.notify_all();
        });
    }
    Ok(Stream { sh, pos: 0 })
}

/// Open a song. The native iOS lookup (~0.3 s) and fast yt-dlp (~1.5 s) run
/// at the same time; the first that yields a working stream wins. Then
/// yt-dlp with all clients, then with the signed-in cookies.
fn open(video_id: &str, cookies: Option<std::path::PathBuf>) -> Result<Stream, String> {
    let (tx, rx) = mpsc::channel();
    for fast_native in [true, false] {
        let (tx, id) = (tx.clone(), video_id.to_string());
        std::thread::spawn(move || {
            let r = if fast_native { ios_url(&id) } else { ytdlp_url(&id, None, true) };
            let _ = tx.send(r.and_then(|(u, ua)| start(&u, ua)));
        });
    }
    drop(tx);
    let mut err = String::new();
    for r in rx.iter() {
        match r { Ok(s) => return Ok(s), Err(e) => err = e }
    }
    let r = ytdlp_url(video_id, None, false).and_then(|(u, ua)| start(&u, ua));
    let Err(e) = r else { return r };
    if !e.is_empty() { err = e }
    match &cookies {
        Some(p) => ytdlp_url(video_id, Some(p), false).and_then(|(u, ua)| start(&u, ua)).map_err(|_| err),
        None => Err(err),
    }
}

/// A song being opened (or opened) in the background, shared by prefetch and load.
type Pending = Arc<(Mutex<Option<Result<Stream, String>>>, Condvar)>;

fn begin(id: &str, cookies: Option<std::path::PathBuf>) -> Pending {
    let p: Pending = Arc::new((Mutex::new(None), Condvar::new()));
    let (p2, id) = (p.clone(), id.to_string());
    std::thread::spawn(move || {
        let r = open(&id, cookies);
        *p2.0.lock().unwrap() = Some(r);
        p2.1.notify_all();
    });
    p
}

fn wait(p: &Pending) -> Result<Stream, String> {
    let mut g = p.0.lock().unwrap();
    while g.is_none() { g = p.1.wait(g).unwrap(); }
    g.as_ref().unwrap().clone()
}

fn decode(s: Stream) -> Result<Dec, String> {
    let len = s.sh.len;
    rodio::Decoder::builder().with_data(s).with_byte_len(len).with_hint("m4a")
        .with_seekable(true).build().map_err(|e| format!("decode: {e}"))
}

fn run(
    rx: mpsc::Receiver<Cmd>,
    tx: mpsc::Sender<Cmd>,
    st: Arc<Mutex<State>>,
    cookies: Arc<Mutex<Option<std::path::PathBuf>>>,
    repaint: impl Fn(),
) {
    let Ok(mut stream) = rodio::OutputStreamBuilder::open_default_stream() else {
        st.lock().unwrap().error = Some("No audio output device".into());
        return;
    };
    stream.log_on_drop(false);
    let mut sink: Option<rodio::Sink> = None;
    let mut volume = 0.8f32;
    let mut current = 0u64;
    // Songs warmed by hover / up-next prefetch (most recent last).
    let mut warm: Vec<(String, Pending)> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Cmd::Load(gen, id)) => {
                current = gen;
                if let Some(s) = sink.take() { s.stop(); }
                *st.lock().unwrap() = State { loading: true, ..Default::default() };
                let p = match warm.iter().position(|(w, _)| *w == id) {
                    Some(i) => warm.remove(i).1,
                    None => begin(&id, cookies.lock().unwrap().clone()),
                };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let s = wait(&p).map(|mut s| { s.pos = 0; s });
                    let _ = tx.send(Cmd::Loaded(gen, s.and_then(decode)));
                });
            }
            Ok(Cmd::Prefetch(id)) => {
                if !warm.iter().any(|(w, _)| *w == id) {
                    warm.push((id.clone(), begin(&id, cookies.lock().unwrap().clone())));
                    if warm.len() > 4 { warm.remove(0); }
                }
            }
            Ok(Cmd::Loaded(gen, r)) if gen == current => {
                let mut s = st.lock().unwrap();
                s.loading = false;
                match r {
                    Ok(src) => {
                        s.dur = rodio::Source::total_duration(&src).map_or(0.0, |d| d.as_secs_f64());
                        let k = rodio::Sink::connect_new(stream.mixer());
                        k.set_volume(volume);
                        k.append(src);
                        sink = Some(k);
                        s.paused = false;
                    }
                    Err(e) => { s.error = Some(e); s.ended = true; }
                }
            }
            Ok(Cmd::Loaded(..)) => {}
            Ok(Cmd::TogglePause) => if let Some(k) = &sink {
                if k.is_paused() { k.play() } else { k.pause() }
            },
            Ok(Cmd::Seek(t)) => if let Some(k) = &sink { let _ = k.try_seek(Duration::from_secs_f64(t)); },
            Ok(Cmd::Volume(v)) => { volume = v; if let Some(k) = &sink { k.set_volume(v) } }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        let mut s = st.lock().unwrap();
        if let Some(k) = &sink {
            s.pos = k.get_pos().as_secs_f64();
            s.paused = k.is_paused();
            if k.empty() {
                sink = None;
                s.ended = true;
            }
        }
        let active = !s.paused || s.loading || s.ended;
        drop(s);
        if active { repaint(); }
    }
}
