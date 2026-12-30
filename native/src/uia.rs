use std::collections::HashMap;
use std::time::Instant;
use windows::core::VARIANT;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoFreeUnusedLibraries, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationRangeValuePattern, IUIAutomationValuePattern, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_DocumentControlTypeId, UIA_NamePropertyId, UIA_RangeValuePatternId,
    UIA_SliderControlTypeId, UIA_TabItemControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible,
};

#[derive(Default, Clone, Debug)]
pub struct PageMeta {
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_title: String,
    pub episodes: HashMap<u32, String>,
    pub duration_min: Option<u32>,
    pub remaining_min: Option<u32>,
}

#[derive(Default, Clone, Debug)]
pub struct PlayerHud {
    pub title: String,
    pub subtitle: String,
    pub time_text: String,
    pub paused: Option<bool>,
    pub slider_value: Option<f64>,
    pub slider_max: Option<f64>,
    pub caption: String,
}

#[derive(Clone, Debug)]
pub enum ProbeEvent {
    Idle,
    BackgroundTab {
        tab_title: String,
    },
    Active {
        doc_title: String,
        url: String,
        player_open: bool,
        meta: PageMeta,
        hud: Option<PlayerHud>,
    },
}

struct BrowserWin {
    hwnd: HWND,
    title: String,
}

struct UiaState {
    uia: IUIAutomation,
    doc_cache: IUIAutomationCacheRequest,
}

impl UiaState {
    fn init() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(CUIAutomation) failed: {e}"))?;
            let doc_cache = uia
                .CreateCacheRequest()
                .map_err(|e| format!("CreateCacheRequest failed: {e}"))?;
            let _ = doc_cache.AddProperty(UIA_NamePropertyId);
            let _ = doc_cache.AddProperty(UIA_ClassNamePropertyId);
            let _ = doc_cache.AddProperty(UIA_ControlTypePropertyId);
            let _ = doc_cache.AddProperty(UIA_AutomationIdPropertyId);
            Ok(Self { uia, doc_cache })
        }
    }
}

impl Drop for UiaState {
    fn drop(&mut self) {
        // Explicit release order happens automatically after Drop body,
        // so we trigger unused COM library cleanup via a helper after dropping the state.
    }
}

pub struct UiaReader {
    state: Option<UiaState>,
    idle_streak: u32,
    cached_url: String,
    cached_meta: PageMeta,
    cached_meta_at: Option<Instant>,
}

unsafe extern "system" fn enum_browser_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut cls_buf = [0u16; 64];
    let cls_len = GetClassNameW(hwnd, &mut cls_buf) as usize;
    if cls_len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..cls_len]);
        if cls == "MozillaWindowClass" || cls == "Chrome_WidgetWin_1" {
            let mut title_buf = [0u16; 256];
            let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
            let title = if title_len > 0 {
                String::from_utf16_lossy(&title_buf[..title_len])
            } else {
                String::new()
            };
            let list = &mut *(lparam.0 as *mut Vec<BrowserWin>);
            list.push(BrowserWin { hwnd, title });
        }
    }
    BOOL(1)
}

fn find_browser_windows() -> Vec<BrowserWin> {
    let mut list = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_browser_windows),
            LPARAM(&mut list as *mut Vec<BrowserWin> as isize),
        );
    }
    list
}

fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn is_prime_title(title: &str) -> bool {
    let tl = title.to_ascii_lowercase();
    tl.contains("prime video") || tl.contains("amazon prime")
}

fn is_prime_doc(name: &str, url: &str) -> bool {
    let nl = name.to_ascii_lowercase();
    let ul = url.to_ascii_lowercase();
    nl.contains("prime video")
        || ul.contains("primevideo.com")
        || (ul.contains("amazon.") && (ul.contains("/gp/video") || ul.contains("/dp/")))
}

