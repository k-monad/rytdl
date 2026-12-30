//! Interleave fragmented AVC, AV1 or VP9 video and AAC audio without transcoding.
//! Only a single traf/trun per moof with a contiguous mdat is supported.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Unsupported or incomplete fragmented MP4.",
    )
}

fn check(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Download cancelled.",
        ));
    }
    Ok(())
}

fn bytes<const N: usize>(data: &[u8], at: usize) -> io::Result<[u8; N]> {
    data.get(at..at + N)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())
}

fn word(data: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(bytes(data, at)?))
}

fn put(data: &mut [u8], at: usize, number: u32) -> io::Result<()> {
    data.get_mut(at..at + 4)
        .ok_or_else(invalid)?
        .copy_from_slice(&number.to_be_bytes());
    Ok(())
}

// The metadata limit keeps all child offsets and derived sizes well within usize.
const MAX_BOX: usize = 4 * 1024 * 1024;

fn find(parent: &[u8], name: &[u8; 4]) -> io::Result<Option<Range<usize>>> {
    let mut result = None;
    let mut pos = 8;
    while pos < parent.len() {
        let len = word(parent, pos)? as usize;
        if !(8..=parent.len() - pos).contains(&len) {
            return Err(invalid());
        }
        let kind = &bytes::<4>(parent, pos + 4)?;
        if matches!(kind, b"pssh" | b"senc" | b"saio" | b"saiz" | b"uuid") {
            return Err(invalid());
        }
        if kind == name && result.replace(pos..pos + len).is_some() {
            return Err(invalid());
        }
        pos += len;
    }
    Ok(result)
}

fn child<'a>(parent: &'a [u8], name: &[u8; 4]) -> io::Result<&'a [u8]> {
    Ok(&parent[find(parent, name)?.ok_or_else(invalid)?])
}

fn edit<'a>(parent: &'a mut [u8], name: &[u8; 4]) -> io::Result<&'a mut [u8]> {
    let range = find(parent, name)?.ok_or_else(invalid)?;
    Ok(&mut parent[range])
}

// Top-level boxes are streamed. Discard single-track indexes, which refer to old offsets.
fn metadata(
    file: &mut File,
    name: &[u8; 4],
    cancelled: &AtomicBool,
) -> io::Result<Option<Vec<u8>>> {
    let end = file.metadata()?.len();
    while file.stream_position()? < end {
        check(cancelled)?;
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let len = word(&head, 0)? as usize;
        if len < 8 || (len - 8) as u64 > end.saturating_sub(file.stream_position()?) {
            return Err(invalid());
        }
        if matches!(&head[4..], b"free" | b"sidx" | b"styp" | b"mfra" | b"emsg") {
            file.seek(SeekFrom::Current((len - 8) as i64))?;
            continue;
        }
        if &head[4..] != name || len > MAX_BOX {
            return Err(invalid());
        }
        let mut data = vec![0; len];
        data[..8].copy_from_slice(&head);
        file.read_exact(&mut data[8..])?;
        return Ok(Some(data));
    }
    Ok(None)
}

fn version(data: &[u8]) -> io::Result<usize> {
    match data.get(8) {
        Some(0) => Ok(0),
        Some(1) => Ok(1),
        _ => Err(invalid()),
    }
}

fn scale(data: &[u8]) -> io::Result<u32> {
    let value = word(data, 20 + version(data)? * 8)?;
    if value == 0 {
        return Err(invalid());
    }
    Ok(value)
}

fn time(data: &[u8], at: usize) -> io::Result<u64> {
    if version(data)? == 0 {
        Ok(word(data, at)?.into())
    } else {
        Ok(u64::from_be_bytes(bytes(data, at)?))
    }
}

fn put_time(data: &mut [u8], at: usize, value: u64) -> io::Result<()> {
    if version(data)? == 0 {
        put(data, at, value.try_into().map_err(|_| invalid())?)
    } else {
        data.get_mut(at..at + 8)
            .ok_or_else(invalid)?
            .copy_from_slice(&value.to_be_bytes());
        Ok(())
    }
}

