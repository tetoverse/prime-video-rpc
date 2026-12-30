#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod discord;
mod http;
mod media;
mod uia;

use discord::DiscordIpc;
use media::{MediaClockReader, PlaybackClock};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uia::{ProbeEvent, UiaReader};
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

#[derive(Deserialize, Clone)]
struct Config {
    client_id: String,
    #[serde(default = "default_true")]
    use_watching_type: bool,
    #[serde(default = "default_true")]
    fetch_posters: bool,
    #[serde(default = "default_true")]
    show_browsing: bool,
    #[serde(default)]
    default_large_image: String,
    #[serde(default)]
    small_image: String,
    #[serde(default = "default_true")]
    show_button: bool,
    #[serde(default = "default_button_label")]
    button_label: String,
    #[serde(default = "default_button_url")]
    button_url: String,
    #[serde(default = "default_poll_ms")]
    poll_interval_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_button_label() -> String {
    "Watch on Prime Video".to_string()
}
fn default_button_url() -> String {
    "https://www.primevideo.com".to_string()
}
fn default_poll_ms() -> u64 {
    2000
}

fn base_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn log_line(log_path: &PathBuf, msg: &str) {
    let ts = now_secs();
    if let Ok(meta) = fs::metadata(log_path) {
        if meta.len() > 262_144 {
            let _ = fs::write(log_path, "");
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "[{ts}] {msg}");
    }
    #[cfg(debug_assertions)]
    println!("[{ts}] {msg}");
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn clip(s: &str, max_chars: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max_chars {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn pad_min2(s: String) -> String {
    if s.chars().count() < 2 {
        format!("{s} ")
    } else {
        s
    }
}

fn format_mmss(sec: f64) -> String {
    let s = sec.max(0.0) as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let rem = s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{rem:02}")
    } else {
        format!("{m:02}:{rem:02}")
    }
}

fn parse_doc_title(raw: &str) -> (String, Option<u32>, bool) {
    let mut t = raw.trim();
    for prefix in [
        "Amazon Prime Video:",
        "Amazon Prime Video -",
        "Prime Video:",
        "Prime Video -",
        "Prime Video |",
    ] {
        if t.len() >= prefix.len() && t[..prefix.len()].eq_ignore_ascii_case(prefix) {
            t = t[prefix.len()..].trim();
            break;
        }
    }
    for suffix in ["— Mozilla Firefox", "- Prime Video", "| Prime Video"] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.trim();
        }
    }
    if t.is_empty() || t.eq_ignore_ascii_case("Prime Video") || t.eq_ignore_ascii_case("Amazon Prime Video") {
        return (String::new(), None, false);
    }

    let lower = t.to_ascii_lowercase();
    for marker in [" - season ", " - sezon ", ": season ", ": sezon "] {
        if let Some(idx) = lower.find(marker) {
            let show = t[..idx].trim().to_string();
            let rest = t[idx + marker.len()..].trim();
            let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(season) = num_str.parse::<u32>() {
                return (show, Some(season), true);
            }
        }
    }

    (t.to_string(), None, false)
}

fn parse_hud_subtitle(sub: &str) -> (Option<u32>, Option<u32>, String) {
    let s = sub.trim();
    if s.is_empty() {
        return (None, None, String::new());
    }
    let lower = s.to_ascii_lowercase();

    // e.g. "Season 1, Ep. 19 A Dozen Red Roses" or "1. Sezon, 19. Bölüm - Title"
    if lower.starts_with("season ")
        || lower.starts_with("sezon ")
        || ((lower.contains("season") || lower.contains("sezon"))
            && (lower.contains("ep") || lower.contains("böl")))
    {
        let mut nums = Vec::new();
        let mut rest_idx = 0;
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() && nums.len() < 2 {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if let Ok(n) = s[start..i].parse::<u32>() {
                    nums.push(n);
                    rest_idx = i;
                }
            } else {
                i += 1;
            }
        }
        if nums.len() == 2 {
            let mut rest = s[rest_idx..].trim();
            for prefix in [". Bölüm", ". bölüm", "Bölüm", "bölüm", "Böl.", "böl."] {
                if let Some(stripped) = rest.strip_prefix(prefix) {
                    rest = stripped.trim();
                }
            }
            let title = rest
                .trim_start_matches(|c: char| matches!(c, ' ' | '-' | '–' | '—' | ':' | '.' | ','))
                .trim()
                .to_string();
            return (Some(nums[0]), Some(nums[1]), title);
        }
    }