fn extract_s_e(s: &str) -> Option<(u32, u32)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == b'S' || bytes[i] == b's') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()
        {
            let mut j = i + 1;
            let mut season: u32 = 0;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                season = season.saturating_mul(10).saturating_add((bytes[j] - b'0') as u32);
                j += 1;
            }
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'.' || bytes[j] == b'-') {
                j += 1;
            }
            if j < bytes.len()
                && (bytes[j] == b'E' || bytes[j] == b'e' || bytes[j] == b'B' || bytes[j] == b'b')
                && j + 1 < bytes.len()
                && bytes[j + 1].is_ascii_digit()
            {
                let mut k = j + 1;
                let mut ep: u32 = 0;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    ep = ep.saturating_mul(10).saturating_add((bytes[k] - b'0') as u32);
                    k += 1;
                }
                if season > 0 && ep > 0 {
                    return Some((season, ep));
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_minutes(text: &str) -> Option<u32> {
    let lower = text.to_ascii_lowercase();
    let mut total = 0u32;
    let mut matched = false;
    let mut cur_num: Option<u32> = None;

    for token in lower.split(|c: char| !c.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        if token.chars().all(|c| c.is_ascii_digit()) {
            cur_num = token.parse::<u32>().ok();
        } else if let Some(n) = cur_num.take() {
            if matches!(token, "h" | "hr" | "hrs" | "sa" | "saat") {
                total = total.saturating_add(n.saturating_mul(60));
                matched = true;
            } else if matches!(token, "m" | "min" | "mins" | "dk" | "dakika") {
                total = total.saturating_add(n);
                matched = true;
            }
        } else {
            let split_idx = token.find(|c: char| !c.is_ascii_digit());
            if let Some(idx) = split_idx {
                if idx > 0 {
                    if let Ok(n) = token[..idx].parse::<u32>() {
                        let unit = &token[idx..];
                        if matches!(unit, "h" | "hr" | "hrs" | "sa" | "saat") {
                            total = total.saturating_add(n.saturating_mul(60));
                            matched = true;
                        } else if matches!(unit, "m" | "min" | "mins" | "dk" | "dakika") {
                            total = total.saturating_add(n);
                            matched = true;
                        }
                    }
                }
            }
        }
    }

    if matched { Some(total) } else { None }
}

fn is_standalone_duration(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    if t.len() > 16 || !(t.ends_with("min") || t.ends_with("mins") || t.ends_with("dk") || t.ends_with('h')) {
        return false;
    }
    if t.contains("left") || t.contains("kald") {
        return false;
    }
    t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) && parse_minutes(&t).is_some()
}

fn parse_numbered_episode(text: &str) -> Option<(u32, String)> {
    let trimmed = text.trim();
    let dot = trimmed.find(". ")?;
    if dot == 0 || dot > 3 {
        return None;
    }
    let num: u32 = trimmed[..dot].parse().ok()?;
    if num == 0 || num > 250 {
        return None;
    }
    let title = trimmed[dot + 2..].trim();
    if title.is_empty() || title.len() >= 120 {
        return None;
    }
    Some((num, title.to_string()))
}

fn collect_element_text(st: &UiaState, el: &IUIAutomationElement) -> String {
    unsafe {
        if let Ok(n) = el.CachedName() {
            let s = n.to_string();
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
        let Ok(true_cond) = st.uia.CreateTrueCondition() else {
            return String::new();
        };
        let Ok(children) = el.FindAllBuildCache(TreeScope_Descendants, &true_cond, &st.doc_cache)
        else {
            return String::new();
        };
        let mut parts = Vec::new();
        let count = children.Length().unwrap_or(0);
        for i in 0..count {
            if let Ok(c) = children.GetElement(i) {
                if let Ok(b) = c.CachedName() {
                    let s = b.to_string();
                    let t = s.trim();
                    if !t.is_empty() {
                        parts.push(t.to_string());
                    }
                }
            }
        }
        parts.join(" ")
    }
}

fn looks_like_episode_subtitle(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if s.len() > 140 {
        return false;
    }
    ((lower.contains("season ") || lower.contains("sezon "))
        && (lower.contains("ep") || lower.contains("böl")))
        || extract_s_e(s).is_some()
}

fn get_value_url(el: &IUIAutomationElement) -> String {
    unsafe {
        if let Ok(pat) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            if let Ok(bstr) = pat.CurrentValue() {
                return bstr.to_string();
            }
        }
    }
    String::new()
}

fn get_range_value(el: &IUIAutomationElement) -> Option<(f64, f64)> {
    unsafe {
        if let Ok(pat) = el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) {
            if let (Ok(val), Ok(max)) = (pat.CurrentValue(), pat.CurrentMaximum()) {
                return Some((val, max));
            }
        }
    }
    None
}

