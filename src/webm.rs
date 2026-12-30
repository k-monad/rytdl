//! Interleave clear, single-track VP9 or AV1 and Opus WebM files.
//! Only block headers change. Keep the compressed data, codec initialization,
//! delay, discard padding and per-track timestamps intact.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const EBML: u32 = 0x1a45dfa3;
const SEGMENT: u32 = 0x18538067;
const INFO: u32 = 0x1549a966;
const TRACKS: u32 = 0x1654ae6b;
const CLUSTER: u32 = 0x1f43b675;
const CUES: u32 = 0x1c53bb6b;
const SIMPLE_BLOCK: u32 = 0xa3;
const GROUP: u32 = 0xa0;
const MAX_META: u64 = 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Unsupported or incomplete WebM track.",
    )
}

fn check(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Download cancelled.",
        ));
    }
    Ok(())
}

// EBML IDs retain their width bit. Sizes and block track numbers omit it.
fn vint(r: &mut impl Read, id: bool) -> io::Result<(u64, usize)> {
    let mut bytes = [0; 8];
    r.read_exact(&mut bytes[..1])?;
    let width = bytes[0].leading_zeros() as usize + 1;
    if width > if id { 4 } else { 8 } {
        return Err(invalid());
    }
    if !id {
        bytes[0] ^= 0x80 >> (width - 1);
    }
    r.read_exact(&mut bytes[1..width])?;
    Ok((u64::from_be_bytes(bytes) >> (8 * (8 - width)), width))
}

struct Element {
    id: u32,
    start: u64,
    end: u64,
}

impl Element {
    fn data(&self, r: &mut impl Read, limit: u64) -> io::Result<Vec<u8>> {
        let len = self.end - self.start;
        if len > limit {
            return Err(invalid());
        }
        let mut data = vec![0; len as usize];
        r.read_exact(&mut data)?;
        Ok(data)
    }
}

fn next(r: &mut (impl Read + Seek), limit: u64) -> io::Result<Option<Element>> {
    let pos = r.stream_position()?;
    if pos == limit {
        return Ok(None);
    }
    if pos > limit {
        return Err(invalid());
    }
    let (id, n) = vint(r, true)?;
    let (size, m) = vint(r, false)?;
    let start = pos + (n + m) as u64;
    let end = if size == (1 << (7 * m)) - 1 {
        if id != u64::from(SEGMENT) {
            return Err(invalid());
        }
        limit
    } else {
        start.checked_add(size).ok_or_else(invalid)?
    };
    if start > limit || end > limit {
        return Err(invalid());
    }
    Ok(Some(Element {
        id: id as u32,
        start,
        end,
    }))
}