    // e.g. "Ep. 20 Red Sauce" or "Episode 20 - Red Sauce"
    if lower.starts_with("ep.") || lower.starts_with("ep ") || lower.starts_with("episode ") {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() && !bytes[i].is_ascii_digit() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > start {
            if let Ok(ep) = s[start..i].parse::<u32>() {
                let title = s[i..]
                    .trim_start_matches(|c: char| matches!(c, ' ' | '-' | '–' | '—' | ':' | '.' | ','))
                    .trim()
                    .to_string();
                return (None, Some(ep), title);
            }
        }
    }

    // e.g. "S1 E19 - Title"
    let bytes = s.as_bytes();
    if bytes.len() >= 4
        && (bytes[0] == b'S' || bytes[0] == b's')
        && bytes[1].is_ascii_digit()
    {
        let mut i = 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if let Ok(season) = s[1..i].parse::<u32>() {
            while i < bytes.len() && matches!(bytes[i], b' ' | b'.' | b'-') {
                i += 1;
            }
            if i + 1 < bytes.len()
                && matches!(bytes[i], b'E' | b'e' | b'B' | b'b')
                && bytes[i + 1].is_ascii_digit()
            {
                let e_start = i + 1;
                let mut k = e_start;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if let Ok(ep) = s[e_start..k].parse::<u32>() {
                    let title = s[k..]
                        .trim_start_matches(|c: char| matches!(c, ' ' | '-' | '–' | '—' | ':'))
                        .trim()
                        .to_string();
                    return (Some(season), Some(ep), title);
                }
            }
        }
    }

    (None, None, s.to_string())
}

fn parse_hms(tok: &str) -> Option<f64> {
    let clean = tok.trim().trim_start_matches('-');
    let parts: Vec<u64> = clean.split(':').filter_map(|p| p.trim().parse().ok()).collect();
    match parts.len() {
        2 => Some((parts[0] * 60 + parts[1]) as f64),
        3 => Some((parts[0] * 3600 + parts[1] * 60 + parts[2]) as f64),
        _ => None,
    }
}

fn parse_hud_time(text: &str) -> Option<(f64, f64)> {
    let (left, right) = text.split_once('/')?;
    let elapsed = parse_hms(left)?;
    let remaining = parse_hms(right)?;
    Some((elapsed, elapsed + remaining))
}

#[derive(Default)]
struct Tracker {
    show: String,
    season: Option<u32>,
    episode: Option<u32>,
    episode_title: String,
    is_series: bool,
    url: String,
    player_open: bool,
    paused: bool,
    // Remember live episode overrides from player HUD / auto-advance so HUD fade-out
    // does NOT revert back to the stale background detail page's "Resume S1 E19" button.
    live_override_url: String,
    live_season: Option<u32>,
    live_episode: Option<u32>,
    live_ep_title: String,
    anchor_pos: Option<f64>,
    anchor_dur: Option<f64>,
    anchor_wall: Option<f64>,
    anchor_source: &'static str,
    last_caption: String,
}

impl Tracker {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn current_position(&self, now: f64) -> Option<f64> {
        let mut pos = self.anchor_pos?;
        if !self.paused {
            if let Some(wall) = self.anchor_wall {
                pos += (now - wall).max(0.0);
            }
        }
        if let Some(dur) = self.anchor_dur {
            if dur > 0.0 {
                pos = pos.min(dur);
            }
        }
        Some(pos)
    }

