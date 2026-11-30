//! YouTube Music InnerTube client. One generic parser turns any browse/search
//! response (Home, Explore, Charts, Moods, Library, artist, album, playlist,
//! search, Related) into a `Page` of sections, so the app shows exactly the
//! shelves YouTube Music itself serves.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const ORIGIN: &str = "https://music.youtube.com";
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: String,
    pub secs: u32,
    pub thumb: Option<String>,
    pub explicit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Target {
    Browse { id: String, params: Option<String> },
    Search { q: String, params: Option<String> },
    Song { id: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    pub thumb: Option<String>,
    pub target: Target,
    pub round: bool,
    pub wide: bool,
    pub track: Option<Track>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Button {
    pub label: String,
    pub target: Target,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "items")]
pub enum Body {
    Cards(Vec<Item>),
    Rows(Vec<Item>),
    Tracks(Vec<Track>),
    Buttons(Vec<Button>),
    Text(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub strapline: String,
    pub thumb: Option<String>,
    pub more: Option<Target>,
    pub more_label: String,
    pub carousel: bool,
    pub body: Body,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Header {
    pub title: String,
    pub subtitle: String,
    pub second: String,
    pub description: String,
    pub thumb: Option<String>,
    pub round: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chip {
    pub label: String,
    pub target: Target,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Page {
    pub header: Option<Header>,
    pub chips: Vec<Chip>,
    pub sections: Vec<Section>,
    pub cont: Option<(String, String)>, // (endpoint, token)
}

impl Page {
    pub fn tracks(&self) -> Vec<Track> {
        self.sections.iter().filter_map(|s| if let Body::Tracks(t) = &s.body { Some(t.clone()) } else { None })
            .flatten().collect()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Next {
    pub tracks: Vec<Track>,
    pub lyrics: Option<String>,
    pub related: Option<String>,
}

#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    cookie: String,
    sapisid: String,
    /// Which signed-in Google account (X-Goog-AuthUser) to act as.
    pub authuser: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub index: u32,
    pub name: String,
    pub handle: String,
    pub photo: Option<String>,
}

impl Client {
    pub fn new(cookie: &str) -> Result<Self, String> {
        let c = cookie.trim();
        let c = if c.to_ascii_lowercase().starts_with("cookie:") { &c[7..] } else { c };
        let cookie = c.trim().replace(['\n', '\r'], "");
        let sapisid = cookie_pairs(&cookie)
            .find(|(k, _)| *k == "SAPISID" || *k == "__Secure-3PAPISID")
            .map(|(_, v)| v.to_string())
            .ok_or("That session isn't signed in to YouTube (no SAPISID cookie). Sign in at music.youtube.com first.")?;
        Ok(Self { agent: ureq::AgentBuilder::new().user_agent(UA).build(), cookie, sapisid, authuser: 0 })
    }

    pub fn cookie(&self) -> &str { &self.cookie }

    fn auth(&self) -> String {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let hash = sha1_smol::Sha1::from(format!("{ts} {} {ORIGIN}", self.sapisid)).digest().to_string();
        format!("SAPISIDHASH {ts}_{hash}")
    }

    fn post(&self, endpoint: &str, query: &str, mut body: Value) -> Result<Value, String> {
        body["context"] = json!({ "client": {
            "clientName": "WEB_REMIX", "clientVersion": "1.20261124.13.00", "hl": "en"
        }});
        let url = format!("{ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false{query}");
        self.agent
            .post(&url)
            .set("Cookie", &self.cookie)
            .set("Authorization", &self.auth())
            .set("Origin", ORIGIN)
            .set("X-Origin", ORIGIN)
            .set("X-Goog-AuthUser", &self.authuser.to_string())
            .send_json(body)
            .map_err(|e| format!("{endpoint}: {e}"))?
            .into_json()
            .map_err(|e| e.to_string())
    }

    pub fn open(&self, t: &Target) -> Result<Page, String> {
        match t {
            Target::Browse { id, params } => {
                let mut b = json!({ "browseId": id });
                if let Some(p) = params { b["params"] = json!(p) }
                let mut page = parse_page(&self.post("browse", "", b)?, "browse");
                // Playlists and albums: load every track up front (like YTM's own scroll).
                if id.starts_with("VL") || id.starts_with("MPRE") {
                    for _ in 0..60 {
                        let Some((ep, tok)) = page.cont.take() else { break };
                        let more = self.more(&ep, &tok)?;
                        merge(&mut page, more);
                    }
                }
                Ok(page)
            }
            Target::Search { q, params } => {
                let mut b = json!({ "query": q });
                if let Some(p) = params { b["params"] = json!(p) }
                Ok(parse_page(&self.post("search", "", b)?, "search"))
            }
            Target::Song { .. } => Err("not a page".into()),
        }
    }

    pub fn more(&self, endpoint: &str, token: &str) -> Result<Page, String> {
        let q = format!("&ctoken={token}&continuation={token}&type=next");
        Ok(parse_page(&self.post(endpoint, &q, json!({ "continuation": token }))?, endpoint))
    }

    /// Up-next radio for a song, plus the ids of its Lyrics and Related tabs.
    pub fn next(&self, video_id: &str) -> Result<Next, String> {
        let r = self.post("next", "", json!({
            "videoId": video_id, "playlistId": format!("RDAMVM{video_id}"), "isAudioOnly": true,
            "enablePersistentPlaylistPanel": true, "tunerSettingValue": "AUTOMIX_SETTING_NORMAL",
        }))?;
        let mut n = Next::default();
        walk(&r, "playlistPanelVideoRenderer", &mut |it| {
            let Some(id) = it["videoId"].as_str() else { return };
            let by = runs(&it["longBylineText"]);
            let parts: Vec<&str> = by.split(" • ").collect();
            let duration = runs(&it["lengthText"]);
            n.tracks.push(Track {
                video_id: id.into(), title: runs(&it["title"]),
                artist: parts.first().unwrap_or(&"").to_string(),
                album: parts.get(1).unwrap_or(&"").to_string(),
                secs: parse_secs(&duration).unwrap_or(0), duration, thumb: thumb(it, 160),
                explicit: false,
            });
        });
        walk(&r, "tabRenderer", &mut |t| {
            if let Some(id) = t["endpoint"]["browseEndpoint"]["browseId"].as_str() {
                if id.starts_with("MPLY") { n.lyrics = Some(id.into()) }
                if id.starts_with("MPTR") { n.related = Some(id.into()) }
            }
        });
        Ok(n)
    }

    pub fn lyrics(&self, browse_id: &str) -> Result<Option<String>, String> {
        let r = self.post("browse", "", json!({ "browseId": browse_id }))?;
        Ok(find_key(&r, "musicDescriptionShelfRenderer").map(|d| runs(&d["description"])).filter(|s| !s.is_empty()))
    }

    /// Every Google account signed in to this browser session.
    pub fn accounts(&self) -> Vec<Account> {
        let mut out: Vec<Account> = Vec::new();
        for index in 0..6 {
            let c = Client { authuser: index, ..self.clone() };
            let Ok(r) = c.post("account/account_menu", "", json!({})) else { break };
            let Some(h) = find_key(&r, "activeAccountHeaderRenderer") else { break };
            let name = runs(&h["accountName"]);
            let handle = runs(&h["channelHandle"]);
            let photo = thumb(&h["accountPhoto"], 88);
            // Past the last signed-in account Google repeats the first one.
            if out.iter().any(|a| a.name == name && a.handle == handle && a.photo == photo) { continue }
            out.push(Account { index, name, handle, photo });
        }
        out
    }

    /// The account whose YouTube Music library has the most in it.
    pub fn best_account(&self, accounts: &[Account]) -> u32 {
        accounts.iter().map(|a| {
            let c = Client { authuser: a.index, ..self.clone() };
            let n = c.post("browse", "", json!({ "browseId": "FEmusic_liked_playlists" }))
                .map(|r| r.to_string().matches("musicTwoRowItemRenderer").count()).unwrap_or(0);
            (n, a.index)
        }).max().map_or(0, |(_, i)| i)
    }

    pub fn create_playlist(&self, title: &str) -> Result<(), String> {
        self.post("playlist/create", "", json!({ "title": title, "privacyStatus": "PRIVATE" })).map(|_| ())
    }

    pub fn dislike(&self, video_id: &str) -> Result<(), String> {
        self.post("like/dislike", "", json!({ "target": { "videoId": video_id } })).map(|_| ())
    }

    pub fn rate(&self, video_id: &str, like: bool) -> Result<(), String> {
        let ep = if like { "like/like" } else { "like/removelike" };
        self.post(ep, "", json!({ "target": { "videoId": video_id } })).map(|_| ())
    }
}

pub fn cookie_pairs(c: &str) -> impl Iterator<Item = (&str, &str)> {
    c.split(';').filter_map(|kv| kv.trim().split_once('='))
}

/// Append a continuation page onto `page`.
pub fn merge(page: &mut Page, more: Page) {
    for s in more.sections {
        let last = page.sections.last_mut().filter(|l| s.title.is_empty() && l.title != "Top result");
        match (last, s.body) {
            (Some(Section { body: Body::Tracks(a), .. }), Body::Tracks(b)) if s.title.is_empty() => a.extend(b),
            (Some(Section { body: Body::Cards(a), .. }), Body::Cards(b)) if s.title.is_empty() => a.extend(b),
            (Some(Section { body: Body::Rows(a), .. }), Body::Rows(b)) if s.title.is_empty() => a.extend(b),
            (_, body) => page.sections.push(Section { body, ..s }),
        }
    }
    page.cont = more.cont;
}

// ---------- parsing ----------

const HEADERS: &[&str] = &[
    "musicImmersiveHeaderRenderer", "musicVisualHeaderRenderer",
    "musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer",
];

fn parse_page(r: &Value, endpoint: &str) -> Page {
    let mut p = Page::default();
    for (i, key) in HEADERS.iter().enumerate() {
        if let Some(h) = find_key(r, key) {
            let desc = find_key(h, "description")
                .map(|d| { let s = runs(d); if s.is_empty() { runs(&d["musicDescriptionShelfRenderer"]["description"]) } else { s } })
                .unwrap_or_default();
            p.header = Some(Header {
                title: runs(&h["title"]),
                subtitle: [runs(&h["straplineTextOne"]), runs(&h["subtitle"]), runs(&h["subscriptionButton"]["subscribeButtonRenderer"]["subscriberCountText"])]
                    .into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" • "),
                second: runs(&h["secondSubtitle"]),
                description: desc,
                thumb: thumb(h, 544),
                round: i < 2,
            });
            break;
        }
    }
    walk(r, "chipCloudChipRenderer", &mut |c| {
        if let Some(target) = target_of(&c["navigationEndpoint"]) {
            p.chips.push(Chip { label: runs(&c["text"]), target, selected: c["isSelected"].as_bool().unwrap_or(false) });
        }
    });
    let mut raw = Vec::new();
    shelves(r, &mut raw);
    // Newer layouts (search "All") wrap every result in its own section: join neighbours.
    let tmp = Page { sections: raw, ..Default::default() };
    let mut joined = Page::default();
    merge(&mut joined, tmp);
    p.sections = joined.sections;
    // Album tracks omit artist and art: take them from the album header.
    if let Some(h) = p.header.as_ref().filter(|h| !h.round) {
        let artist = h.subtitle.split(" • ").next().unwrap_or("").to_string();
        let art = h.thumb.as_deref().map(|u| resize(u, 160));
        for sec in &mut p.sections {
            if let Body::Tracks(ts) = &mut sec.body {
                for t in ts.iter_mut() {
                    if t.artist.is_empty() { t.artist = artist.clone() }
                    if t.album.is_empty() && sec.title.is_empty() { t.album = h.title.clone() }
                    if t.thumb.is_none() { t.thumb = art.clone() }
                }
            }
        }
    }
    p.sections.retain(|s| !matches!(&s.body, Body::Tracks(v) if v.is_empty()) && !matches!(&s.body, Body::Cards(v) | Body::Rows(v) if v.is_empty()));
    let mut tok = None;
    walk(r, "continuationCommand", &mut |c| if let Some(t) = c["token"].as_str() { tok = Some(t.to_string()) });
    walk(r, "nextContinuationData", &mut |c| if let Some(t) = c["continuation"].as_str() { tok = Some(t.to_string()) });
    p.cont = tok.map(|t| (endpoint.to_string(), t));
    p
}

fn push(out: &mut Vec<Section>, title: String, strapline: String, more: Option<Target>, body: Body) {
    out.push(Section { title, strapline, thumb: None, more, more_label: "More".into(), carousel: false, body });
}

fn carousel(out: &mut Vec<Section>, s: &Value) {
    let h = &s["header"];
    let h = h.as_object().and_then(|m| m.values().next()).unwrap_or(h);
    let btn = &h["moreContentButton"]["buttonRenderer"];
    let (cards, tracks) = items(&s["contents"]);
    let body = if !tracks.is_empty() && cards.is_empty() { Body::Tracks(tracks) } else { Body::Cards(cards) };
    let label = runs(&btn["text"]);
    out.push(Section {
        title: runs(&h["title"]),
        strapline: runs(&h["strapline"]),
        thumb: h.get("thumbnail").and_then(|t| thumb(t, 120)),
        more: target_of(&btn["navigationEndpoint"]),
        more_label: if label.is_empty() { "More".into() } else { label },
        carousel: true,
        body,
    });
}

/// Walk the response in document order, turning each shelf renderer into a Section.
fn shelves(v: &Value, out: &mut Vec<Section>) {
    match v {
        Value::Array(a) => a.iter().for_each(|c| shelves(c, out)),
        Value::Object(m) => {
            for (k, s) in m {
                match k.as_str() {
                    "musicCarouselShelfRenderer" | "musicImmersiveCarouselShelfRenderer" => carousel(out, s),
                    "musicShelfRenderer" | "musicPlaylistShelfRenderer" | "musicShelfContinuation" | "musicPlaylistShelfContinuation" => {
                        let more = target_of(&s["bottomEndpoint"]);
                        let (rows, tracks) = items(&s["contents"]);
                        let body = if !tracks.is_empty() { Body::Tracks(tracks) } else { Body::Rows(rows) };
                        push(out, runs(&s["title"]), String::new(), more, body);
                    }
                    "gridRenderer" | "gridContinuation" => {
                        let title = runs(&s["header"]["gridHeaderRenderer"]["title"]);
                        let mut buttons = Vec::new();
                        for c in s["items"].as_array().into_iter().flatten() {
                            let b = &c["musicNavigationButtonRenderer"];
                            if let Some(target) = target_of(&b["clickCommand"]) {
                                let argb = b["solid"]["leftStripeColor"].as_u64().unwrap_or(0xffff3040);
                                buttons.push(Button { label: runs(&b["buttonText"]), target,
                                    color: [(argb >> 16) as u8, (argb >> 8) as u8, argb as u8] });
                            }
                        }
                        if !buttons.is_empty() {
                            push(out, title, String::new(), None, Body::Buttons(buttons));
                        } else {
                            let (cards, tracks) = items(&s["items"]);
                            if cards.is_empty() { push(out, title, String::new(), None, Body::Tracks(tracks)) }
                            else { push(out, title, String::new(), None, Body::Cards(cards)) }
                        }
                    }
                    "musicCardShelfRenderer" => {
                        let target = target_of(&s["title"]["runs"][0]["navigationEndpoint"]).or_else(|| target_of(&s["onTap"]));
                        if let Some(target) = target {
                            let pt = find_key(&s["title"], "pageType").and_then(|x| x.as_str()).unwrap_or("");
                            let item = Item { title: runs(&s["title"]), subtitle: runs(&s["subtitle"]), thumb: thumb(s, 226),
                                round: pt.contains("ARTIST"), wide: false, track: None, target };
                            push(out, "Top result".into(), String::new(), None, Body::Cards(vec![item]));
                        }
                        let (_, tracks) = items(&s["contents"]);
                        if !tracks.is_empty() { push(out, String::new(), String::new(), None, Body::Tracks(tracks)) }
                    }
                    "musicDescriptionShelfRenderer" => {
                        push(out, runs(&s["header"]), String::new(), None, Body::Text(runs(&s["description"])));
                    }
                    "musicResponsiveListItemRenderer" | "musicTwoRowItemRenderer" => {
                        // Loose items in a continuation response.
                        let (cards, tracks) = items(&Value::Array(vec![json!({ k.clone(): s.clone() })]));
                        if !tracks.is_empty() { push(out, String::new(), String::new(), None, Body::Tracks(tracks)) }
                        else if k == "musicTwoRowItemRenderer" { push(out, String::new(), String::new(), None, Body::Cards(cards)) }
                        else { push(out, String::new(), String::new(), None, Body::Rows(cards)) }
                    }
                    "chipCloudRenderer" | "header" | "frameworkUpdates" | "responseContext" => {}
                    k if HEADERS.contains(&k) => {}
                    _ => shelves(s, out),
                }
            }
        }
        _ => {}
    }
}

/// Split shelf contents into navigable items and playable tracks.
fn items(contents: &Value) -> (Vec<Item>, Vec<Track>) {
    let (mut cards, mut tracks) = (Vec::new(), Vec::new());
    for c in contents.as_array().into_iter().flatten() {
        if let Some(it) = c.get("musicTwoRowItemRenderer") {
            cards.extend(two_row(it));
        } else if let Some(it) = c.get("musicResponsiveListItemRenderer") {
            if let Some(t) = track(it) { tracks.push(t) } else if let Some(i) = responsive_item(it) { cards.push(i) }
        }
    }
    (cards, tracks)
}

fn page_type(v: &Value) -> String {
    find_key(v, "pageType").and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn target_of(nav: &Value) -> Option<Target> {
    if let Some(id) = nav["browseEndpoint"]["browseId"].as_str() {
        return Some(Target::Browse { id: id.into(), params: nav["browseEndpoint"]["params"].as_str().map(Into::into) });
    }
    if let Some(q) = nav["searchEndpoint"]["query"].as_str() {
        return Some(Target::Search { q: q.into(), params: nav["searchEndpoint"]["params"].as_str().map(Into::into) });
    }
    nav["watchEndpoint"]["videoId"].as_str().map(|v| Target::Song { id: v.into() })
}

fn col(it: &Value, i: usize) -> String {
    runs(&it["flexColumns"][i]["musicResponsiveListItemFlexColumnRenderer"]["text"])
}

fn track(it: &Value) -> Option<Track> {
    let pt = page_type(&it["navigationEndpoint"]);
    if pt.contains("ARTIST") || pt.contains("ALBUM") || pt.contains("PLAYLIST") { return None }
    let video_id = it["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| find_key(&it["overlay"], "watchEndpoint").and_then(|w| w["videoId"].as_str()))
        .or_else(|| find_key(&it["flexColumns"], "watchEndpoint").and_then(|w| w["videoId"].as_str()))?;
    let meta = [col(it, 1), col(it, 2)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" • ");
    let mut parts: Vec<&str> = meta.split(" • ").filter(|p| !p.is_empty()).collect();
    if matches!(parts.first(), Some(&"Song") | Some(&"Video") | Some(&"Episode")) { parts.remove(0); }
    let mut duration = runs(&it["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"]);
    if let Some(i) = parts.iter().position(|p| parse_secs(p).is_some()) {
        let d = parts.remove(i);
        if duration.is_empty() { duration = d.to_string() }
    }
    parts.retain(|p| !p.ends_with(" plays") && !p.ends_with(" views"));
    Some(Track {
        video_id: video_id.into(),
        title: col(it, 0),
        artist: parts.first().map(|s| s.to_string()).unwrap_or_default(),
        album: parts.get(1).map(|s| s.to_string()).unwrap_or_default(),
        secs: parse_secs(&duration).unwrap_or(0),
        duration,
        thumb: thumb(it, 160),
        explicit: it["badges"].to_string().contains("EXPLICIT"),
    })
}

fn responsive_item(it: &Value) -> Option<Item> {
    let target = target_of(&it["navigationEndpoint"])?;
    let pt = page_type(&it["navigationEndpoint"]);
    Some(Item { title: col(it, 0), subtitle: col(it, 1), thumb: thumb(it, 160), round: pt.contains("ARTIST"), wide: false, track: None, target })
}

fn two_row(it: &Value) -> Option<Item> {
    let nav = &it["navigationEndpoint"];
    let target = target_of(nav)?;
    let pt = page_type(nav);
    let track = if let Target::Song { id } = &target {
        Some(Track { video_id: id.clone(), title: runs(&it["title"]), artist: runs(&it["subtitle"]).split(" • ").last().unwrap_or("").into(),
            album: String::new(), duration: String::new(), secs: 0, thumb: thumb(it, 226), explicit: false })
    } else { None };
    let wide = it["aspectRatio"].as_str().is_some_and(|a| a.contains("16_9"));
    Some(Item { title: runs(&it["title"]), subtitle: runs(&it["subtitle"]), thumb: thumb(it, if wide { 400 } else { 226 }), round: pt.contains("ARTIST"), wide, track, target })
}

/// Thumbnail URL resized server-side to about `px` pixels.
fn thumb(it: &Value, px: u32) -> Option<String> {
    let url = find_key(it, "thumbnails")?.as_array()?.last()?["url"].as_str()?;
    Some(resize(url, px))
}

pub fn resize(url: &str, px: u32) -> String {
    match url.rfind("=w") {
        Some(i) if url.contains("googleusercontent") || url.contains("ggpht") => format!("{}=w{px}-h{px}-l90-rj", &url[..i]),
        _ => url.to_string(),
    }
}

pub fn parse_secs(s: &str) -> Option<u32> {
    let mut t = 0;
    for p in s.split(':') { t = t * 60 + p.parse::<u32>().ok()?; }
    s.contains(':').then_some(t)
}

fn runs(v: &Value) -> String {
    if let Some(s) = v["simpleText"].as_str() { return s.to_string() }
    v["runs"].as_array().map(|r| r.iter().filter_map(|x| x["text"].as_str()).collect()).unwrap_or_default()
}

/// Call `f` on every object stored under `key`, anywhere in the tree.
fn walk(v: &Value, key: &str, f: &mut dyn FnMut(&Value)) {
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                if k == key { f(child) } else { walk(child, key, f) }
            }
        }
        Value::Array(a) => a.iter().for_each(|c| walk(c, key, f)),
        _ => {}
    }
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|c| find_key(c, key))),
        Value::Array(a) => a.iter().find_map(|c| find_key(c, key)),
        _ => None,
    }
}
