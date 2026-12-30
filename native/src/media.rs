use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

const WINDOWS_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;

#[derive(Clone, Debug)]
pub struct PlaybackClock {
    pub playing: bool,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub last_updated_unix: f64,
}

pub struct MediaClockReader {
    mgr: Option<GlobalSystemMediaTransportControlsSessionManager>,
}

impl MediaClockReader {
    pub fn new() -> Self {
        Self { mgr: None }
    }

    pub fn unload(&mut self) {
        self.mgr = None;
    }

    pub fn poll(&mut self) -> Option<PlaybackClock> {
        if self.mgr.is_none() {
            let op = GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?;
            self.mgr = op.get().ok();
        }
        let mgr = self.mgr.as_ref()?;
        let sessions = match mgr.GetSessions() {
            Ok(s) => s,
            Err(_) => {
                self.mgr = None;
                return None;
            }
        };

        let mut best: Option<(i32, PlaybackClock)> = None;
        let count = sessions.Size().unwrap_or(0);

        for i in 0..count {
            let Ok(session) = sessions.GetAt(i) else {
                continue;
            };
            let app_id = session
                .SourceAppUserModelId()
                .map(|h| h.to_string().to_ascii_lowercase())
                .unwrap_or_default();

            let Ok(props_op) = session.TryGetMediaPropertiesAsync() else {
                continue;
            };
            let Ok(props) = props_op.get() else {
                continue;
            };

            let title = props
                .Title()
                .map(|h| h.to_string().to_ascii_lowercase())
                .unwrap_or_default();
            let subtitle = props
                .Subtitle()
                .map(|h| h.to_string().to_ascii_lowercase())
                .unwrap_or_default();
            let artist = props
                .Artist()
                .map(|h| h.to_string().to_ascii_lowercase())
                .unwrap_or_default();

            let is_prime = title.contains("prime video")
                || title.contains("amazon prime")
                || subtitle.contains("prime video")
                || artist.contains("prime video")
                || app_id.contains("primevideo")
                || app_id.contains("amazonvideo");
            if !is_prime {
                continue;
            }

            let Ok(pb) = session.GetPlaybackInfo() else {
                continue;
            };
            let status = pb
                .PlaybackStatus()
                .unwrap_or(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed);
            let playing = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
            let score = if playing {
                3
            } else if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused {
                2
            } else {
                1
            };

            let Ok(tl) = session.GetTimelineProperties() else {
                continue;
            };
            let start_sec = tl.StartTime().map(|t| t.Duration as f64 / 10_000_000.0).unwrap_or(0.0);
            let pos_sec = tl.Position().map(|t| t.Duration as f64 / 10_000_000.0).unwrap_or(0.0);
            let end_sec = tl.EndTime().map(|t| t.Duration as f64 / 10_000_000.0).unwrap_or(0.0);
            let last_updated_unix = tl
                .LastUpdatedTime()
                .map(|dt| (dt.UniversalTime - WINDOWS_EPOCH_DIFF_100NS) as f64 / 10_000_000.0)
                .unwrap_or(0.0);

            let duration = (end_sec - start_sec).max(0.0);
            let position = (pos_sec - start_sec).max(0.0);

            let clock = PlaybackClock {
                playing,
                position_sec: position,
                duration_sec: duration,
                last_updated_unix,
            };

            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, clock));
            }
        }

        best.map(|(_, c)| c)
    }
}