    fn update(&mut self, ev: ProbeEvent, clock: Option<PlaybackClock>, now: f64) -> bool {
        match ev {
            ProbeEvent::Idle => {
                self.reset();
                false
            }
            ProbeEvent::BackgroundTab { tab_title } => {
                let (tab_show, tab_season, tab_series) = parse_doc_title(&tab_title);
                if !tab_show.is_empty() && tab_show.eq_ignore_ascii_case(&self.show) {
                    if let Some(c) = clock {
                        self.apply_clock(c, now);
                    }
                    return true;
                }
                self.reset();
                self.show = if tab_show.is_empty() {
                    "Prime Video".to_string()
                } else {
                    tab_show
                };
                self.season = tab_season;
                self.is_series = tab_series;
                self.player_open = clock.is_some();
                if let Some(c) = clock {
                    self.apply_clock(c, now);
                }
                true
            }
            ProbeEvent::Active {
                doc_title,
                url,
                player_open,
                meta,
                hud,
            } => {
                let (doc_show, doc_season, doc_series) = parse_doc_title(&doc_title);
                let (hud_show, hud_s, hud_e, hud_ep_title) = if let Some(ref h) = hud {
                    let (hs, he, ht) = parse_hud_subtitle(&h.subtitle);
                    (h.title.trim().to_string(), hs, he, ht)
                } else {
                    (String::new(), None, None, String::new())
                };

                let show = if !hud_show.is_empty() { hud_show } else { doc_show };

                // Clear live override if navigated to a different show/season URL or closed player
                if !url.is_empty() && url != self.live_override_url {
                    self.live_override_url.clear();
                    self.live_season = None;
                    self.live_episode = None;
                    self.live_ep_title.clear();
                }

                // 1. Live HUD always wins and gets persisted for this URL
                if player_open && (hud_e.is_some() || !hud_ep_title.is_empty()) {
                    self.live_override_url = url.clone();
                    if hud_s.is_some() {
                        self.live_season = hud_s;
                    }
                    if hud_e.is_some() {
                        self.live_episode = hud_e;
                    }
                    if !hud_ep_title.is_empty() {
                        self.live_ep_title = hud_ep_title.clone();
                    } else if let Some(ep) = hud_e {
                        if let Some(t) = meta.episodes.get(&ep) {
                            self.live_ep_title = t.clone();
                        }
                    }
                } else if player_open && self.player_open {
                    // 2. Smart auto-advance detection if user transitioned to next episode while HUD was hidden:
                    //    Previous position was near end (or duration changed) and new clock starts near 0:00.
                    if let Some(ref c) = clock {
                        let prev_pos = self.current_position(now).unwrap_or(0.0);
                        let prev_dur = self.anchor_dur.unwrap_or(0.0);
                        let near_end = prev_dur > 300.0 && prev_pos >= prev_dur - 240.0;
                        let dur_changed = prev_dur > 300.0
                            && c.duration_sec > 300.0
                            && (c.duration_sec - prev_dur).abs() >= 10.0;
                        let restarted = c.position_sec < 45.0 && prev_pos > 120.0;

                        if (near_end || dur_changed) && restarted {
                            if let Some(cur_ep) = self.episode {
                                let next_ep = cur_ep + 1;
                                if let Some(next_title) = meta.episodes.get(&next_ep) {
                                    self.live_override_url = url.clone();
                                    self.live_season = self.season.or(meta.season).or(doc_season);
                                    self.live_episode = Some(next_ep);
                                    self.live_ep_title = next_title.clone();
                                }
                            }
                        }
                    }
                }

                let season = if player_open {
                    hud_s.or(self.live_season).or(meta.season).or(doc_season)
                } else {
                    meta.season.or(doc_season)
                };
                let episode = if player_open {
                    hud_e.or(self.live_episode).or(meta.episode)
                } else {
                    meta.episode
                };
                let ep_title = if player_open {
                    if !hud_ep_title.is_empty() {
                        hud_ep_title
                    } else if !self.live_ep_title.is_empty() {
                        self.live_ep_title.clone()
                    } else if let Some(ep) = episode {
                        meta.episodes
                            .get(&ep)
                            .cloned()
                            .unwrap_or_else(|| meta.episode_title.clone())
                    } else {
                        meta.episode_title.clone()
                    }
                } else {
                    meta.episode_title.clone()
                };
                let is_series = doc_series || season.is_some() || episode.is_some();

                let changed = !show.eq_ignore_ascii_case(&self.show)
                    || season != self.season
                    || episode != self.episode;
                if changed {
                    self.anchor_pos = None;
                    self.anchor_dur = None;
                    self.anchor_wall = None;
                    self.anchor_source = "";
                    self.paused = false;
                }

                self.show = if show.is_empty() {
                    "Prime Video".to_string()
                } else {
                    show
                };
                self.season = season;
                self.episode = episode;
                self.episode_title = ep_title;
                self.is_series = is_series;
                if url.starts_with("https://") {
                    self.url = url;
                }

                let was_playing = self.player_open;
                self.player_open = player_open;

                if !player_open {
                    self.live_override_url.clear();
                    self.live_season = None;
                    self.live_episode = None;
                    self.live_ep_title.clear();
                    self.paused = false;
                    self.anchor_pos = None;
                    self.anchor_dur = None;
                    self.anchor_wall = None;
                    self.anchor_source = "";
                    return true;
                }

                // Prefer exact browser playback clock (accurate pause/play + seek + exact seconds)
                if let Some(c) = clock {
                    self.apply_clock(c, now);
                    return true;
                }

                let mut hud_pos_dur: Option<(f64, f64)> = None;

                if let Some(h) = hud {
                    let hud_paused = h.paused;
                    if let Some(new_paused) = h.paused {
                        if new_paused && !self.paused {
                            if let Some(cur) = self.current_position(now) {
                                self.anchor_pos = Some(cur);
                                self.anchor_wall = Some(now);
                            }
                        } else if !new_paused && self.paused && self.anchor_pos.is_some() {
                            self.anchor_wall = Some(now);
                        }
                        self.paused = new_paused;
                    }

                    if !h.caption.is_empty() && h.caption != self.last_caption {
                        self.last_caption = h.caption;
                        if self.paused && hud_paused.is_none() {
                            self.paused = false;
                            if self.anchor_pos.is_some() {
                                self.anchor_wall = Some(now);
                            }
                        }
                    }

                    if !h.time_text.is_empty() {
                        hud_pos_dur = parse_hud_time(&h.time_text);
                    }
                    if hud_pos_dur.is_none() {
                        if let (Some(val), Some(max)) = (h.slider_value, h.slider_max) {
                            if max > 120.0 {
                                hud_pos_dur = Some((val, max));
                            }
                        }
                    }
                }

                if let Some((pos, dur)) = hud_pos_dur {
                    if dur > 0.0 {
                        self.anchor_pos = Some(pos);
                        self.anchor_dur = Some(dur);
                        self.anchor_wall = Some(now);
                        self.anchor_source = "hud";
                    }
                } else if self.anchor_source.is_empty() || !was_playing {
                    if let Some(dur_min) = meta.duration_min {
                        if dur_min > 0 {
                            let dur_sec = (dur_min * 60) as f64;
                            let pos_sec = match meta.remaining_min {
                                Some(rem) if rem <= dur_min => ((dur_min - rem) * 60) as f64,
                                _ => 0.0,
                            };
                            self.anchor_pos = Some(pos_sec);
                            self.anchor_dur = Some(dur_sec);
                            self.anchor_wall = Some(now);
                            self.anchor_source = "card";
                        }
                    } else if self.anchor_wall.is_none() {
                        self.anchor_pos = Some(0.0);
                        self.anchor_dur = None;
                        self.anchor_wall = Some(now);
                        self.anchor_source = "start";
                    }
                }

                true
            }
        }
    }

