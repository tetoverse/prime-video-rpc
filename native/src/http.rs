use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
};

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub fn https_get_json(host: &str, path: &str) -> Option<serde_json::Value> {
    unsafe {
        let ua = to_wide_null("PrimeVideoDiscordRPC/2.0");
        let h_session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(h_session, 3000, 3000, 3000, 4000);

        let w_host = to_wide_null(host);
        let h_connect = WinHttpConnect(h_session, PCWSTR(w_host.as_ptr()), 443, 0);
        if h_connect.is_null() {
            let _ = WinHttpCloseHandle(h_session);
            return None;
        }

        let w_verb = to_wide_null("GET");
        let w_path = to_wide_null(path);
        let h_request = WinHttpOpenRequest(
            h_connect,
            PCWSTR(w_verb.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_request.is_null() {
            let _ = WinHttpCloseHandle(h_connect);
            let _ = WinHttpCloseHandle(h_session);
            return None;
        }

        let mut body = Vec::new();
        if WinHttpSendRequest(h_request, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(h_request, std::ptr::null_mut()).is_ok()
        {
            loop {
                let mut avail: u32 = 0;
                if WinHttpQueryDataAvailable(h_request, &mut avail).is_err() || avail == 0 {
                    break;
                }
                if body.len() + avail as usize > 2 * 1024 * 1024 {
                    break;
                }
                let mut chunk = vec![0u8; avail as usize];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    h_request,
                    chunk.as_mut_ptr() as *mut _,
                    avail,
                    &mut read,
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                chunk.truncate(read as usize);
                body.extend_from_slice(&chunk);
            }
        }

        let _ = WinHttpCloseHandle(h_request);
        let _ = WinHttpCloseHandle(h_connect);
        let _ = WinHttpCloseHandle(h_session);

        // Ensure unused import warning stays quiet
        let _ = PWSTR::null();

        if body.is_empty() {
            return None;
        }
        serde_json::from_slice(&body).ok()
    }
}

pub fn fetch_poster(title: &str, is_series: bool) -> String {
    let encoded = url_encode(title.trim());
    if encoded.is_empty() {
        return String::new();
    }

    if is_series {
        if let Some(v) = https_get_json("api.tvmaze.com", &format!("/singlesearch/shows?q={encoded}"))
        {
            if let Some(url) = v
                .pointer("/image/original")
                .or_else(|| v.pointer("/image/medium"))
                .and_then(|x| x.as_str())
            {
                return url.to_string();
            }
        }
    }

    let media = if is_series { "tvShow" } else { "movie" };
    if let Some(v) = https_get_json(
        "itunes.apple.com",
        &format!("/search?term={encoded}&media={media}&limit=1"),
    ) {
        if let Some(art) = v
            .pointer("/results/0/artworkUrl100")
            .and_then(|x| x.as_str())
        {
            return art.replace("100x100bb.jpg", "600x600bb.jpg");
        }
    }

    if !is_series {
        if let Some(v) = https_get_json("api.tvmaze.com", &format!("/singlesearch/shows?q={encoded}"))
        {
            if let Some(url) = v
                .pointer("/image/original")
                .or_else(|| v.pointer("/image/medium"))
                .and_then(|x| x.as_str())
            {
                return url.to_string();
            }
        }
    }

    String::new()
}
