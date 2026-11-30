//! Lyrics from LRCLIB (https://lrclib.net), synced when available.
use serde_json::Value;

pub struct Lyrics {
    /// (start seconds, line). Times are all 0 for plain lyrics.
    pub lines: Vec<(f64, String)>,
    pub synced: bool,
}

pub fn fetch(artist: &str, title: &str, secs: u32) -> Option<Lyrics> {
    let agent = ureq::AgentBuilder::new().user_agent("ytm-lite/0.1").build();
    let exact = agent
        .get("https://lrclib.net/api/get")
        .query("artist_name", artist)
        .query("track_name", title)
        .query("duration", &secs.to_string())
        .call()
        .ok()
        .and_then(|r| r.into_json::<Value>().ok());
    let v = exact.or_else(|| {
        let r: Value = agent.get("https://lrclib.net/api/search")
            .query("q", &format!("{artist} {title}")).call().ok()?.into_json().ok()?;
        r.as_array()?.first().cloned()
    })?;
    if let Some(s) = v["syncedLyrics"].as_str().filter(|s| !s.is_empty()) {
        let lines = s.lines().filter_map(parse_lrc).collect::<Vec<_>>();
        if !lines.is_empty() { return Some(Lyrics { lines, synced: true }); }
    }
    let plain = v["plainLyrics"].as_str()?;
    Some(Lyrics { lines: plain.lines().map(|l| (0.0, l.to_string())).collect(), synced: false })
}

fn parse_lrc(l: &str) -> Option<(f64, String)> {
    let (t, text) = l.strip_prefix('[')?.split_once(']')?;
    let (m, s) = t.split_once(':')?;
    Some((m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?, text.trim().to_string()))
}