fn children(
    data: &[u8],
    mut visit: impl FnMut(u32, usize, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut r = Cursor::new(data);
    while let Some(el) = next(&mut r, data.len() as u64)? {
        let at = el.start as usize;
        visit(el.id, at, &data[at..el.end as usize])?;
        r.set_position(el.end);
    }
    Ok(())
}

fn uint(data: &[u8]) -> io::Result<u64> {
    if data.len() > 8 {
        return Err(invalid());
    }
    let mut bytes = [0; 8];
    bytes[8 - data.len()..].copy_from_slice(data);
    Ok(u64::from_be_bytes(bytes))
}

fn float(data: &[u8]) -> io::Result<f64> {
    let value = match data.len() {
        4 => f64::from(f32::from_bits(uint(data)? as u32)),
        8 => f64::from_bits(uint(data)?),
        _ => return Err(invalid()),
    };
    if !value.is_finite() || value <= 0.0 {
        return Err(invalid());
    }
    Ok(value)
}

fn write_element(w: &mut impl Write, id: u32, data: &[u8]) -> io::Result<()> {
    let size = data.len() as u64;
    let width = ((size + 1).ilog2() / 7 + 1) as usize;
    w.write_all(&id.to_be_bytes()[(id.leading_zeros() / 8) as usize..])?;
    w.write_all(&(size | (1 << (width * 7))).to_be_bytes()[8 - width..])?;
    w.write_all(data)
}

// Use fixed-width size fields for the two levels whose sizes are known only
// after writing. A multi-gigabyte cluster never has to be buffered.
fn begin(w: &mut (impl Write + Seek), id: u32) -> io::Result<u64> {
    w.write_all(&id.to_be_bytes())?;
    w.write_all(&[0; 8])?;
    w.stream_position()
}

fn finish(w: &mut (impl Write + Seek), start: u64) -> io::Result<()> {
    let end = w.stream_position()?;
    let len = end - start;
    if len >= (1 << 56) - 1 {
        return Err(invalid());
    }
    w.seek(SeekFrom::Start(start - 8))?;
    w.write_all(&(len | (1 << 56)).to_be_bytes())?;
    w.seek(SeekFrom::Start(end))?;
    Ok(())
}

struct Track<R> {
    file: R,
    end: u64,
    cluster_end: u64,
    cluster_time: Option<u64>,
    entry: Vec<u8>,
    original: u64,
    number: u8,
    scale: u64,
    duration: f64,
    delay: u64,
}

impl<R: Read + Seek> Track<R> {
    fn open(mut file: R, number: u8, stop: &AtomicBool) -> io::Result<Self> {
        let length = file.seek(SeekFrom::End(0))?;
        file.rewind()?;
        let header = next(&mut file, length)?.ok_or_else(invalid)?;
        if header.id != EBML {
            return Err(invalid());
        }
        let mut webm = false;
        children(&header.data(&mut file, MAX_META)?, |id, _, data| {
            if id == 0x4282 {
                webm = data == b"webm";
            }
            Ok(())
        })?;
        let segment = next(&mut file, length)?.ok_or_else(invalid)?;
        if !webm || segment.id != SEGMENT || segment.end != length {
            return Err(invalid());
        }
        let mut track = Self {
            file,
            end: length,
            cluster_end: 0,
            cluster_time: None,
            entry: Vec::new(),
            original: 0,
            number,
            scale: 1_000_000,
            duration: 0.,
            delay: 0,
        };
        let mut info = false;
        while let Some(el) = next(&mut track.file, length)? {
            check(stop)?;
            match el.id {
                INFO if !info => {
                    info = true;
                    children(&el.data(&mut track.file, MAX_META)?, |id, _, data| {
                        match id {
                            0x2ad7b1 => track.scale = uint(data)?,
                            0x4489 => track.duration = float(data)?,
                            _ => {}
                        }
                        Ok(())
                    })?;
                }
                TRACKS => children(&el.data(&mut track.file, MAX_META)?, |id, _, data| {
                    if id == 0xae {
                        track.init_entry(data)?;
                    }
                    Ok(())
                })?,
                CLUSTER if info && !track.entry.is_empty() && track.scale > 0 => {
                    track.cluster_end = el.end;
                    return Ok(track);
                }
                CLUSTER | INFO => return Err(invalid()),
                _ => {
                    track.file.seek(SeekFrom::Start(el.end))?;
                }
            }
        }
        Err(invalid())
    }

    fn init_entry(&mut self, data: &[u8]) -> io::Result<()> {
        if !self.entry.is_empty() {
            return Err(invalid());
        }
        let mut fields = Vec::new();
        let mut kind = 0;
        let mut codec = false;
        let mut settings = false;
        write_element(&mut fields, 0xd7, &[self.number])?;
        write_element(&mut fields, 0x73c5, &[self.number])?;
        children(data, |id, _, value| {
            match id {
                0xd7 => {
                    self.original = uint(value)?;
                    return Ok(());
                }
                0x73c5 | 0xbf | 0xec => return Ok(()),
                0x6d80 | 0x537f => return Err(invalid()), // content encodings or track offset
                0x23314f if float(value)? != 1.0 => return Err(invalid()),
                0x83 => kind = uint(value)?,
                0x86 => {
                    codec = matches!(
                        (self.number, value),
                        (1, b"V_VP9" | b"V_AV1") | (2, b"A_OPUS")
                    )
                }
                0xe0 | 0xe1 => settings = id == if self.number == 1 { 0xe0 } else { 0xe1 },
                0x56aa => self.delay = uint(value)?,
                _ => {}
            }
            write_element(&mut fields, id, value)
        })?;
        if !codec || !settings || self.original == 0 || kind != u64::from(self.number) {
            return Err(invalid());
        }
        write_element(&mut self.entry, 0xae, &fields)
    }

    fn packet(&mut self, stop: &AtomicBool) -> io::Result<Option<Packet>> {
        loop {
            check(stop)?;
            if let Some(el) = next(&mut self.file, self.cluster_end)? {
                match el.id {
                    0xe7 if self.cluster_time.is_none() => {
                        self.cluster_time = Some(uint(&el.data(&mut self.file, 8)?)?);
                    }
                    SIMPLE_BLOCK | GROUP => {
                        let base = self.cluster_time.ok_or_else(invalid)?;
                        let limit = if self.number == 1 {
                            32 * MAX_META
                        } else {
                            MAX_META
                        };
                        let data = el.data(&mut self.file, limit)?;
                        return Packet::parse(el.id, data, base, self.original).map(Some);
                    }
                    0xbf | 0xec | 0xa7 | 0xab => {
                        self.file.seek(SeekFrom::Start(el.end))?;
                    }
                    _ => return Err(invalid()),
                }
            } else {
                let Some(el) = next(&mut self.file, self.end)? else {
                    return Ok(None);
                };
                match el.id {
                    CLUSTER => {
                        self.cluster_time = None;
                        self.cluster_end = el.end;
                    }
                    TRACKS | INFO => return Err(invalid()),
                    _ => {
                        self.file.seek(SeekFrom::Start(el.end))?;
                        self.cluster_end = el.end;
                    }
                }
            }
        }
    }
}

struct Packet {
    id: u32,
    data: Vec<u8>,
    offset: usize,
    time: u64,
    key: bool,
}

impl Packet {
    fn parse(id: u32, data: Vec<u8>, base: u64, original: u64) -> io::Result<Self> {
        let mut key = true;
        let (offset, len) = if id == GROUP {
            let mut block = None;
            children(&data, |id, at, body| {
                match id {
                    0xa1 if block.is_none() => block = Some((at, body.len())),
                    0xa1 | 0xbf => return Err(invalid()),
                    0xfb => key = false, // ReferenceBlock
                    _ => {}
                }
                Ok(())
            })?;
            block.ok_or_else(invalid)?
        } else {
            (0, data.len())
        };
        let block = &data[offset..offset + len];
        if block.len() < 5 || block[0] < 0x80 || u64::from(block[0] & 0x7f) != original {
            return Err(invalid());
        }
        if id == SIMPLE_BLOCK {
            key = block[3] & 0x80 != 0;
        }
        let delta = i16::from_be_bytes([block[1], block[2]]);
        let time = base
            .checked_add_signed(i64::from(delta))
            .ok_or_else(invalid)?;
        Ok(Self {
            id,
            data,
            offset,
            time,
            key,
        })
    }

    fn write(mut self, w: &mut impl Write, number: u8, base: u64) -> io::Result<()> {
        let relative =
            i16::try_from(i128::from(self.time) - i128::from(base)).map_err(|_| invalid())?;
        self.data[self.offset] = 0x80 | number;
        self.data[self.offset + 1..self.offset + 3].copy_from_slice(&relative.to_be_bytes());
        write_element(w, self.id, &self.data)
    }
}

fn seek_head(info: u64, tracks: u64, cues: u64) -> io::Result<Vec<u8>> {
    let mut entries = Vec::new();
    for (id, pos) in [(INFO, info), (TRACKS, tracks), (CUES, cues)] {
        let mut entry = Vec::new();
        write_element(&mut entry, 0x53ab, &id.to_be_bytes())?;
        write_element(&mut entry, 0x53ac, &pos.to_be_bytes())?;
        write_element(&mut entries, 0x4dbb, &entry)?;
    }
    let mut head = Vec::new();
    write_element(&mut head, 0x114d9b74, &entries)?;
    Ok(head)
}

fn cue(cues: &mut Vec<u8>, time: u64, pos: u64) -> io::Result<()> {
    if cues.len() > 8 * MAX_META as usize {
        return Err(invalid());
    }
    let mut position = Vec::new();
    write_element(&mut position, 0xf7, &[1])?;
    write_element(&mut position, 0xf1, &pos.to_be_bytes())?;
    let mut point = Vec::new();
    write_element(&mut point, 0xb3, &time.to_be_bytes())?;
    write_element(&mut point, 0xb7, &position)?;
    write_element(cues, 0xbb, &point)
}

fn mux<R: Read + Seek>(
    mut video: Track<R>,
    mut audio: Track<R>,
    out: &mut (impl Write + Seek),
    stop: &AtomicBool,
) -> io::Result<()> {
    if video.scale != audio.scale {
        return Err(invalid());
    }
    let mut v = video.packet(stop)?;
    let mut a = audio.packet(stop)?;
    if v.is_none() || a.is_none() {
        return Err(invalid());
    }
    let mut ebml = Vec::new();
    write_element(&mut ebml, 0x4282, b"webm")?;
    write_element(&mut ebml, 0x4287, &[4])?;
    write_element(&mut ebml, 0x4285, &[2])?;
    write_element(out, EBML, &ebml)?;
    let segment = begin(out, SEGMENT)?;
    out.write_all(&seek_head(0, 0, 0)?)?;
    let info_pos = out.stream_position()? - segment;
    let mut info = Vec::new();
    write_element(&mut info, 0x2ad7b1, &video.scale.to_be_bytes())?;
    let app = env!("CARGO_PKG_NAME").as_bytes();
    write_element(&mut info, 0x4d80, app)?;
    write_element(&mut info, 0x5741, app)?;
    let duration = video.duration.max(audio.duration);
    if duration > 0.0 {
        write_element(&mut info, 0x4489, &duration.to_be_bytes())?;
    }
    write_element(out, INFO, &info)?;
    let track_pos = out.stream_position()? - segment;
    video.entry.extend_from_slice(&audio.entry);
    write_element(out, TRACKS, &video.entry)?;
    let mut cues = Vec::new();
    let mut cluster = None;
    let mut base = 0;
    // Merge in presentation order. Preserve the original timestamps on disk:
    // players apply CodecDelay (nanoseconds) from each TrackEntry at playback.
    let scale = i128::from(video.scale);
    loop {
        check(stop)?;
        let take_video = match (&v, &a) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(x), Some(y)) => {
                (i128::from(x.time) - i128::from(y.time))
                    .checked_mul(scale)
                    .ok_or_else(invalid)?
                    <= i128::from(video.delay) - i128::from(audio.delay)
            }
        };
        let (track, pending) = if take_video {
            (&mut video, &mut v)
        } else {
            (&mut audio, &mut a)
        };
        let packet = pending.take().ok_or_else(invalid)?;
        let keyframe = take_video && packet.key;
        if cluster.is_none() || keyframe || packet.time.saturating_sub(base) > i16::MAX as u64 {
            if let Some(start) = cluster {
                finish(out, start)?;
            }
            base = packet.time;
            if keyframe {
                cue(&mut cues, base, out.stream_position()? - segment)?;
            }
            cluster = Some(begin(out, CLUSTER)?);
            write_element(out, 0xe7, &base.to_be_bytes())?;
        }
        packet.write(out, track.number, base)?;
        *pending = track.packet(stop)?;
    }
    finish(out, cluster.ok_or_else(invalid)?)?;
    let cue_pos = out.stream_position()? - segment;
    if cues.is_empty() {
        return Err(invalid());
    }
    write_element(out, CUES, &cues)?;
    finish(out, segment)?;
    out.seek(SeekFrom::Start(segment))?;
    out.write_all(&seek_head(info_pos, track_pos, cue_pos)?)?;
    out.seek(SeekFrom::End(0))?;
    Ok(())
}

