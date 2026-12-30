use url::Url;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Youtube(String),
    File(Url),
}

const INVALID: &str = "Enter a YouTube video link or an HTTPS video file link.";
const NOT_VIDEO: &str = "Enter a link to an individual YouTube video.";

impl Source {
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let text = input.trim();
        let explicit = text.contains("://");
        let url = if explicit {
            parse_url(text)
        } else {
            parse_url(&format!("https://{text}"))
        }
        .ok_or(INVALID)?;

        let path = url.path().strip_suffix('/').unwrap_or(url.path());
        let id = match url.host_str().ok_or(INVALID)? {
            "youtu.be" | "www.youtu.be" => path.strip_prefix('/').ok_or(NOT_VIDEO)?.to_owned(),
            "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "www.youtube-nocookie.com"
            | "youtube-nocookie.com" => {
                if path == "/watch" {
                    let mut ids = url.query_pairs().filter(|(key, _)| key == "v");
                    let id = ids.next().ok_or(NOT_VIDEO)?.1;
                    if ids.next().is_some() {
                        return Err(NOT_VIDEO);
                    }
                    id.into_owned()
                } else {
                    path.strip_prefix("/shorts/")
                        .or_else(|| path.strip_prefix("/live/"))
                        .or_else(|| path.strip_prefix("/embed/"))
                        .ok_or(NOT_VIDEO)?
                        .to_owned()
                }
            }
            host if host.ends_with(".youtube.com")
                || host.ends_with(".youtu.be")
                || host.contains("youtube.com.")
                || host.contains("youtu.be.") =>
            {
                return Err(NOT_VIDEO);
            }
            _ if explicit && url.scheme() == "https" && url.path() != "/" => {
                return Ok(Self::File(url));
            }
            _ => return Err(INVALID),
        };
        if id.len() != 11
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(NOT_VIDEO);
        }
        // Only the ID goes into the player request. Discard share and tracking parameters.
        Ok(Self::Youtube(id))
    }
}

fn parse_url(text: &str) -> Option<Url> {
    if text.len() > 16_384
        || text
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let mut url = Url::parse(text).ok()?;
    let host = url.domain()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !host.contains('.')
        || host.ends_with('.')
        || [".local", ".localhost", ".internal", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s))
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

pub fn https_url(text: &str) -> Option<Url> {
    parse_url(text).filter(|url| url.scheme() == "https")
}

pub fn media_host(url: &Url) -> bool {
    url.domain()
        .is_some_and(|host| host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_the_id() {
        for input in [
            "https://www.youtube.com/watch?v=abcDEF_12-3",
            " https://youtu.be/abcDEF_12-3?si=tracking ",
            "m.youtube.com/watch?list=PL123&v=abcDEF_12-3#fragment",
            "http://youtube.com/shorts/abcDEF_12-3/",
            "https://www.youtube.com/live/abcDEF_12-3",
            "https://youtube.com/embed/abcDEF_12-3",
            "https://www.youtube-nocookie.com/embed/abcDEF_12-3",
        ] {
            assert_eq!(
                Source::parse(input),
                Ok(Source::Youtube("abcDEF_12-3".into()))
            );
        }
    }

    #[test]
    fn requires_an_unambiguous_video_or_explicit_https_file() {
        for input in [
            "https://www.youtube.com@evil.example/watch?v=abcDEF_12-3",
            "https://www.youtube.com.evil.example/watch?v=abcDEF_12-3",
            "https://user@www.youtube.com/watch?v=abcDEF_12-3",
            "https://youtube.com:444/watch?v=abcDEF_12-3",
            "https://youtube.com/redirect?q=https://other.example",
            "https://youtube.com/watch?v=abcDEF_12-3&v=abcDEF_12-4",
            "https://youtu.be/abcDE\nF_12-3",
            "https://youtu.be/abcDEF_12-3/extra",
            "https://youtube.com/playlist?list=PL123",
            "https://youtube.com/@channel",
            "file:///video.mp4",
            "http://media.example/video.mp4",
            "https://localhost/video.mp4",
            "https://[::1]/video.mp4",
            "media.example/video.mp4",
            "--exec=anything",
        ] {
            assert!(Source::parse(input).is_err(), "Accepted {input}");
        }
        assert!(matches!(
            Source::parse("https://media.example/video.mp4"),
            Ok(Source::File(_))
        ));
    }
}
