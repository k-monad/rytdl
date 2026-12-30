use std::ffi::c_void;
use std::io::{self, Read};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use url::{Position, Url};
use windows_sys::Win32::Networking::WinHttp::*;

use crate::video_url::{https_url, media_host};
use crate::windows_text::wide;

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn check_cancel(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Download cancelled.",
        ))
    } else {
        Ok(())
    }
}

enum Method<'a> {
    Get,
    Json(&'a str),
    Range { start: u64, end: u64, total: u64 },
}

fn correct_range(header: &str, start: u64, end: u64, total: u64) -> bool {
    header == format!("bytes {start}-{end}/{total}")
}

pub struct Client(Handle);

#[derive(Debug)]
pub struct Unavailable;

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("YouTube didn't serve this stream. Try another resolution.")
    }
}
impl std::error::Error for Unavailable {}

impl Client {
    pub fn new() -> io::Result<Self> {
        unsafe {
            let session = Handle::new(WinHttpOpen(
                wide(concat!(
                    env!("CARGO_PKG_NAME"),
                    "/",
                    env!("CARGO_PKG_VERSION")
                ))
                .as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            ))?;
            checked(WinHttpSetTimeouts(session.0, 8000, 8000, 8000, 12000))?;
            Ok(Self(session))
        }
    }

    pub fn player(&self, body: &str, cancelled: &AtomicBool) -> io::Result<Response<'_>> {
        let url = Url::parse("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
            .map_err(io::Error::other)?;
        self.send(
            url,
            Method::Json(body),
            |url| url.host_str() == Some("www.youtube.com"),
            cancelled,
        )
    }

    pub fn range(
        &self,
        url: &Url,
        start: u64,
        end: u64,
        total: u64,
        cancelled: &AtomicBool,
    ) -> io::Result<Response<'_>> {
        self.send(
            url.clone(),
            Method::Range { start, end, total },
            media_host,
            cancelled,
        )
    }

    pub fn get(
        &self,
        url: Url,
        allowed: impl Fn(&Url) -> bool,
        cancelled: &AtomicBool,
    ) -> io::Result<Response<'_>> {
        self.send(url, Method::Get, allowed, cancelled)
    }

    fn send(
        &self,
        mut url: Url,
        method: Method<'_>,
        allowed: impl Fn(&Url) -> bool,
        cancelled: &AtomicBool,
    ) -> io::Result<Response<'_>> {
        for _ in 0..6 {
            check_cancel(cancelled)?;
            if url.scheme() != "https" || !allowed(&url) {
                return Err(io::Error::other(
                    "The file link redirected to an unsupported address.",
                ));
            }
            let response = self.request(url, &method, cancelled)?;
            match response.header(WINHTTP_QUERY_STATUS_CODE).as_deref() {
                Some("200") if matches!(method, Method::Range { start: 1.., .. }) => {
                    return Err(io::Error::other(
                        "The server did not resume the requested track.",
                    ));
                }
                Some("200") => return Ok(response),
                Some("206") => {
                    if let Method::Range { start, end, total } = method
                        && response
                            .header(WINHTTP_QUERY_CONTENT_RANGE)
                            .is_some_and(|h| correct_range(&h, start, end, total))
                    {
                        return Ok(response);
                    }
                    return Err(io::Error::other(
                        "The server returned an unexpected part of the video.",
                    ));
                }
                Some("301" | "302" | "303" | "307" | "308")
                    if !matches!(method, Method::Json(_)) =>
                {
                    let next = response
                        .header(WINHTTP_QUERY_LOCATION)
                        .and_then(|location| response.url.join(&location).ok())
                        .filter(|location| location.scheme() == "https")
                        .and_then(|location| https_url(location.as_str()));
                    url = next.ok_or_else(|| {
                        io::Error::other("The server sent an invalid HTTPS redirect.")
                    })?;
                }
                Some("403" | "404" | "410") if media_host(&response.url) => {
                    return Err(io::Error::other(Unavailable));
                }
                Some(code) => {
                    return Err(io::Error::other(format!(
                        "The server returned HTTP {code}."
                    )));
                }
                None => {
                    return Err(io::Error::other(
                        "The server did not return an HTTP status.",
                    ));
                }
            }
        }
        Err(io::Error::other("The server returned too many redirects."))
    }

    fn request(
        &self,
        url: Url,
        method: &Method<'_>,
        cancelled: &AtomicBool,
    ) -> io::Result<Response<'_>> {
        let host = url
            .host_str()
            .ok_or_else(|| io::Error::other("The link has no host."))?;
        let target = &url[Position::BeforePath..Position::AfterQuery];
        let (verb, headers, body) = match method {
            Method::Get => ("GET", String::new(), ""),
            Method::Range { start, end, .. } => {
                ("GET", format!("Range: bytes={start}-{end}\r\n"), "")
            }
            Method::Json(body) => (
                "POST",
                "Content-Type: application/json\r\n".to_string(),
                *body,
            ),
        };
        let headers = wide(headers);
        let body_len = u32::try_from(body.len()).map_err(io::Error::other)?;
        let data = if body.is_empty() {
            null()
        } else {
            body.as_ptr().cast()
        };
        // WinHTTP uses these buffers synchronously through ReceiveResponse.

        unsafe {
            let connection = Handle::new(WinHttpConnect(
                self.0.0,
                wide(host).as_ptr(),
                url.port().unwrap_or(443),
                0,
            ))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                wide(verb).as_ptr(),
                wide(target).as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
            ))?;
            let disabled = WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_AUTHENTICATION
                | WINHTTP_DISABLE_REDIRECTS;
            checked(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const disabled).cast(),
                size_of::<u32>() as u32,
            ))?;
            check_cancel(cancelled)?;
            checked(WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                data,
                body_len,
                body_len,
                0,
            ))?;
            check_cancel(cancelled)?;
            checked(WinHttpReceiveResponse(request.0, null_mut()))?;
            Ok(Response {
                request,
                _connection: connection,
                _client: self,
                url,
            })
        }
    }
}