    fn apply_clock(&mut self, c: PlaybackClock, now: f64) {
        self.paused = !c.playing;
        let mut pos = c.position_sec;
        if c.playing && c.last_updated_unix > 0.0 {
            let elapsed = now - c.last_updated_unix;
            if (0.0..86400.0).contains(&elapsed) {
                pos += elapsed;
            }
        }
        if c.duration_sec > 0.0 {
            pos = pos.min(c.duration_sec);
            self.anchor_dur = Some(c.duration_sec);
        }
        self.anchor_pos = Some(pos.max(0.0));
        self.anchor_wall = Some(now);
        self.anchor_source = "clock";
    }
}

fn build_activity(
    t: &Tracker,
    cfg: &Config,
    poster: &str,
    now: f64,
) -> (Value, String, String, String, Option<(i64, i64)>) {
    // Exact requested layout:
    //   Big bold (details): Show name                 e.g. "The Mentalist"
    //   Below (state):      Season X Episode Y        e.g. "Season 1 Episode 19"
    //   Hover (large_text): Episode title             e.g. "A Dozen Red Roses"
    let (details, state, hover_text) = if !t.player_open {
        if !t.show.eq_ignore_ascii_case("prime video") {
            let line2 = t
                .season
                .map(|s| format!("Season {s} • Browsing"))
                .unwrap_or_else(|| "Browsing".to_string());
            (t.show.clone(), line2, t.show.clone())
        } else {
            ("Prime Video".to_string(), "Browsing".to_string(), "Prime Video".to_string())
        }
    } else {
        let code = match (t.season, t.episode) {
            (Some(s), Some(e)) => format!("Season {s} Episode {e}"),
            (Some(s), None) => format!("Season {s}"),
            _ => "Movie".to_string(),
        };
        let state_str = if t.paused {
            format!("{code} • Paused")
        } else {
            code.clone()
        };
        let hover_str = if !t.episode_title.is_empty() {
            t.episode_title.clone()
        } else {
            t.show.clone()
        };
        (t.show.clone(), state_str, hover_str)
    };

    let details = pad_min2(clip(&details, 128));
    let state = pad_min2(clip(&state, 128));
    let large_text = pad_min2(clip(&hover_text, 128));

    let mut activity = json!({
        "name": "Prime Video",
        "details": details,
        "state": state,
    });
    if cfg.use_watching_type {
        activity["type"] = json!(3);
    }

    let mut ts_bucket = None;
    if t.player_open && !t.paused {
        if let Some(pos) = t.current_position(now) {
            let start_ts = (now - pos) as i64;
            if let Some(dur) = t.anchor_dur {
                if dur > 0.0 {
                    let end_ts = start_ts + dur as i64;
                    activity["timestamps"] = json!({ "start": start_ts, "end": end_ts });
                    ts_bucket = Some((start_ts / 5, end_ts / 5));
                } else {
                    activity["timestamps"] = json!({ "start": start_ts });
                    ts_bucket = Some((start_ts / 5, 0));
                }
            } else {
                activity["timestamps"] = json!({ "start": start_ts });
                ts_bucket = Some((start_ts / 5, 0));
            }
        }
    }

    let large_image = if !poster.is_empty() {
        poster
    } else {
        cfg.default_large_image.trim()
    };
    let mut assets = json!({});
    if !large_image.is_empty() {
        assets["large_image"] = json!(large_image);
        assets["large_text"] = json!(large_text);
    }
    if !cfg.small_image.trim().is_empty() {
        assets["small_image"] = json!(cfg.small_image.trim());
        assets["small_text"] = json!(if t.paused { "Paused" } else { "Prime Video" });
    }
    if !assets.as_object().unwrap().is_empty() {
        activity["assets"] = assets;
    }

    if cfg.show_button {
        let label = clip(&cfg.button_label, 32);
        let url = if t.url.starts_with("https://") {
            &t.url
        } else {
            cfg.button_url.trim()
        };
        if !label.is_empty() && url.starts_with("https://") {
            activity["buttons"] = json!([{ "label": label, "url": url }]);
        }
    }

    (activity, details, state, large_text, ts_bucket)
}

