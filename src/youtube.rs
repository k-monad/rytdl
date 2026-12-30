//! Only use clear tracks for which the public player offers a complete URL.
//! The player API is unofficial and can change independently of the app.

use serde_json::{Value, json};
use url::Url;

use crate::video_url::{https_url, media_host};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Adaptive,
    Compatible,
}

pub fn player_request(id: &str, profile: Profile) -> String {
    // Different public playback profiles publish different sets of file formats.
    let client = match profile {
        Profile::Adaptive => json!({
            "clientName":"ANDROID","clientVersion":"20.10.38","androidSdkVersion":36,"hl":"en"
        }),
        Profile::Compatible => json!({
            "clientName":"IOS_PRODUCER","clientVersion":"0.147.945"
        }),
    };
    json!({"context":{"client":client},"videoId":id}).to_string()
}

#[derive(Clone)]
pub struct Track {
    pub url: Url,
    pub length: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Container {
    Mp4,
    Webm,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
        }
    }

    fn audio(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4a.40.",
            Self::Webm => "opus",
        }
    }

    fn from_mime(mime: &str, kind: &str) -> Option<Self> {
        let (category, subtype) = mime.split(';').next()?.split_once('/')?;
        if category != kind {
            return None;
        }
        match subtype {
            "mp4" => Some(Self::Mp4),
            "webm" => Some(Self::Webm),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Codec {
    Avc,
    Vp9,
    Av1,
}

impl Codec {
    fn parse(mime: &str, container: Container) -> Option<Self> {
        if mime.contains("av01") || mime.contains("\"av1\"") {
            Some(Self::Av1)
        } else if mime.contains("vp9") || mime.contains("vp09") {
            Some(Self::Vp9)
        } else if container == Container::Mp4 && mime.contains("avc1.") {
            Some(Self::Avc)
        } else {
            None
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Avc => "H.264",
            Self::Vp9 => "VP9",
            Self::Av1 => "AV1",
        }
    }
}

pub enum Streams {
    Combined(Url),
    Separate { video: Track, audio: Track },
}

// Compare resolutions before codec preference. A lower bitrate on a different
// codec is not by itself evidence of a lower-quality picture.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Rank {
    resolution: u32,
    pixels: u64,
    fps: u64,
    hdr: bool,
    codec: Codec,
    bitrate: u64,
    combined: bool,
}

pub struct Variant {
    pub streams: Streams,
    pub container: Container,
    profile: Profile,
    rank: Rank,
}

impl Variant {
    pub fn resolution(&self) -> u32 {
        self.rank.resolution
    }

    pub fn label(&self) -> String {
        format!("{}p · {}", self.resolution(), self.rank.codec.label())
    }
}

pub struct Video {
    pub title: String,
    pub variants: Vec<Variant>,
}

impl Video {
    pub fn extend(&mut self, other: Video) {
        self.variants.extend(other.variants);
        self.variants.sort_by(|a, b| b.rank.cmp(&a.rank));
    }

    pub fn resolutions(&self) -> Vec<u32> {
        let mut sizes = self
            .variants
            .iter()
            .map(Variant::resolution)
            .collect::<Vec<_>>();
        sizes.dedup();
        sizes
    }

    // Keep the top candidate for each playback profile, container and codec.
    // For instance, if a 4K AV1 file is unavailable, try the 4K VP9 file before
    // considering a lower-resolution MP4. Never relax an explicit selection.
    pub fn choices(&self, requested: Option<u32>) -> impl Iterator<Item = &Variant> {
        let mut seen = Vec::new();
        self.variants.iter().filter(move |variant| {
            let key = (variant.profile, variant.container, variant.rank.codec);
            if requested.is_some_and(|size| variant.resolution() != size) || seen.contains(&key) {
                return false;
            }
            seen.push(key);
            true
        })
    }

    #[cfg(test)]
    fn best(&self, requested: Option<u32>) -> Option<&Variant> {
        self.choices(requested).next()
    }
}

fn stream_url(format: &Value) -> Option<Url> {
    if [
        "signatureCipher",
        "cipher",
        "drmFamilies",
        "licenseInfos",
        "drmTrackType",
    ]
    .iter()
    .any(|key| !format[key].is_null())
    {
        return None;
    }
    let url = https_url(format["url"].as_str()?)?;
    (media_host(&url) && url.path() == "/videoplayback").then_some(url)
}

fn track(format: &Value) -> Option<Track> {
    let url = stream_url(format)?;
    let length = format["contentLength"].as_str()?.parse().ok()?;
    (length > 0).then_some(Track { url, length })
}

fn number(format: &Value, key: &str) -> u64 {
    format[key].as_u64().unwrap_or_default()
}

fn formats(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn best_audio(data: &Value, container: Container) -> Option<Track> {
    formats(&data["adaptiveFormats"])
        .filter_map(|f| {
            let mime = f["mimeType"].as_str()?;
            if Container::from_mime(mime, "audio")? != container
                || !mime.contains(container.audio())
            {
                return None;
            }
            let priority = (
                f["audioTrack"]["audioIsDefault"] == true,
                f["audioTrack"].is_null(),
                f["isDrc"] != true,
                number(f, "bitrate"),
            );
            Some((priority, track(f)?))
        })
        .max_by_key(|(priority, _)| *priority)
        .map(|(_, audio)| audio)
}

fn resolution(format: &Value) -> Option<u32> {
    // Prefer the player's nominal label for cropped and portrait video.
    let w = number(format, "width");
    let h = number(format, "height");
    let label = format["qualityLabel"]
        .as_str()
        .and_then(|s| s.split_once('p'))
        .and_then(|(digits, _)| digits.parse::<u32>().ok());
    let size = label.or_else(|| u32::try_from(if w == 0 { h } else { w.min(h) }).ok())?;
    (size > 0).then_some(size)
}

#[cfg(test)]
fn select(player: &Value, id: &str) -> Result<Video, &'static str> {
    parse(player, id, Profile::Adaptive)
}

pub fn parse(player: &Value, id: &str, profile: Profile) -> Result<Video, &'static str> {
    let details = &player["videoDetails"];
    match player["playabilityStatus"]["status"].as_str() {
        Some("OK") => {}
        Some("LOGIN_REQUIRED" | "AGE_CHECK_REQUIRED" | "CONTENT_CHECK_REQUIRED") => {
            return Err("YouTube requires sign-in or verification for this video.");
        }
        Some("LIVE_STREAM_OFFLINE") => return Err("This broadcast is offline."),
        _ => return Err("YouTube did not make this video available for playback."),
    }
    if details["videoId"].as_str() != Some(id) || details["isPrivate"] == true {
        return Err("YouTube did not return the requested public video.");
    }
    if details["isLive"] == true || details["isUpcoming"] == true {
        return Err("Live and upcoming broadcasts are not supported.");
    }
    let data = &player["streamingData"];
    let aac = best_audio(data, Container::Mp4);
    let opus = best_audio(data, Container::Webm);
    let mut variants = formats(&data["adaptiveFormats"])
        .map(|f| (f, false))
        .chain(formats(&data["formats"]).map(|f| (f, true)))
        .filter_map(|(f, combined)| {
            let mime = f["mimeType"].as_str()?;
            let container = Container::from_mime(mime, "video")?;
            let codec = Codec::parse(mime, container)?;
            let rank = Rank {
                resolution: resolution(f)?,
                pixels: number(f, "height").saturating_mul(number(f, "width")),
                fps: number(f, "fps"),
                hdr: matches!(
                    f["colorInfo"]["transferCharacteristics"].as_str(),
                    Some(
                        "COLOR_TRANSFER_CHARACTERISTICS_SMPTEST2084"
                            | "COLOR_TRANSFER_CHARACTERISTICS_ARIB_STD_B67"
                    )
                ) || f["qualityLabel"]
                    .as_str()
                    .is_some_and(|s| s.contains("HDR")),
                codec,
                bitrate: number(f, "bitrate"),
                combined,
            };
            let streams = if combined {
                if !mime.contains(container.audio()) {
                    return None;
                }
                Streams::Combined(stream_url(f)?)
            } else {
                let audio = match container {
                    Container::Mp4 => aac.as_ref(),
                    Container::Webm => opus.as_ref(),
                }?;
                Streams::Separate {
                    video: track(f)?,
                    audio: audio.clone(),
                }
            };
            Some(Variant {
                streams,
                container,
                rank,
                profile,
            })
        })
        .collect::<Vec<_>>();
    variants.sort_by(|a, b| b.rank.cmp(&a.rank));
    Ok(Video {
        title: details["title"].as_str().unwrap_or("Video").to_owned(),
        variants,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "abcDEF_12-3";
    fn response() -> Value {
        json!({
            "playabilityStatus": {"status": "OK"},
            "videoDetails": {"videoId": ID, "title":"Recording"},
            "streamingData": {
                "adaptiveFormats": [
                    {"mimeType":"video/mp4; codecs=\"avc1.42E01E\"", "height":720,
                     "contentLength":"123", "url":"https://media.googlevideo.com/videoplayback?v=hd"},
                    {"mimeType":"video/mp4; codecs=\"avc1.4d401e\"", "height":360,
                     "contentLength":"100", "url":"https://media.googlevideo.com/videoplayback?v=sd"},
                    {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"", "audioTrack":{"audioIsDefault":true},
                     "bitrate":96000, "contentLength":"50", "url":"https://media.googlevideo.com/videoplayback?a=main"},
                    {"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"", "audioTrack":{"audioIsDefault":false},
                     "bitrate":128000, "contentLength":"75", "url":"https://media.googlevideo.com/videoplayback?a=dub"}
                ]
            }
        })
    }

    #[test]
    fn selects_highest_video_and_default_audio() {
        let request: Value = serde_json::from_str(&player_request(ID, Profile::Adaptive)).unwrap();
        assert_eq!(request["videoId"], ID);
        let selected = select(&response(), ID).unwrap();
        let Streams::Separate { video, audio } = &selected.best(None).unwrap().streams else {
            panic!()
        };
        assert_eq!(selected.title, "Recording");
        assert_eq!(video.length, 123);
        assert_eq!(video.url.query(), Some("v=hd"));
        assert_eq!(audio.length, 50);
        assert_eq!(audio.url.query(), Some("a=main"));
    }

    #[test]
    fn prefers_combined_at_equal_resolution_and_never_saves_only_video() {
        let mut data = response();
        data["streamingData"]["formats"] = json!([{
            "mimeType":"video/mp4; codecs=\"avc1.4d401e, mp4a.40.2\"", "height":720,
            "url":"https://media.googlevideo.com/videoplayback?both=1"
        }]);
        let catalog = select(&data, ID).unwrap();
        let Streams::Combined(url) = &catalog.best(None).unwrap().streams else {
            panic!()
        };
        assert_eq!(url.query(), Some("both=1"));
        data["streamingData"]["formats"] = Value::Null;
        data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap()
            .truncate(2);
        assert!(select(&data, ID).unwrap().best(None).is_none());
    }

    #[test]
    fn stops_on_restricted_mismatched_or_live_video() {
        let mut data = response();
        assert!(select(&data, "other").is_err());
        data["videoDetails"]["isLive"] = json!(true);
        assert!(select(&data, ID).is_err());
        data["videoDetails"]["isLive"] = json!(false);
        data["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        assert!(select(&data, ID).is_err());
    }

    #[test]
    fn rejects_non_media_urls_and_protected_tracks() {
        for url in [
            "https://notgooglevideo.com/videoplayback",
            "https://googlevideo.com.other.example/videoplayback",
            "http://media.googlevideo.com/videoplayback",
            "https://user@media.googlevideo.com/videoplayback",
            "https://media.googlevideo.com/other",
        ] {
            assert!(stream_url(&json!({"url":url})).is_none());
        }
        for key in ["signatureCipher", "drmFamilies", "cipher"] {
            let mut data = response();
            data["streamingData"]["adaptiveFormats"][0][key] = json!("protected");
            data["streamingData"]["adaptiveFormats"][1]["url"] = Value::Null;
            assert!(select(&data, ID).unwrap().best(None).is_none());
        }
    }

    #[test]
    fn fallback_keeps_4k_before_hd_and_respects_manual_resolution() {
        let mut data = response();
        let formats = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        for (mime, kind) in [
            ("video/mp4; codecs=\"av01.0.12M.08\"", "av1"),
            ("video/webm; codecs=\"vp9\"", "vp9"),
            ("audio/webm; codecs=\"opus\"", "opus"),
        ] {
            formats.push(json!({
                "mimeType":mime, "width":3840, "height":2160, "contentLength":"128",
                "url":format!("https://media.googlevideo.com/videoplayback?format={kind}")
            }));
        }
        let catalog = select(&data, ID).unwrap();
        let labels = |size| {
            catalog
                .choices(size)
                .map(Variant::label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(None), ["2160p · AV1", "2160p · VP9", "720p · H.264"]);
        assert_eq!(labels(Some(2160)), ["2160p · AV1", "2160p · VP9"]);
        assert_eq!(labels(Some(360)), ["360p · H.264"]);
    }

    #[test]
    fn lists_real_tiers_and_allows_exact_manual_choice() {
        let mut data = response();
        let formats = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        formats.push(json!({"mimeType":"video/mp4; codecs=\"av01.0.16M.08\"",
            "width":7680,"height":4320,"qualityLabel":"4320p60","fps":60,
            "contentLength":"1024", "url":"https://media.googlevideo.com/videoplayback?a=8k"}));
        formats.push(json!({"mimeType":"video/webm; codecs=\"vp9\"",
            "width":3840,"height":2026,"qualityLabel":"2160p","fps":60,
            "contentLength":"512", "url":"https://media.googlevideo.com/videoplayback?v=4k"}));
        formats.push(json!({"mimeType":"audio/webm; codecs=\"opus\"",
            "contentLength":"30", "url":"https://media.googlevideo.com/videoplayback?a=opus"}));
        let catalog = select(&data, ID).unwrap();
        assert_eq!(catalog.resolutions(), vec![4320, 2160, 720, 360]);
        assert_eq!(catalog.best(None).unwrap().label(), "4320p · AV1");
        let requested = catalog.best(Some(2160)).unwrap();
        assert_eq!(requested.container, Container::Webm);
        assert_eq!(requested.label(), "2160p · VP9");
        let Streams::Separate { audio, .. } = &requested.streams else {
            panic!()
        };
        assert_eq!(audio.url.query(), Some("a=opus"));
        assert!(catalog.best(Some(1080)).is_none());
    }

    #[test]
    fn same_tier_prefers_higher_fps_and_does_not_mix_containers() {
        let mut data = response();
        let formats = data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap();
        formats.push(json!({"mimeType":"video/webm; codecs=\"vp09.00.51.08\"",
            "width":2160,"height":3840,"qualityLabel":"2160p60",
            "contentLength":"456", "url":"https://media.googlevideo.com/videoplayback?v=unpaired"}));
        formats.push(json!({"mimeType":"video/mp4; codecs=\"av01.0.12M.08\"",
            "width":720,"height":1280,"fps":30,"contentLength":"123",
            "url":"https://media.googlevideo.com/videoplayback?v=portrait"}));
        formats.push(json!({"mimeType":"video/mp4; codecs=\"avc1.4d401e\"",
            "width":1280,"height":720,"fps":60, "contentLength":"456",
            "url":"https://media.googlevideo.com/videoplayback?v=fast"}));
        let catalog = select(&data, ID).unwrap();
        assert_eq!(catalog.resolutions(), vec![720, 360]);
        assert_eq!(catalog.best(None).unwrap().label(), "720p · H.264");
    }
}