pub struct Response<'session> {
    request: Handle,
    _connection: Handle,
    _client: &'session Client,
    pub url: Url,
}

impl Response<'_> {
    fn header(&self, kind: u32) -> Option<String> {
        let mut buffer = vec![0u16; 8192];
        let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                kind,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
                null_mut(),
            )
        };
        if ok == 0 {
            return None;
        }
        Some(
            String::from_utf16_lossy(&buffer[..bytes as usize / 2])
                .trim_end_matches('\0')
                .to_owned(),
        )
    }

    pub fn partial(&self) -> bool {
        self.header(WINHTTP_QUERY_STATUS_CODE).as_deref() == Some("206")
    }

    pub fn length(&self) -> Option<u64> {
        self.header(WINHTTP_QUERY_CONTENT_LENGTH)?.parse().ok()
    }

    pub fn content_type(&self) -> Option<String> {
        let header = self.header(WINHTTP_QUERY_CONTENT_TYPE)?;
        Some(header.split(';').next()?.trim().to_ascii_lowercase())
    }
}

impl Read for Response<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let capacity = buffer.len().min(u32::MAX as usize) as u32;
        let mut bytes = 0;
        unsafe {
            checked(WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                capacity,
                &mut bytes,
            ))?;
        }
        Ok(bytes as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::correct_range;
    #[test]
    fn requires_exact_content_range() {
        assert!(correct_range("bytes 100-199/300", 100, 199, 300));
        for header in [
            "bytes 0-99/300",
            "bytes 100-199/301",
            "bytes 100-198/300",
            "bytes 100-199/*",
        ] {
            assert!(!correct_range(header, 100, 199, 300));
        }
    }
}
