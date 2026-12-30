//! Public on-demand player responses. Only use complete URLs from the player.
//! The player API is unofficial and can change independently of the app.

use serde_json::{Value, json};
use url::Url;

use crate::video_url::{https_url, media_host};

pub fn player_request(id: &str) -> String {
    // This playback profile offers ISO BMFF tracks compatible with our muxer.
    json!({
        "context": { "client": { "clientName": "IOS_PRODUCER", "clientVersion": "0.147.945" } },
        "videoId": id,
    })
    .to_string()
}

pub struct Track {
    pub url: Url,
    pub length: u64,
}

pub enum Streams {
    Combined(Url),
    Separate { video: Track, audio: Track },
}

pub struct Video {
    pub title: String,
    pub streams: Streams,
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

fn quality(format: &Value) -> (u64, u64, u64, u64) {
    (
        number(format, "height"),
        number(format, "width"),
        number(format, "fps"),
        number(format, "bitrate"),
    )
}

fn formats(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn select(player: &Value, id: &str) -> Result<Video, &'static str> {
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
    let progressive = formats(&data["formats"])
        .filter_map(|f| {
            let mime = f["mimeType"].as_str()?;
            let both =
                mime.starts_with("video/mp4;") && mime.contains("avc1.") && mime.contains("mp4a.")
                    || mime.starts_with("video/webm;")
                        && (mime.contains("opus") || mime.contains("vorbis"));
            both.then_some((quality(f), stream_url(f)?))
        })
        .max_by_key(|(quality, _)| *quality);

    let video = formats(&data["adaptiveFormats"])
        .filter_map(|f| {
            let mime = f["mimeType"].as_str()?;
            if !mime.starts_with("video/mp4;") || !mime.contains("avc1.") {
                return None;
            }
            Some((quality(f), track(f)?))
        })
        .max_by_key(|(quality, _)| *quality);
    let audio = formats(&data["adaptiveFormats"])
        .filter_map(|f| {
            let mime = f["mimeType"].as_str()?;
            if !mime.starts_with("audio/mp4;") || !mime.contains("mp4a.40.") {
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
        .max_by_key(|(priority, _)| *priority);

    let streams = match (video, audio, progressive) {
        (Some((q, video)), Some((_, audio)), combined)
            if combined.as_ref().is_none_or(|(other, _)| q.0 > other.0) =>
        {
            Streams::Separate { video, audio }
        }
        (_, _, Some((_, url))) => Streams::Combined(url),
        _ => {
            return Err(
                "YouTube did not offer a supported video with audio. Try a direct file link.",
            );
        }
    };
    let title = details["title"].as_str().unwrap_or("Video");
    Ok(Video {
        title: title.to_owned(),
        streams,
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
        let request: Value = serde_json::from_str(&player_request(ID)).unwrap();
        assert_eq!(request["videoId"], ID);
        let selected = select(&response(), ID).unwrap();
        let Streams::Separate { video, audio } = selected.streams else {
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
        let Streams::Combined(url) = select(&data, ID).unwrap().streams else {
            panic!()
        };
        assert_eq!(url.query(), Some("both=1"));
        data["streamingData"]["formats"] = Value::Null;
        data["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap()
            .truncate(2);
        assert!(select(&data, ID).is_err());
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
            assert!(select(&data, ID).is_err());
        }
    }
}
