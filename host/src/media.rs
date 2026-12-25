//! What is playing on the PC (YouTube, Spotify, VLC...), for the phone's media notification, and
//! play / pause / next / previous / seek from the phone, its earbuds or its watch.
//!
//! Uses the same Windows media sessions as the player in Windows' own volume flyout. Programs
//! that don't have one still get the keyboard's media keys.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::input::{self, Action};

const POLL: Duration = Duration::from_millis(500);
/// Look again this soon after a command, so the phone's button changes quickly.
const AFTER_COMMAND: Duration = Duration::from_millis(150);
/// Players often publish the cover a moment after the title, so keep looking this long.
const ART_SETTLE: Duration = Duration::from_secs(6);
/// Bigger covers are not sent.
pub const MAX_ART: usize = 2 * 1024 * 1024;
/// A position this far from where normal playback would be is a jump worth reporting.
const JUMP_MS: u64 = 1500;

const VK_MEDIA_NEXT: u16 = 0xB0;
const VK_MEDIA_PREV: u16 = 0xB1;
const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    /// Milliseconds from the start.
    Seek(u64),
}

impl MediaCommand {
    pub fn parse(p: &[u8]) -> Option<MediaCommand> {
        Some(match (p.first()?, p.len()) {
            (1, 1) => MediaCommand::Play,
            (2, 1) => MediaCommand::Pause,
            (3, 1) => MediaCommand::Toggle,
            (4, 1) => MediaCommand::Next,
            (5, 1) => MediaCommand::Previous,
            (6, 9) => MediaCommand::Seek(u64::from_be_bytes(p[1..9].try_into().ok()?)),
            _ => return None,
        })
    }