// tkhd and elst durations use movie units. Keep all media timestamps in mdhd units.
fn rescale(data: &mut [u8], at: usize, from: u32, to: u32) -> io::Result<()> {
    let value =
        (u128::from(time(data, at)?) * u128::from(to) + u128::from(from / 2)) / u128::from(from);
    put_time(data, at, value.try_into().map_err(|_| invalid())?)
}

struct Track {
    file: File,
    id: u32,
    original_id: u32,
    scale: u32,
    duration: u64,
    trak: Vec<u8>,
    trex: Vec<u8>,
    next_time: u64,
}

impl Track {
    fn new(file: File, moov: &[u8], id: u32, movie_scale: u32) -> io::Result<Self> {
        let mut trak = child(moov, b"trak")?.to_vec();
        let mut trex = child(child(moov, b"mvex")?, b"trex")?.to_vec();
        let tkhd = edit(&mut trak, b"tkhd")?;
        let id_at = 20 + 8 * version(tkhd)?;
        let original_id = word(tkhd, id_at)?;
        if original_id == 0 || word(&trex, 12)? != original_id || word(&trex, 16)? != 1 {
            return Err(invalid());
        }
        put(tkhd, id_at, id)?;
        put(&mut trex, 12, id)?;
        let from = scale(child(moov, b"mvhd")?)?;
        if from != movie_scale {
            rescale(tkhd, id_at + 8, from, movie_scale)?;
            if let Some(range) = find(&trak, b"edts")? {
                let edits = edit(&mut trak[range], b"elst")?;
                let width = 12 + 8 * version(edits)?;
                let count = word(edits, 12)? as usize;
                if count > (edits.len() - 16) / width {
                    return Err(invalid());
                }
                for i in 0..count {
                    rescale(edits, 16 + i * width, from, movie_scale)?;
                }
            }
        }
        let duration = time(child(&trak, b"tkhd")?, id_at + 8)?;
        let mdia = child(&trak, b"mdia")?;
        let scale = scale(child(mdia, b"mdhd")?)?;
        let minf = child(mdia, b"minf")?;
        // Only accept a self-contained data reference and a single clear sample entry.
        let dref = child(child(minf, b"dinf")?, b"dref")?;
        if dref.len() != 28
            || word(dref, 12)? != 1
            || word(dref, 16)? != 12
            || &bytes::<4>(dref, 20)? != b"url "
            || word(dref, 24)? != 1
        {
            return Err(invalid());
        }
        let stbl = child(minf, b"stbl")?;
        let stsd = child(stbl, b"stsd")?;
        // Copy the whole sample entry including avcC, av1C, vpcC and color metadata.
        let codec = &bytes::<4>(stsd, 20)?;
        let supported = if id == 1 {
            matches!(codec, b"avc1" | b"av01" | b"vp09")
        } else {
            codec == b"mp4a"
        };
        let handler = if id == 1 { b"vide" } else { b"soun" };
        if word(child(stbl, b"stsz")?, 16)? != 0
            || word(stsd, 12)? != 1
            || word(stsd, 16)? as usize != stsd.len() - 16
            || !supported
            || bytes::<2>(stsd, 30)? != [0, 1]
            || &bytes::<4>(child(mdia, b"hdlr")?, 16)? != handler
        {
            return Err(invalid());
        }
        Ok(Self {
            file,
            id,
            original_id,
            scale,
            duration,
            trak,
            trex,
            next_time: 0,
        })
    }

