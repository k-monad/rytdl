use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use percent_encoding::percent_decode_str;
use url::Url;
use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

use crate::mux;
use crate::net::{Client, check_cancel};
use crate::video_url::{Source, media_host};
use crate::webm;
use crate::windows_text::wide;
use crate::youtube::{self, Container, Profile, Streams, Track, Variant};

/// One transfer, including both tracks when video and audio are separate.
#[derive(Clone, Debug)]
pub struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub label: String,
}

impl Progress {
    /// Reserve 100% until the final file has been published.
    pub fn percent(&self) -> Option<u8> {
        self.total
            .map(|total| (u128::from(self.bytes) * 100 / u128::from(total.max(1))).min(99) as u8)
    }
}

#[derive(Clone, Debug)]
pub enum Failure {
    ResolutionUnavailable(u32),
    AlreadyExists,
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ResolutionUnavailable(size) => {
                write!(f, "{size}p is unavailable. Choose a different resolution.")
            }
            Self::AlreadyExists => {
                f.write_str("A video with that filename is already in the folder.")
            }
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            _ => Self::Other(error.to_string()),
        }
    }
}

#[derive(Clone)]
pub enum State {
    Connecting,
    Downloading(Progress),
    Finishing,
    Combining,
    Saved(PathBuf),
    Failed(Failure),
    Cancelled,
}

pub struct Download {
    state: Arc<Mutex<State>>,
    cancelled: Arc<AtomicBool>,
}

impl Download {
    pub fn start(source: Source, destination: PathBuf, requested: Option<u32>) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(State::Connecting));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_state = Arc::clone(&state);
        let worker_cancel = Arc::clone(&cancelled);
        thread::Builder::new()
            .name("video-download".into())
            .spawn(move || {
                let result = download_video(
                    source,
                    &destination,
                    requested,
                    &worker_state,
                    &worker_cancel,
                );
                let final_state = match result {
                    Ok(path) => State::Saved(path),
                    Err(_) if worker_cancel.load(Ordering::Relaxed) => State::Cancelled,
                    Err(error) => State::Failed(error),
                };
                *worker_state.lock().unwrap() = final_state;
            })?;
        Ok(Self { state, cancelled })
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