    /// The media key that does the same, for programs without a Windows media session.
    fn key(self) -> Option<u16> {
        match self {
            MediaCommand::Play | MediaCommand::Pause | MediaCommand::Toggle => Some(VK_MEDIA_PLAY_PAUSE),
            MediaCommand::Next => Some(VK_MEDIA_NEXT),
            MediaCommand::Previous => Some(VK_MEDIA_PREV),
            MediaCommand::Seek(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayState {
    Playing,
    Paused,
    /// Nothing is open that plays media.
    #[default]
    None,
}

/// Sent to the phone as JSON. Times are milliseconds; `duration` 0 = unknown (live streams).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct NowPlaying {
    pub state: PlayState,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub position: u64,
    pub duration: u64,
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
    /// Number of the cover (sent separately), 0 = none.
    pub art: u32,
}

impl NowPlaying {
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    fn same_track(&self, o: &NowPlaying) -> bool {
        (&self.title, &self.artist, &self.album) == (&o.title, &o.artist, &o.album)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaUpdate {
    Now(NowPlaying),
    /// The cover with this number: a JPEG or PNG file.
    Art(u32, Vec<u8>),
}

/// Decides which looks at the PC are news for the phone.
#[derive(Default)]
struct Reporter {
    sent: Option<(NowPlaying, Instant)>,
    art: Vec<u8>,
    art_id: u32,
}

impl Reporter {
    /// Takes the cover as it is now; returns it when the phone doesn't have it yet.
    fn set_art(&mut self, art: Vec<u8>) -> Option<MediaUpdate> {
        if art == self.art {
            return None;
        }
        self.art = art;
        self.art_id = self.art_id.wrapping_add(1).max(1);
        (!self.art.is_empty()).then(|| MediaUpdate::Art(self.art_id, self.art.clone()))
    }

    fn update(&mut self, mut now: NowPlaying, at: Instant) -> Option<MediaUpdate> {
        now.art = if self.art.is_empty() { 0 } else { self.art_id };
        if let Some((old, when)) = &self.sent {
            let moved = if old.state == PlayState::Playing { at.duration_since(*when).as_millis() as u64 } else { 0 };
            let mut expected = old.position + moved;
            if old.duration > 0 {
                expected = expected.min(old.duration);
            }
            let same = NowPlaying { position: 0, ..now.clone() } == NowPlaying { position: 0, ..old.clone() };
            if same && now.position.abs_diff(expected) < JUMP_MS {
                return None;
            }
        }
        self.sent = Some((now.clone(), at));
        Some(MediaUpdate::Now(now))
    }
}

/// Where playback is now, given where the player said it was `age_ms` ago.
#[cfg_attr(not(windows), allow(dead_code))]
fn position_now(reported: u64, age_ms: Option<u64>, playing: bool, rate: f64, duration: u64) -> u64 {
    // Some players never say when; a very old report can't be trusted for counting on.
    let age = age_ms.filter(|a| playing && *a < 24 * 3600 * 1000).unwrap_or(0);
    let p = reported + (age as f64 * rate.clamp(0.0, 16.0)) as u64;
    if duration > 0 {
        p.min(duration)
    } else {
        p
    }
}

pub struct MediaWatch {
    commands: Sender<MediaCommand>,
    pub updates: Receiver<MediaUpdate>,
}

impl MediaWatch {
    /// The first update always comes, also when nothing is playing. Dropping this ends the thread.
    pub fn start(log: impl Fn(String) + Send + 'static) -> MediaWatch {
        let (commands, inbox) = channel();
        let (tx, updates) = channel();
        let spawned = thread::Builder::new().name("media".into()).spawn(move || watch(&inbox, &tx));
        if let Err(e) = spawned {
            log(format!("can't follow what is playing: {e}"));
        }
        MediaWatch { commands, updates }
    }

    pub fn send(&self, c: MediaCommand) {
        let _ = self.commands.send(c);
    }
}

fn watch(inbox: &Receiver<MediaCommand>, tx: &Sender<MediaUpdate>) {
    let mut player = imp::Player::new();
    let mut reporter = Reporter::default();
    let mut track: Option<(NowPlaying, Instant)> = None;
    let mut wait = Duration::ZERO;
    loop {
        match inbox.recv_timeout(wait) {
            Ok(c) => {
                if !player.command(c) {
                    if let Some(vk) = c.key() {
                        input::send(&[Action::Key(vk, true), Action::Key(vk, false)]);
                    }
                }
                wait = AFTER_COMMAND;
                continue;
            }
            Err(RecvTimeoutError::Timeout) => wait = POLL,
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = player.look();
        let at = Instant::now();
        if !track.as_ref().is_some_and(|(t, _)| t.same_track(&now)) {
            track = Some((now.clone(), at));
        }
        let mut news = Vec::new();
        if track.as_ref().is_some_and(|(_, since)| at.duration_since(*since) < ART_SETTLE) {
            news.extend(reporter.set_art(player.art()));
        }
        news.extend(reporter.update(now, at));
        for n in news {
            if tx.send(n).is_err() {
                return;
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{position_now, MediaCommand, NowPlaying, PlayState, MAX_ART};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::core::Result;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Properties,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::DataReader;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    /// Windows counts time in 100 ns steps, dates from the year 1601.
    const TICKS_PER_MS: i64 = 10_000;
    const MS_1601_TO_1970: i64 = 11_644_473_600_000;

    pub struct Player {
        com: bool,
        manager: Option<Manager>,
        session: Option<Session>,
        properties: Option<Properties>,
    }

    impl Player {
        /// Call on the thread that will use it.
        pub fn new() -> Player {
            // SAFETY: only affects this thread; balanced in drop.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            Player { com, manager: None, session: None, properties: None }
        }

        pub fn look(&mut self) -> NowPlaying {
            self.session = self.find().ok();
            self.properties = None;
            let Some(s) = &self.session else { return NowPlaying::default() };
            let properties = s.TryGetMediaPropertiesAsync().and_then(|p| p.join()).ok();
            let now = read(s, properties.as_ref()).unwrap_or_default();
            self.properties = properties;
            now
        }

        /// The cover of the last look; empty if there is none.
        pub fn art(&self) -> Vec<u8> {
            self.properties.as_ref().and_then(|p| cover(p).ok()).unwrap_or_default()
        }

        /// False when no program with a media session is open.
        pub fn command(&mut self, c: MediaCommand) -> bool {
            let Ok(s) = self.find() else { return false };
            let sent = match c {
                MediaCommand::Play => s.TryPlayAsync(),
                MediaCommand::Pause => s.TryPauseAsync(),
                MediaCommand::Toggle => s.TryTogglePlayPauseAsync(),
                MediaCommand::Next => s.TrySkipNextAsync(),
                MediaCommand::Previous => s.TrySkipPreviousAsync(),
                MediaCommand::Seek(ms) => {
                    s.TryChangePlaybackPositionAsync(i64::try_from(ms).unwrap_or(0).saturating_mul(TICKS_PER_MS))
                }
            };
            let _ = sent.and_then(|op| op.join()); // refused: the next look shows what is true
            true
        }

        /// The session Windows would control, unless it is silent while another one plays.
        fn find(&mut self) -> Result<Session> {
            if self.manager.is_none() {
                self.manager = Some(Manager::RequestAsync()?.join()?);
            }
            let m = self.manager.as_ref().expect("set above");
            let current = m.GetCurrentSession();
            if current.as_ref().is_ok_and(playing) {
                return current;
            }
            let other = m.GetSessions()?.into_iter().find(playing);
            other.map_or(current, Ok)
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.properties = None;
            self.session = None;
            self.manager = None;
            if self.com {
                // SAFETY: balances CoInitializeEx on this thread; the objects above are gone.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn playing(s: &Session) -> bool {
        s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|s| s == Status::Playing)
    }

    fn read(s: &Session, p: Option<&Properties>) -> Result<NowPlaying> {
        let info = s.GetPlaybackInfo()?;
        let state = match info.PlaybackStatus()? {
            Status::Playing | Status::Changing => PlayState::Playing,
            Status::Closed => return Ok(NowPlaying::default()),
            _ => PlayState::Paused,
        };
        let controls = info.Controls()?;
        let rate = info.PlaybackRate().and_then(|r| r.Value()).unwrap_or(1.0);
        let (mut position, mut duration) = (0, 0);
        if let Ok(t) = s.GetTimelineProperties() {
            let ms = |ticks: i64| (ticks / TICKS_PER_MS).max(0) as u64;
            let start = t.StartTime()?.Duration;
            duration = ms(t.EndTime()?.Duration - start);
            let updated = t.LastUpdatedTime()?.UniversalTime / TICKS_PER_MS - MS_1601_TO_1970;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            let age = u64::try_from(now - updated).ok();
            position = position_now(ms(t.Position()?.Duration - start), age, state == PlayState::Playing, rate, duration);
        }
        let text = |f: fn(&Properties) -> Result<windows::core::HSTRING>| {
            p.and_then(|p| f(p).ok()).map(|h| h.to_string_lossy()).unwrap_or_default()
        };
        Ok(NowPlaying {
            state,
            title: text(Properties::Title),
            artist: text(Properties::Artist),
            album: text(Properties::AlbumTitle),
            position,
            duration,
            next: controls.IsNextEnabled().unwrap_or(false),
            previous: controls.IsPreviousEnabled().unwrap_or(false),
            seek: duration > 0 && controls.IsPlaybackPositionEnabled().unwrap_or(false),
            art: 0,
        })
    }

    fn cover(p: &Properties) -> Result<Vec<u8>> {
        let stream = p.Thumbnail()?.OpenReadAsync()?.join()?;
        let size = stream.Size()? as usize;
        if size == 0 || size > MAX_ART {
            return Ok(Vec::new());
        }
        let reader = DataReader::CreateDataReader(&stream)?;
        let got = reader.LoadAsync(size as u32)?.join()? as usize;
        let mut bytes = vec![0u8; got];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{MediaCommand, NowPlaying};

    pub struct Player;

    impl Player {
        pub fn new() -> Player {
            Player
        }

        pub fn look(&mut self) -> NowPlaying {
            NowPlaying::default()
        }

        pub fn art(&self) -> Vec<u8> {
            Vec::new()
        }

        pub fn command(&mut self, _: MediaCommand) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(position: u64) -> NowPlaying {
        NowPlaying { state: PlayState::Playing, title: "Song".into(), position, duration: 200_000, ..Default::default() }
    }

    #[test]
    fn reports_changes_but_not_normal_playback() {
        let mut r = Reporter::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        assert!(r.update(NowPlaying::default(), t).is_some(), "the first look always goes out");
        assert!(r.update(song(1000), t).is_some());
        assert!(r.update(song(6000), at(5000)).is_none());
        assert!(r.update(song(90_000), at(5500)).is_some(), "seeked on the PC");
        let paused = NowPlaying { state: PlayState::Paused, ..song(90_500) };
        assert!(r.update(paused.clone(), at(6000)).is_some());
        assert!(r.update(paused, at(60_000)).is_none());
    }

    #[test]
    fn covers_get_a_new_number_only_when_they_change() {
        let mut r = Reporter::default();
        let t = Instant::now();
        assert_eq!(r.set_art(vec![]), None);
        assert_eq!(r.set_art(vec![1]), Some(MediaUpdate::Art(1, vec![1])));
        assert_eq!(r.set_art(vec![1]), None);
        assert!(matches!(r.update(song(0), t), Some(MediaUpdate::Now(n)) if n.art == 1));
        assert_eq!(r.set_art(vec![]), None);
        assert!(matches!(r.update(song(0), t), Some(MediaUpdate::Now(n)) if n.art == 0));
        assert_eq!(r.set_art(vec![2]), Some(MediaUpdate::Art(3, vec![2])));
    }

    #[test]
    fn position_counts_on_from_the_players_last_report() {
        assert_eq!(position_now(10_000, Some(5000), true, 1.0, 200_000), 15_000);
        assert_eq!(position_now(10_000, Some(5000), true, 2.0, 200_000), 20_000);
        assert_eq!(position_now(10_000, Some(5000), false, 1.0, 200_000), 10_000);
        assert_eq!(position_now(199_000, Some(5000), true, 1.0, 200_000), 200_000);
        assert_eq!(position_now(10_000, None, true, 1.0, 0), 10_000);
        assert_eq!(position_now(10_000, Some(u64::MAX), true, 1.0, 0), 10_000);
    }

    #[test]
    fn json_and_commands() {
        let j = String::from_utf8(NowPlaying { art: 4, ..song(7) }.to_json()).unwrap();
        assert_eq!(
            j,
            r#"{"state":"playing","title":"Song","artist":"","album":"","position":7,"duration":200000,"next":false,"previous":false,"seek":false,"art":4}"#
        );
        assert_eq!(MediaCommand::parse(&[3]), Some(MediaCommand::Toggle));
        assert_eq!(MediaCommand::parse(&[6, 0, 0, 0, 0, 0, 0, 0x75, 0x30]), Some(MediaCommand::Seek(30_000)));
        assert_eq!(MediaCommand::parse(&[6]), None);
        assert_eq!(MediaCommand::parse(&[]), None);
        assert_eq!(MediaCommand::parse(&[9]), None);
    }
}