/// Write a new staging file. The caller owns publication and partial-file cleanup.
pub fn combine(
    video: &Path,
    audio: &Path,
    output: &Path,
    cancelled: &AtomicBool,
) -> io::Result<()> {
    check(cancelled)?;
    let video = Track::open(BufReader::new(File::open(video)?), 1, cancelled)?;
    let audio = Track::open(BufReader::new(File::open(audio)?), 2, cancelled)?;
    let mut out = BufWriter::new(File::create_new(output)?);
    mux(video, audio, &mut out, cancelled)?;
    out.flush()?;
    out.get_ref().sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(id: u32, data: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        write_element(&mut output, id, data).unwrap();
        output
    }

    // Both sources use track 7. The first frame has a negative cluster offset.
    fn source(codec: &[u8], encrypted: bool) -> Cursor<Vec<u8>> {
        let video = codec != b"A_OPUS";
        let mut entry = element(0xd7, &[7]);
        entry.extend(element(0x83, &[if video { 1 } else { 2 }]));
        entry.extend(element(0x86, codec));
        entry.extend(element(if video { 0xe0 } else { 0xe1 }, &[]));
        if encrypted {
            entry.extend(element(0x6d80, &[]));
        }
        let mut cluster = element(0xe7, &[10]);
        cluster.extend(element(SIMPLE_BLOCK, &[0x87, 255, 246, 0x80, 1]));
        if video {
            cluster.extend(element(SIMPLE_BLOCK, &[0x87, 0, 30, 0x80, 2]));
        } else {
            let mut group = element(0xa1, &[0x87, 0, 10, 0, 3]);
            group.extend(element(0x75a2, &[121]));
            cluster.extend(element(GROUP, &group));
        }
        let mut file = element(EBML, &element(0x4282, b"webm"));
        file.extend(SEGMENT.to_be_bytes());
        file.push(0xff);
        file.extend(element(INFO, &[]));
        file.extend(element(TRACKS, &element(0xae, &entry)));
        file.extend(element(CLUSTER, &cluster));
        Cursor::new(file)
    }

    #[test]
    fn interleaves_both_codecs_and_rebuilds_cluster_positions() -> io::Result<()> {
        let stop = AtomicBool::new(false);
        for codec in [b"V_VP9", b"V_AV1"] {
            let video = Track::open(source(codec, false), 1, &stop)?;
            let audio = Track::open(source(b"A_OPUS", false), 2, &stop)?;
            let mut out = Cursor::new(Vec::new());
            mux(video, audio, &mut out, &stop)?;
            let length = out.position();
            out.rewind()?;
            let header = next(&mut out, length)?.unwrap();
            out.set_position(header.end);
            let segment = next(&mut out, length)?.unwrap();
            assert_eq!(segment.end, length);
            let mut frames = Vec::new();
            let mut positions = Vec::new();
            let mut index = Vec::new();
            while out.position() < length {
                let pos = out.position() - segment.start;
                let el = next(&mut out, length)?.unwrap();
                let data = el.data(&mut out, MAX_META)?;
                if el.id == CLUSTER {
                    positions.push(pos);
                    let mut base = 0;
                    children(&data, |id, _, bytes| {
                        match id {
                            0xe7 => base = uint(bytes)?,
                            SIMPLE_BLOCK | GROUP => {
                                let number = if id == GROUP {
                                    2
                                } else {
                                    u64::from(bytes[0] & 0x7f)
                                };
                                let frame = Packet::parse(id, bytes.to_vec(), base, number)?;
                                frames.push((number, frame.time));
                                if id == GROUP {
                                    assert!(bytes.ends_with(&element(0x75a2, &[121])));
                                }
                            }
                            _ => return Err(invalid()),
                        }
                        Ok(())
                    })?;
                } else if el.id == CUES {
                    index = data;
                }
            }
            assert_eq!(frames, [(1, 0), (2, 0), (2, 20), (1, 40)]);
            let mut expected = Vec::new();
            cue(&mut expected, 0, positions[0])?;
            cue(&mut expected, 40, positions[1])?;
            assert_eq!(expected, index);
        }
        Ok(())
    }

    #[test]
    fn rejects_protected_malformed_and_cancelled_inputs() {
        let stop = AtomicBool::new(false);
        assert!(Track::open(source(b"V_VP9", true), 1, &stop).is_err());
        assert!(Track::open(source(b"A_OPUS", false), 1, &stop).is_err());
        assert!(Packet::parse(SIMPLE_BLOCK, vec![0x81, 0, 0], 0, 1).is_err());
        assert!(Packet::parse(SIMPLE_BLOCK, vec![0x81, 255, 255, 0, 0], 0, 1).is_err());
        assert!(next(&mut Cursor::new([0xa3, 0x8f]), 2).is_err());
        let p = Path::new("");
        assert_eq!(
            combine(p, p, p, &AtomicBool::new(true)).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