    fn fragment(&mut self, cancelled: &AtomicBool) -> io::Result<Option<Fragment>> {
        let Some(mut moof) = metadata(&mut self.file, b"moof", cancelled)? else {
            return Ok(None);
        };
        let input_offset = self.file.stream_position()? - moof.len() as u64;
        let mut head = [0; 8];
        self.file.read_exact(&mut head)?;
        let size = word(&head, 0)?;
        if &head[4..] != b"mdat" || size <= 8 {
            return Err(invalid());
        }

        let data_offset = (moof.len() + 8) as u32;
        let traf = edit(&mut moof, b"traf")?;
        let tfhd = edit(traf, b"tfhd")?;
        if word(tfhd, 12)? != self.original_id {
            return Err(invalid());
        }
        put(tfhd, 12, self.id)?;
        let flags = word(tfhd, 8)?;
        let mut pos = 16;
        let absolute = flags & 1 != 0;
        if absolute {
            if u64::from_be_bytes(bytes(tfhd, pos)?) != input_offset {
                return Err(invalid());
            }
            pos += 8;
        }
        if flags & 2 != 0 {
            if word(tfhd, pos)? != 1 {
                return Err(invalid());
            }
            pos += 4;
        }
        let duration = if flags & 8 != 0 {
            let value = word(tfhd, pos)?;
            pos += 4;
            value
        } else {
            word(&self.trex, 20)?
        };
        let sample_size = if flags & 16 != 0 {
            word(tfhd, pos)?
        } else {
            word(&self.trex, 24)?
        };
        let start = match find(traf, b"tfdt")? {
            Some(range) => time(&traf[range], 12)?,
            None => self.next_time,
        };
        let run = child(traf, b"trun")?;
        let flags = word(run, 8)?;
        let count = word(run, 12)? as usize;
        if count == 0 || flags & 1 == 0 || word(run, 16)? != data_offset {
            return Err(invalid());
        }
        let base = if flags & 4 == 0 { 20 } else { 24 };
        let width = 4 * (flags & 0xf00).count_ones() as usize;
        if Some(run.len()) != count.checked_mul(width).and_then(|n| n.checked_add(base)) {
            return Err(invalid());
        }
        let sum = |offset| {
            (0..count).try_fold(0u64, |sum, i| {
                Ok::<_, io::Error>(sum + u64::from(word(run, offset + i * width)?))
            })
        };
        let span = if flags & 0x100 != 0 {
            sum(base)?
        } else {
            u64::from(duration) * count as u64
        };
        let payload = if flags & 0x200 != 0 {
            sum(if flags & 0x100 == 0 { base } else { base + 4 })?
        } else {
            u64::from(sample_size) * count as u64
        };
        if span == 0 || payload != u64::from(size - 8) {
            return Err(invalid());
        }
        self.next_time = start.checked_add(span).ok_or_else(invalid)?;
        Ok(Some(Fragment {
            moof,
            head,
            size,
            start,
            absolute,
        }))
    }
}

struct Fragment {
    moof: Vec<u8>,
    head: [u8; 8],
    size: u32,
    start: u64,
    absolute: bool,
}

impl Fragment {
    fn write(
        mut self,
        input: &mut File,
        out: &mut File,
        seq: u32,
        cancelled: &AtomicBool,
    ) -> io::Result<()> {
        put(edit(&mut self.moof, b"mfhd")?, 12, seq)?;
        // Relative trun offsets remain valid because the moof/mdat pair stays contiguous.
        if self.absolute {
            let tfhd = edit(edit(&mut self.moof, b"traf")?, b"tfhd")?;
            tfhd[16..24].copy_from_slice(&out.stream_position()?.to_be_bytes());
        }
        out.write_all(&self.moof)?;
        out.write_all(&self.head)?;
        let mut remaining = (self.size - 8) as usize;
        let mut block = [0; 64 * 1024];
        while remaining > 0 {
            check(cancelled)?;
            let take = remaining.min(block.len());
            input.read_exact(&mut block[..take])?;
            out.write_all(&block[..take])?;
            remaining -= take;
        }
        Ok(())
    }
}