// Resolve only on demand. Editing the link drops this handle and cancels stale work.
pub struct Qualities {
    receiver: std::sync::mpsc::Receiver<Result<Vec<u32>, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Qualities {
    pub fn start(source: Source) -> io::Result<Self> {
        let Source::Youtube(id) = source else {
            return Err(io::Error::other(
                "Direct links use the original file quality.",
            ));
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        thread::Builder::new()
            .name("video-qualities".into())
            .spawn(move || {
                let result = Client::new()
                    .and_then(|client| resolve(&client, &id, &stop))
                    .map(|video| video.resolutions())
                    .map_err(|e| e.to_string());
                let _ = sender.send(result);
            })?;
        Ok(Self {
            receiver,
            cancelled,
        })
    }

    pub fn result(&self) -> Option<Result<Vec<u32>, String>> {
        use std::sync::mpsc::TryRecvError;
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Could not load resolutions.".to_string())),
        }
    }
}

impl Drop for Qualities {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn resolve(client: &Client, id: &str, cancelled: &AtomicBool) -> io::Result<youtube::Video> {
    let mut video = read_profile(client, id, Profile::Adaptive, cancelled)?;
    // Preserve the compatible MP4 selection when the adaptive list is incomplete.
    if let Ok(extra) = read_profile(client, id, Profile::Compatible, cancelled) {
        video.extend(extra);
    }
    check_cancel(cancelled)?;
    if video.variants.is_empty() {
        return Err(io::Error::other(
            "No supported video and audio pair is available.",
        ));
    }
    Ok(video)
}

fn read_profile(
    client: &Client,
    id: &str,
    profile: Profile,
    cancelled: &AtomicBool,
) -> io::Result<youtube::Video> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut response = client
        .player(&youtube::player_request(id, profile), cancelled)?
        .take(LIMIT + 1);
    let mut data = Vec::new();
    let mut block = [0; 32 * 1024];
    loop {
        check_cancel(cancelled)?;
        let count = response.read(&mut block)?;
        if count == 0 {
            break;
        }
        data.extend_from_slice(&block[..count]);
    }
    if data.len() as u64 > LIMIT {
        return Err(io::Error::other("The YouTube response was too large."));
    }
    let player = serde_json::from_slice(&data)
        .map_err(|_| io::Error::other("YouTube did not return valid playback information."))?;
    youtube::parse(&player, id, profile).map_err(io::Error::other)
}

fn container(header: &[u8], media_type: Option<&str>, path: &str) -> Option<&'static str> {
    if header.len() < 16 {
        return None;
    }
    // Older QuickTime movies can start with moov instead of ftyp. Require a
    // version-0 movie header followed by a track and a video media handler.
    if media_type == Some("video/quicktime")
        && &header[4..8] == b"moov"
        && &header[12..16] == b"mvhd"
        && header.get(16) == Some(&0)
    {
        let movie = u32::from_be_bytes(header[..4].try_into().ok()?);
        let mvhd = u32::from_be_bytes(header[8..12].try_into().ok()?);
        if mvhd != 108 {
            return None;
        }
        let offset = 8 + mvhd as usize;
        let track = header.get(offset..)?;
        let size = u32::from_be_bytes(track.get(..4)?.try_into().ok()?);
        if track.get(4..8)? == b"trak"
            && size >= 16
            && size <= movie.saturating_sub(offset as u32)
            && track[..track.len().min(size as usize)]
                .windows(8)
                .any(|tag| tag == b"mhlrvide")
        {
            return Some("mov");
        }
    }
    if &header[4..8] == b"ftyp" {
        // Some archival QuickTime files wrap an MPEG program stream in an m1s track.
        if &header[8..12] == b"qt  "
            && media_type == Some("video/mpeg")
            && header.windows(4).any(|bytes| bytes == b"m1s ")
            && header.windows(4).any(|bytes| bytes == [0, 0, 1, 0xba])
        {
            return Some("mpg");
        }
        return Some(if &header[8..12] == b"qt  " {
            "mov"
        } else {
            "mp4"
        });
    }
    if header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some(
            if media_type == Some("video/webm") || path.to_ascii_lowercase().ends_with(".webm") {
                "webm"
            } else {
                "mkv"
            },
        );
    }
    if header.starts_with(&[0, 0, 1, 0xba]) || header.starts_with(&[0, 0, 1, 0xb3]) {
        return Some("mpg");
    }
    if header.starts_with(b"RIFF") && &header[8..12] == b"AVI " {
        return Some("avi");
    }
    None
}

fn safe_stem(text: &str) -> String {
    let stem: String = text
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(100)
        .collect();
    let stem = stem.trim_matches([' ', '.']);
    let first = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        first.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        first.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if stem.is_empty() {
        "Video".into()
    } else if reserved {
        format!("Video {stem}")
    } else {
        stem.to_owned()
    }
}

fn link_filename(url: &Url) -> String {
    let name = url
        .path_segments()
        .and_then(Iterator::last)
        .unwrap_or_default();
    let name = percent_decode_str(name).decode_utf8_lossy();
    if let Some((stem, suffix)) = name.rsplit_once('.')
        && matches!(
            suffix.to_ascii_lowercase().as_str(),
            "mp4" | "webm" | "mkv" | "mov" | "mpg" | "mpeg" | "avi"
        )
    {
        return safe_stem(stem);
    }
    safe_stem(&name)
}