impl UiaReader {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            state: None,
            idle_streak: 0,
            cached_url: String::new(),
            cached_meta: PageMeta::default(),
            cached_meta_at: None,
        })
    }

    pub fn is_uia_loaded(&self) -> bool {
        self.state.is_some()
    }

    fn unload_uia(&mut self) {
        if self.state.take().is_some() {
            unsafe {
                CoFreeUnusedLibraries();
                CoUninitialize();
            }
            trim_working_set();
        }
        self.cached_url.clear();
        self.cached_meta = PageMeta::default();
        self.cached_meta_at = None;
    }

    pub fn poll(&mut self) -> (ProbeEvent, bool) {
        let wins = find_browser_windows();
        if wins.is_empty() {
            self.idle_streak = 0;
            self.unload_uia();
            return (ProbeEvent::Idle, false);
        }

        // Lazy-load UIA: if not loaded yet, only initialize when a browser window shows Prime Video
        if self.state.is_none() {
            let prime_visible = wins.iter().any(|w| is_prime_title(&w.title));
            if !prime_visible {
                return (ProbeEvent::Idle, true);
            }
            match UiaState::init() {
                Ok(st) => {
                    self.state = Some(st);
                    self.idle_streak = 0;
                }
                Err(_) => return (ProbeEvent::Idle, true),
            }
        }

        let mut bg_tab = String::new();
        let mut active_result: Option<ProbeEvent> = None;

        if let Some(st) = self.state.as_ref() {
            unsafe {
                let doc_cond = st.uia.CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &VARIANT::from(UIA_DocumentControlTypeId.0),
                );
                let tab_cond = st.uia.CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &VARIANT::from(UIA_TabItemControlTypeId.0),
                );

                if let (Ok(doc_cond), Ok(tab_cond)) = (doc_cond, tab_cond) {
                    for bw in &wins {
                        let Ok(win) = st.uia.ElementFromHandle(bw.hwnd) else {
                            continue;
                        };

                        if let Ok(docs) = win.FindAll(TreeScope_Descendants, &doc_cond) {
                            let count = docs.Length().unwrap_or(0);
                            for i in 0..count {
                                let Ok(doc) = docs.GetElement(i) else {
                                    continue;
                                };
                                let name = doc.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                                let url = get_value_url(&doc);
                                if is_prime_doc(&name, &url) {
                                    let clean_url = url.split('?').next().unwrap_or(&url).to_string();
                                    let player = st
                                        .uia
                                        .CreatePropertyCondition(
                                            UIA_AutomationIdPropertyId,
                                            &VARIANT::from("dv-web-player"),
                                        )
                                        .ok()
                                        .and_then(|c| doc.FindFirst(TreeScope_Descendants, &c).ok());

                                    let player_open = player.is_some();
                                    let hud = player.as_ref().map(|p| Self::read_player_hud(st, p));

                                    let need_meta = clean_url != self.cached_url
                                        || self
                                            .cached_meta_at
                                            .map(|t| t.elapsed().as_secs() >= 60)
                                            .unwrap_or(true);
                                    if need_meta {
                                        self.cached_meta = Self::read_page_meta(st, &doc);
                                        self.cached_url = clean_url.clone();
                                        self.cached_meta_at = Some(Instant::now());
                                    }

                                    active_result = Some(ProbeEvent::Active {
                                        doc_title: name,
                                        url: clean_url,
                                        player_open,
                                        meta: self.cached_meta.clone(),
                                        hud,
                                    });
                                    break;
                                }
                            }
                        }
                        if active_result.is_some() {
                            break;
                        }

                        if bg_tab.is_empty() {
                            if let Ok(tabs) = win.FindAll(TreeScope_Descendants, &tab_cond) {
                                let count = tabs.Length().unwrap_or(0);
                                for i in 0..count {
                                    if let Ok(tab) = tabs.GetElement(i) {
                                        let tn = tab.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                                        if is_prime_title(&tn) {
                                            bg_tab = tn;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(ev) = active_result {
            self.idle_streak = 0;
            return (ev, true);
        }

        if !bg_tab.is_empty() {
            self.idle_streak = 0;
            return (ProbeEvent::BackgroundTab { tab_title: bg_tab }, true);
        }

        // Prime Video tab is gone — unload COM/UIA after 2 idle polls to free RAM
        self.idle_streak += 1;
        if self.idle_streak >= 2 {
            self.idle_streak = 0;
            self.unload_uia();
        }
        (ProbeEvent::Idle, true)
    }

    fn read_page_meta(st: &UiaState, doc: &IUIAutomationElement) -> PageMeta {
        let mut meta = PageMeta::default();
        unsafe {
            let Ok(true_cond) = st.uia.CreateTrueCondition() else {
                return meta;
            };
            let Ok(all) = doc.FindAllBuildCache(TreeScope_Descendants, &true_cond, &st.doc_cache)
            else {
                return meta;
            };
            let count = all.Length().unwrap_or(0) as usize;
            let mut names: Vec<String> = Vec::with_capacity(count);
            let mut resume_idx: Option<usize> = None;

            for i in 0..count {
                let Ok(el) = all.GetElement(i as i32) else {
                    names.push(String::new());
                    continue;
                };
                let n = el
                    .CachedName()
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                let cls = el
                    .CachedClassName()
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if !n.is_empty() {
                    if cls == "hGJxLu" || i > 40 {
                        if let Some((ep_num, ep_title)) = parse_numbered_episode(&n) {
                            // Prefer hGJxLu class entries if duplicates exist
                            if cls == "hGJxLu" || !meta.episodes.contains_key(&ep_num) {
                                meta.episodes.insert(ep_num, ep_title);
                            }
                        }
                    }
                    let nl = n.to_ascii_lowercase();
                    if nl.contains("resume") || nl.contains("continue") || nl.contains("devam") || meta.episode.is_none() {
                        if let Some((s, e)) = extract_s_e(&n) {
                            meta.season = Some(s);
                            meta.episode = Some(e);
                            if i > 40 && (nl.contains("resume") || nl.contains("continue") || nl.contains("devam")) {
                                resume_idx = Some(i);
                            }
                        }
                    }
                }
                names.push(n);
            }

            if let Some(ep) = meta.episode {
                if let Some(t) = meta.episodes.get(&ep) {
                    meta.episode_title = t.clone();
                }
                if let Some(ri) = resume_idx {
                    let from = ri.saturating_sub(6);
                    let to = (ri + 13).min(names.len());
                    for t in &names[from..to] {
                        let tl = t.to_ascii_lowercase();
                        if meta.remaining_min.is_none() && (tl.contains("left") || tl.contains("kald")) {
                            meta.remaining_min = parse_minutes(t);
                        }
                        if meta.duration_min.is_none() && is_standalone_duration(t) {
                            meta.duration_min = parse_minutes(t);
                        }
                    }
                }
            } else {
                for t in names.iter().take(120) {
                    let tl = t.to_ascii_lowercase();
                    if meta.remaining_min.is_none() && (tl.contains("left") || tl.contains("kald")) {
                        meta.remaining_min = parse_minutes(t);
                    }
                    if meta.duration_min.is_none() && is_standalone_duration(t) {
                        meta.duration_min = parse_minutes(t);
                    }
                }
            }
        }
        meta
    }

    fn read_player_hud(st: &UiaState, player: &IUIAutomationElement) -> PlayerHud {
        let mut hud = PlayerHud::default();
        unsafe {
            let Ok(true_cond) = st.uia.CreateTrueCondition() else {
                return hud;
            };
            let Ok(all) = player.FindAllBuildCache(TreeScope_Descendants, &true_cond, &st.doc_cache)
            else {
                return hud;
            };
            let count = all.Length().unwrap_or(0);
            let mut captions = Vec::new();
            let mut in_captions = false;

            for i in 0..count {
                let Ok(el) = all.GetElement(i) else {
                    continue;
                };
                let cls = el.CachedClassName().map(|b| b.to_string()).unwrap_or_default();
                let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
                let ct = el.CachedControlType().unwrap_or_default();

                if cls.contains("atvwebplayersdk-title-text") {
                    let txt = collect_element_text(st, &el);
                    if !txt.is_empty() {
                        hud.title = txt;
                    }
                } else if cls.contains("atvwebplayersdk-subtitle-text") {
                    let txt = collect_element_text(st, &el);
                    if !txt.is_empty() {
                        hud.subtitle = txt;
                    }
                } else if cls.contains("atvwebplayersdk-timeindicator-text") {
                    let txt = collect_element_text(st, &el);
                    if !txt.is_empty() {
                        hud.time_text = txt;
                    }
                } else if cls.contains("atvwebplayersdk-playpause-button") {
                    let nl = name.to_ascii_lowercase();
                    if nl.starts_with("play") || nl.starts_with("oynat") {
                        hud.paused = Some(true);
                    } else if nl.starts_with("pause") || nl.starts_with("duraklat") {
                        hud.paused = Some(false);
                    }
                } else if (cls.contains("atvwebplayersdk-seekbar") || ct == UIA_SliderControlTypeId)
                    && !cls.contains("volume")
                    && !name.to_ascii_lowercase().contains("volume")
                {
                    if let Some((val, max)) = get_range_value(&el) {
                        hud.slider_value = Some(val);
                        hud.slider_max = Some(max);
                    }
                } else if cls.contains("atvwebplayersdk-captions-text") {
                    in_captions = true;
                } else if cls.contains("atvwebplayersdk-toast-wrapper") {
                    in_captions = false;
                } else if in_captions && !name.trim().is_empty() {
                    captions.push(name.trim().to_string());
                } else if !in_captions && hud.subtitle.is_empty() && looks_like_episode_subtitle(&name) {
                    hud.subtitle = name.trim().to_string();
                }
            }

            if !captions.is_empty() {
                hud.caption = captions.join(" ");
            }
        }
        hud
    }
}