/// Write to a fresh staging path. The caller owns cleanup and final publication.
pub fn combine(
    video: &Path,
    audio: &Path,
    output: &Path,
    cancelled: &AtomicBool,
) -> io::Result<()> {
    check(cancelled)?;
    let mut video = File::open(video)?;
    let mut audio = File::open(audio)?;
    let ftyp = metadata(&mut video, b"ftyp", cancelled)?.ok_or_else(invalid)?;
    metadata(&mut audio, b"ftyp", cancelled)?.ok_or_else(invalid)?;
    let vm = metadata(&mut video, b"moov", cancelled)?.ok_or_else(invalid)?;
    let am = metadata(&mut audio, b"moov", cancelled)?.ok_or_else(invalid)?;
    let mut header = child(&vm, b"mvhd")?.to_vec();
    let movie_scale = scale(&header)?;
    let mut v = Track::new(video, &vm, 1, movie_scale)?;
    let mut a = Track::new(audio, &am, 2, movie_scale)?;
    let mut vf = v.fragment(cancelled)?;
    let mut af = a.fragment(cancelled)?;
    if vf.is_none() || af.is_none() {
        return Err(invalid());
    }

    let next_id = 104 + 12 * version(&header)?;
    put(&mut header, next_id, 3)?;
    let duration_at = 24 + 8 * version(&header)?;
    put_time(&mut header, duration_at, v.duration.max(a.duration))?;
    let mvex_size = 8 + v.trex.len() + a.trex.len();
    let moov_size = 8 + header.len() + v.trak.len() + a.trak.len() + mvex_size;
    let mut out = File::create_new(output)?;
    out.write_all(&ftyp)?;
    out.write_all(&(moov_size as u32).to_be_bytes())?;
    out.write_all(b"moov")?;
    out.write_all(&header)?;
    out.write_all(&v.trak)?;
    out.write_all(&a.trak)?;
    out.write_all(&(mvex_size as u32).to_be_bytes())?;
    out.write_all(b"mvex")?;
    out.write_all(&v.trex)?;
    out.write_all(&a.trex)?;

    // Compare exact decode times, even if the two tracks have different segment lengths.
    let mut seq = 0_u32;
    loop {
        check(cancelled)?;
        let take_video = match (&vf, &af) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(x), Some(y)) => {
                u128::from(x.start) * u128::from(a.scale)
                    <= u128::from(y.start) * u128::from(v.scale)
            }
        };
        let (track, next) = if take_video {
            (&mut v, &mut vf)
        } else {
            (&mut a, &mut af)
        };
        seq = seq.checked_add(1).ok_or_else(invalid)?;
        next.take()
            .ok_or_else(invalid)?
            .write(&mut track.file, &mut out, seq, cancelled)?;
        *next = track.fragment(cancelled)?;
    }
    out.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn atom(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let len = (8 + data.len()) as u32;
        [&len.to_be_bytes()[..], tag, data].concat()
    }

    fn fields(tag: &[u8; 4], values: &[u32]) -> Vec<u8> {
        let data = values
            .iter()
            .flat_map(|x| x.to_be_bytes())
            .collect::<Vec<_>>();
        atom(tag, &data)
    }

    // Minimal sample tables with one byte per fragment. No external files or codecs.
    fn stream(video: bool) -> Vec<u8> {
        let (kind, codec, scale, step) = if video {
            (b"vide", b"avc1", 1000, 500)
        } else {
            (b"soun", b"mp4a", 48000, 12000)
        };
        let mut mvhd = fields(b"mvhd", &[0; 25]);
        put(&mut mvhd, 20, scale).unwrap();
        let trex = fields(b"trex", &[0, 7, 1, step, 1, 0]);
        let tkhd = fields(b"tkhd", &[0, 0, 0, 7, 0, step * 2]);
        let mdhd = fields(b"mdhd", &[0, 0, 0, scale]);
        let hdlr = fields(b"hdlr", &[0, 0, u32::from_be_bytes(*kind)]);
        let dref = fields(b"dref", &[0, 1, 12, u32::from_be_bytes(*b"url "), 1]);
        let stsd = fields(b"stsd", &[0, 1, 16, u32::from_be_bytes(*codec), 0, 1]);
        let stbl = atom(b"stbl", &[stsd, fields(b"stsz", &[0; 3])].concat());
        let minf = atom(b"minf", &[atom(b"dinf", &dref), stbl].concat());
        let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
        let trak = atom(b"trak", &[tkhd, mdia].concat());
        let moov = atom(b"moov", &[mvhd, atom(b"mvex", &trex), trak].concat());
        let mut file = [atom(b"ftyp", b"iso6"), moov].concat();
        for n in 0..2 {
            let tfhd = fields(b"tfhd", &[0x20000, 7]);
            let trun = fields(b"trun", &[1, 1, 76]);
            let traf = atom(b"traf", &[tfhd, trun].concat());
            file.extend(atom(b"moof", &[fields(b"mfhd", &[0, 1]), traf].concat()));
            file.extend(atom(b"mdat", &[kind[0] + n]));
        }
        file
    }

    #[test]
    fn interleaves_by_time_and_renumbers_tracks_and_fragments() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let v = dir.path().join("v");
        let a = dir.path().join("a");
        let out = dir.path().join("out");
        fs::write(&v, stream(true))?;
        fs::write(&a, stream(false))?;
        let stop = AtomicBool::new(false);
        combine(&v, &a, &out, &stop)?;
        assert!(combine(&v, &a, &out, &stop).is_err());
        let mut file = File::open(&out)?;
        metadata(&mut file, b"ftyp", &stop)?;
        let moov = metadata(&mut file, b"moov", &stop)?.unwrap();
        assert_eq!(word(child(&moov, b"mvhd")?, 24)?, 1000);
        for (n, (id, sample)) in [(1, b'v'), (2, b's'), (2, b't'), (1, b'w')]
            .into_iter()
            .enumerate()
        {
            let moof = metadata(&mut file, b"moof", &stop)?.unwrap();
            assert_eq!(word(child(&moof, b"mfhd")?, 12)?, n as u32 + 1);
            assert_eq!(word(child(child(&moof, b"traf")?, b"tfhd")?, 12)?, id);
            assert_eq!(
                metadata(&mut file, b"mdat", &stop)?.unwrap(),
                atom(b"mdat", &[sample])
            );
        }
        Ok(())
    }

    #[test]
    fn preserves_modern_video_sample_entries() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let video = dir.path().join("video");
        let audio = dir.path().join("audio");
        fs::write(&audio, stream(false))?;
        for tag in [b"av01", b"vp09", b"encv"] {
            let mut data = stream(true);
            let at = data.windows(4).position(|w| w == b"avc1").unwrap();
            data[at..at + 4].copy_from_slice(tag);
            fs::write(&video, data)?;
            let output = dir.path().join(std::str::from_utf8(tag).unwrap());
            let result = combine(&video, &audio, &output, &AtomicBool::new(false));
            if tag == b"encv" {
                assert!(result.is_err());
                assert!(!output.exists());
            } else {
                result?;
                assert!(fs::read(&output)?.windows(4).any(|w| w == tag));
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_truncation_encryption_and_duplicate_boxes() {
        let header = fields(b"tfhd", &[0, 1]);
        let duplicate = atom(b"traf", &[header.clone(), header.clone()].concat());
        assert!(child(&duplicate, b"tfhd").is_err());
        let protected = atom(b"traf", &[header, atom(b"senc", &[])].concat());
        assert!(child(&protected, b"tfhd").is_err());
        assert!(child(&duplicate[..15], b"tfhd").is_err());
    }

    #[test]
    fn cancellation_precedes_file_access() {
        let path = Path::new("");
        let error = combine(path, path, path, &AtomicBool::new(true)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }
}