fn publish(source: &Path, target: &Path) -> io::Result<()> {
    // With flags zero, Windows performs a same-volume move and refuses an existing target.
    if unsafe { MoveFileExW(wide(source).as_ptr(), wide(target).as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn copy_part(
    mut reader: impl Read,
    mut writer: impl Write,
    expected: Option<u64>,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> io::Result<()> {
    let mut size = 0u64;
    let mut block = [0u8; 64 * 1024];
    loop {
        check_cancel(cancelled)?;
        let count = reader.read(&mut block)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if expected.is_some_and(|length| size > length) {
            return Err(io::Error::other("The server sent more data than expected."));
        }
        writer.write_all(&block[..count])?;
        progress(size);
    }
    if expected.is_some_and(|length| size != length) {
        return Err(io::Error::other(
            "The server closed the connection before the file was complete.",
        ));
    }
    Ok(())
}

fn download_track(
    client: &Client,
    track: &Track,
    path: &Path,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> io::Result<()> {
    const CHUNK: u64 = 4 * 1024 * 1024;
    let mut file = BufWriter::new(File::create_new(path)?);
    let mut offset = 0;
    while offset < track.length {
        let count = CHUNK.min(track.length - offset);
        let response = client.range(
            &track.url,
            offset,
            offset + count - 1,
            track.length,
            cancelled,
        )?;
        // A server may ignore an initial Range header and send the entire track.
        let size = if response.partial() {
            count
        } else {
            track.length
        };
        if response.length().is_some_and(|length| length != size) {
            return Err(io::Error::other(
                "YouTube returned an unexpected track length.",
            ));
        }
        copy_part(response, &mut file, Some(size), cancelled, |bytes| {
            progress(offset + bytes)
        })?;
        offset += size;
    }
    file.flush()
}

fn check_destination(target: &Path) -> io::Result<()> {
    if target.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(())
}

fn download_video(
    source: Source,
    destination: &Path,
    requested: Option<u32>,
    state: &Mutex<State>,
    cancelled: &AtomicBool,
) -> Result<PathBuf, Failure> {
    if !destination.is_absolute() || !destination.is_dir() {
        return Err(Failure::Other(
            "Choose an existing folder to save the video.".into(),
        ));
    }
    let folder = destination.canonicalize()?;
    let client = Client::new()?;
    let transfer = Transfer {
        client: &client,
        folder: &folder,
        state,
        cancelled,
    };
    match source {
        Source::Youtube(id) => {
            let media = resolve(&client, &id, cancelled)?;
            let name = format!("{} [{id}]", safe_stem(&media.title));
            for variant in media.choices(requested) {
                check_cancel(cancelled)?;
                let result = transfer.save(&name, variant);
                if let Err(error) = &result
                    && error
                        .get_ref()
                        .is_some_and(|e| e.is::<crate::net::Unavailable>())
                {
                    continue;
                }
                return result.map_err(Failure::from);
            }
            Err(match requested {
                Some(size) => Failure::ResolutionUnavailable(size),
                None => Failure::Other(crate::net::Unavailable.to_string()),
            })
        }
        Source::File(url) => {
            let stage = transfer.stage()?;
            let output = stage.path().join("output");
            let response = client.get(url, |_| true, cancelled)?;
            let target = download_file(response, None, &folder, &output, state, cancelled, "")?;
            transfer.finish(&output, target).map_err(Failure::from)
        }
    }
}

struct Transfer<'a> {
    client: &'a Client,
    folder: &'a Path,
    state: &'a Mutex<State>,
    cancelled: &'a AtomicBool,
}

impl Transfer<'_> {
    fn stage(&self) -> io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix(".video-download-")
            .tempdir_in(self.folder)
    }

    fn finish(&self, output: &Path, target: PathBuf) -> io::Result<PathBuf> {
        *self.state.lock().unwrap() = State::Finishing;
        check_cancel(self.cancelled)?;
        publish(output, &target)?;
        Ok(target)
    }

    fn save(&self, stem: &str, variant: &Variant) -> io::Result<PathBuf> {
        let name = format!("{stem} {}p", variant.resolution());
        let label = variant.label();
        let stage = self.stage()?;
        let output = stage.path().join("output");
        let target = match &variant.streams {
            Streams::Separate { video, audio } => {
                let target = self
                    .folder
                    .join(format!("{name}.{}", variant.container.extension()));
                check_destination(&target)?;
                let video_path = stage.path().join("video");
                let audio_path = stage.path().join("audio");
                let total = video
                    .length
                    .checked_add(audio.length)
                    .ok_or_else(|| io::Error::other("The video is too large."))?;
                let progress = |size| {
                    *self.state.lock().unwrap() = State::Downloading(Progress {
                        bytes: size,
                        total: Some(total),
                        label: label.clone(),
                    });
                };
                progress(0);
                download_track(self.client, video, &video_path, self.cancelled, progress)?;
                download_track(self.client, audio, &audio_path, self.cancelled, |size| {
                    progress(video.length + size)
                })?;
                *self.state.lock().unwrap() = State::Combining;
                let muxer = match variant.container {
                    Container::Mp4 => mux::combine,
                    Container::Webm => webm::combine,
                };
                muxer(&video_path, &audio_path, &output, self.cancelled)?;
                target
            }
            Streams::Combined(url) => download_file(
                self.client.get(url.clone(), media_host, self.cancelled)?,
                Some(name),
                self.folder,
                &output,
                self.state,
                self.cancelled,
                &label,
            )?,
        };
        self.finish(&output, target)
    }
}

fn download_file(
    mut response: crate::net::Response<'_>,
    name: Option<String>,
    folder: &Path,
    output: &Path,
    state: &Mutex<State>,
    cancelled: &AtomicBool,
    label: &str,
) -> io::Result<PathBuf> {
    check_cancel(cancelled)?;
    let expected = response.length().filter(|&length| length != 0);
    if let Some(mime) = response.content_type()
        && (mime.starts_with("text/") || mime == "application/json")
    {
        return Err(io::Error::other(
            "The link returned a web page. Paste a link to a video file.",
        ));
    }
    let mut header = Vec::with_capacity(4096);
    (&mut response).take(4096).read_to_end(&mut header)?;
    let extension = container(
        &header,
        response.content_type().as_deref(),
        response.url.path(),
    )
    .ok_or_else(|| io::Error::other("The link did not return a supported video file."))?;
    let name = name.unwrap_or_else(|| link_filename(&response.url));
    let target = folder.join(format!("{name}.{extension}"));

    check_destination(&target)?;
    let mut writer = BufWriter::new(File::create_new(output)?);
    copy_part(
        header.as_slice().chain(response),
        &mut writer,
        expected,
        cancelled,
        |bytes| {
            *state.lock().unwrap() = State::Downloading(Progress {
                bytes,
                total: expected,
                label: label.to_owned(),
            });
        },
    )?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::{Failure, Progress, container, copy_part, publish, safe_stem};
    use std::fs;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn transfer_progress_handles_large_and_unknown_totals() {
        let mut progress = Progress {
            bytes: u64::MAX / 2,
            total: Some(u64::MAX),
            label: String::new(),
        };
        assert_eq!(progress.percent(), Some(49));
        progress.bytes = u64::MAX;
        assert_eq!(progress.percent(), Some(99));
        progress.total = None;
        assert_eq!(progress.percent(), None);
    }

    #[test]
    fn recognizes_classic_quicktime_video_without_a_file_type_box() {
        let mut header = [0u8; 200];
        header[..16].copy_from_slice(b"\0\0\0\xc8moov\0\0\0\x6cmvhd");
        header[116..124].copy_from_slice(b"\0\0\0\x54trak");
        header[168..176].copy_from_slice(b"mhlrvide");
        let mime = Some("video/quicktime");
        assert_eq!(container(&header, mime, "clip.mov"), Some("mov"));
        assert_eq!(container(&header, None, "clip.mov"), None);
        assert_eq!(container(&header[..120], mime, "clip.mov"), None);
        header[119] += 1;
        assert_eq!(container(&header, mime, "clip.mov"), None);
        header[119] -= 1;
        header[172..176].copy_from_slice(b"soun");
        assert_eq!(container(&header, mime, "clip.mov"), None);
    }

    #[test]
    fn checks_exact_length_and_cancellation() {
        let data = b"video".as_slice();
        for expected in [4, 6] {
            assert!(
                copy_part(
                    data,
                    std::io::sink(),
                    Some(expected),
                    &AtomicBool::new(false),
                    |_| {}
                )
                .is_err()
            );
        }
        let mut output = Vec::new();
        assert!(copy_part(data, &mut output, None, &AtomicBool::new(true), |_| {}).is_err());
        assert!(output.is_empty());
        copy_part(data, &mut output, Some(5), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(data, output);
    }

    #[test]
    fn publishes_without_overwriting() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("staging");
        let target = folder.path().join("Video.mp4");
        fs::write(&source, b"video").unwrap();
        fs::write(&target, b"original").unwrap();
        assert!(matches!(
            Failure::from(publish(&source, &target).unwrap_err()),
            Failure::AlreadyExists
        ));
        assert_eq!(fs::read(&target).unwrap(), b"original");
        fs::remove_file(&target).unwrap();
        publish(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"video");
        assert!(!source.exists());
    }

    #[test]
    fn rejects_non_video_responses_and_unsafe_filenames() {
        assert_eq!(
            container(
                b"\x00\x00\x01\xba\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
                None,
                ""
            ),
            Some("mpg")
        );
        assert_eq!(
            container(b"<html>fake video", Some("video/mp4"), "video.mp4"),
            None
        );
        assert_eq!(safe_stem(" ..CON "), "Video CON");
        assert_eq!(safe_stem("Good\u{202e}/bad:name"), "Good_bad_name");
        let mixed = b"\x00\x00\x00 ftypqt  \x00\x00\x00\x00m1s \x00\x00\x01\xba";
        assert_eq!(
            container(mixed, Some("video/mpeg"), "recording.mpg"),
            Some("mpg")
        );
    }
}