fn load_config(path: &PathBuf) -> Option<Config> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn acquire_single_instance() -> bool {
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\PrimeVideoDiscordRPC_Singleton"));
        match handle {
            Ok(_) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => true,
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let once = args.iter().any(|a| a == "--once");

    let dir = base_dir();
    let log_path = dir.join("rpc.log");
    let cfg_path = dir.join("config.json");

    if !dry_run && !acquire_single_instance() {
        return;
    }

    let Some(cfg) = load_config(&cfg_path) else {
        log_line(&log_path, "[Error] Failed to read config.json");
        return;
    };

    let Ok(mut reader) = UiaReader::new() else {
        log_line(&log_path, "[Error] Failed to initialize Windows UI Automation");
        return;
    };

    let mut ipc = DiscordIpc::new(cfg.client_id.trim().to_string());
    let mut media_clock = MediaClockReader::new();
    let mut tracker = Tracker::default();
    let mut poster_cache: HashMap<String, String> = HashMap::new();
    let mut last_sig = String::new();
    let mut last_cleared = false;
    let mut last_send = 0.0f64;
    let mut reconnect_at = 0.0f64;

    log_line(&log_path, "[Started] Native Prime Video Discord RPC active");

    loop {
        let was_uia = reader.is_uia_loaded();
        let (ev, has_browser) = reader.poll();
        let now = now_secs();
        let is_uia = reader.is_uia_loaded();
        if !was_uia && is_uia {
            log_line(&log_path, "[UIA] Prime Video detected — loaded UI Automation");
        } else if was_uia && !is_uia {
            media_clock.unload();
            log_line(&log_path, "[UIA] Prime Video closed — unloaded UI Automation");
        }

        if !dry_run && is_uia && !ipc.is_connected() && now >= reconnect_at {
            match ipc.connect() {
                Ok(user) => {
                    log_line(&log_path, &format!("[Discord] Connected — user: {user}"));
                    last_sig.clear();
                }
                Err(_) => {
                    reconnect_at = now + 5.0;
                }
            }
        }

        let clock = if is_uia { media_clock.poll() } else { None };
        let active = tracker.update(ev, clock, now);
        if !active || (!tracker.player_open && !cfg.show_browsing) {
            if !last_cleared {
                log_line(&log_path, "[Idle] No active Prime Video session");
                if !dry_run && ipc.is_connected() {
                    let _ = ipc.set_activity(None);
                }
                last_cleared = true;
                last_sig.clear();
            }
            if !is_uia && ipc.is_connected() {
                ipc.close();
            }
            if dry_run && once {
                break;
            }
            let sleep_ms = if !has_browser {
                5000
            } else {
                cfg.poll_interval_ms.max(3000)
            };
            thread::sleep(Duration::from_millis(sleep_ms));
            continue;
        }

        let poster = if cfg.fetch_posters && !tracker.show.eq_ignore_ascii_case("prime video") {
            let key = format!("{}|{}", tracker.show.to_ascii_lowercase(), tracker.is_series);
            if let Some(cached) = poster_cache.get(&key) {
                cached.clone()
            } else {
                let fetched = http::fetch_poster(&tracker.show, tracker.is_series);
                poster_cache.insert(key, fetched.clone());
                fetched
            }
        } else {
            String::new()
        };

        let (activity, details, state, line3, ts_bucket) = build_activity(&tracker, &cfg, &poster, now);
        let sig = format!(
            "{}|{}|{}|{}|{}|{}|{:?}|{}",
            tracker.player_open, tracker.paused, details, state, line3, poster, ts_bucket, tracker.url
        );

        if sig != last_sig && (dry_run || (now - last_send) >= 1.5) {
            let time_info = match (tracker.current_position(now), tracker.anchor_dur) {
                (Some(p), Some(d)) if d > 0.0 => format!(" ({} / {})", format_mmss(p), format_mmss(d)),
                _ => String::new(),
            };
            log_line(
                &log_path,
                &format!("[Activity] {details} | {state} | {line3}{time_info}"),
            );
            if dry_run {
                println!("{}", serde_json::to_string_pretty(&activity).unwrap_or_default());
                last_sig = sig;
                last_cleared = false;
                if once {
                    break;
                }
            } else if ipc.is_connected() {
                match ipc.set_activity(Some(activity)) {
                    Ok(()) => {
                        last_sig = sig;
                        last_cleared = false;
                        last_send = now;
                    }
                    Err(e) => {
                        log_line(&log_path, &format!("[Discord Error] {e}"));
                    }
                }
            }
        } else if dry_run && once {
            break;
        }

        thread::sleep(Duration::from_millis(cfg.poll_interval_ms.max(1500)));
    }
}
