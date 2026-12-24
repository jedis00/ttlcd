//! Checks that an MP4 file matches the video formats TT's own app ships for these faces:
//! H.264 Main or High profile, 720x720 or 1920x1920, 4:2:0 8-bit, at most 30 frames per
//! second. The level field is not checked: size and frame rate are checked directly. An audio
//! track is optional; when present it must be AAC.

/// One parsed box: its type and the bytes after its header.
struct Atom<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as u32)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8).map(|s| u64::from_be_bytes(s.try_into().unwrap()))
}

/// The boxes laid end to end in `b`.
fn atoms(b: &[u8]) -> Result<Vec<Atom<'_>>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= b.len() {
        let size32 = be32(b, at).unwrap() as u64;
        let kind: [u8; 4] = b[at + 4..at + 8].try_into().unwrap();
        let (header, size) = match size32 {
            0 => (8u64, (b.len() - at) as u64),
            1 => (16u64, be64(b, at + 8).ok_or("truncated box header")?),
            n => (8u64, n),
        };
        if size < header || at as u64 + size > b.len() as u64 {
            return Err(format!("box {} has a bad size", String::from_utf8_lossy(&kind)));
        }
        out.push(Atom { kind, body: &b[at + header as usize..at + size as usize] });
        at += size as usize;
    }
    Ok(out)
}

fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>, String> {
    Ok(atoms(b)?.into_iter().find(|a| &a.kind == kind).map(|a| a.body))
}

fn need<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Result<&'a [u8], String> {
    let mut cur = b;
    for k in path {
        cur = child(cur, k)?.ok_or_else(|| format!("missing {} box", String::from_utf8_lossy(*k)))?;
    }
    Ok(cur)
}

/// Exp-Golomb bit reader over an SPS with emulation prevention bytes removed.
struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    fn new(nal: &[u8]) -> Self {
        let mut data = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &x in nal {
            if zeros >= 2 && x == 3 {
                zeros = 0;
                continue;
            }
            zeros = if x == 0 { zeros + 1 } else { 0 };
            data.push(x);
        }
        Bits { data, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let v = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(v as u32)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0u32, |acc, _| Some(acc << 1 | self.bit()?))
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

/// Chroma format and bit depths from an SPS NAL unit.
fn sps_format(nal: &[u8]) -> Option<(u32, u32, u32)> {
    let mut r = Bits::new(nal);
    r.bits(8)?;
    let profile = r.bits(8)?;
    r.bits(16)?;
    r.ue()?;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        let chroma = r.ue()?;
        if chroma == 3 {
            r.bit()?;
        }
        let luma = r.ue()? + 8;
        let chroma_depth = r.ue()? + 8;
        Some((chroma, luma, chroma_depth))
    } else {
        Some((1, 8, 8))
    }
}

struct Track<'a> {
    handler: [u8; 4],
    timescale: u32,
    stbl: &'a [u8],
}

fn track(trak: &[u8]) -> Result<Track<'_>, String> {
    let mdia = need(trak, &[b"mdia"])?;
    let hdlr = need(mdia, &[b"hdlr"])?;
    let handler: [u8; 4] = hdlr.get(8..12).ok_or("short hdlr box")?.try_into().unwrap();
    let mdhd = need(mdia, &[b"mdhd"])?;
    let timescale = match mdhd.first() {
        Some(1) => be32(mdhd, 20),
        _ => be32(mdhd, 12),
    }
    .ok_or("short mdhd box")?;
    let stbl = need(mdia, &[b"minf", b"stbl"])?;
    Ok(Track { handler, timescale, stbl })
}

/// The first sample entry of a track: its format code and the bytes after its header.
fn sample_entry(stbl: &[u8]) -> Result<([u8; 4], &[u8]), String> {
    let stsd = need(stbl, &[b"stsd"])?;
    let entries = atoms(stsd.get(8..).ok_or("short stsd box")?)?;
    let e = entries.into_iter().next().ok_or("empty stsd box")?;
    Ok((e.kind, e.body))
}

/// Average frames per second over the whole track.
fn average_fps(stbl: &[u8], timescale: u32) -> Result<f64, String> {
    let stts = need(stbl, &[b"stts"])?;
    let n = be32(stts, 4).ok_or("short stts box")? as usize;
    let (mut frames, mut ticks) = (0u64, 0u64);
    for i in 0..n {
        let count = be32(stts, 8 + i * 8).ok_or("short stts box")? as u64;
        let delta = be32(stts, 8 + i * 8 + 4).ok_or("short stts box")? as u64;
        frames += count;
        ticks += count * delta;
    }
    if frames == 0 || ticks == 0 || timescale == 0 {
        return Err("bad frame timing".into());
    }
    Ok(frames as f64 * timescale as f64 / ticks as f64)
}

/// Every way the file differs from the supported format; empty when it matches.
pub fn check(data: &[u8]) -> Vec<String> {
    match check_inner(data) {
        Ok(problems) => problems,
        Err(e) => vec![e],
    }
}

/// Object type of the first decoder configuration in an esds box (0x40 is AAC).
fn esds_object_type(esds: &[u8]) -> Option<u8> {
    let mut at = 4;
    let descriptor = |at: &mut usize| -> Option<u8> {
        let tag = *esds.get(*at)?;
        *at += 1;
        for _ in 0..4 {
            let b = *esds.get(*at)?;
            *at += 1;
            if b & 0x80 == 0 {
                break;
            }
        }
        Some(tag)
    };
    if descriptor(&mut at)? != 3 {
        return None;
    }
    let flags = *esds.get(at + 2)?;
    at += 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + *esds.get(at)? as usize;
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    if descriptor(&mut at)? != 4 {
        return None;
    }
    esds.get(at).copied()
}

fn check_inner(data: &[u8]) -> Result<Vec<String>, String> {
    if data.get(4..8) != Some(b"ftyp") {
        return Err("not an MP4 file".into());
    }
    let top = atoms(data)?;
    let brand = top[0].body.get(0..4).unwrap_or(b"????");
    if brand == b"qt  " {
        return Err("QuickTime .mov file (needs MP4)".into());
    }
    let moov = top.iter().find(|a| &a.kind == b"moov").ok_or("missing moov box")?.body;
    let mut problems = Vec::new();
    let mut video = 0;
    for a in atoms(moov)?.into_iter().filter(|a| &a.kind == b"trak") {
        let t = track(a.body)?;
        match &t.handler {
            b"vide" => {
                video += 1;
                let (fmt, entry) = sample_entry(t.stbl)?;
                if &fmt != b"avc1" {
                    problems.push(format!("video codec {} (needs H.264 avc1)", String::from_utf8_lossy(&fmt)));
                    continue;
                }
                let (w, h) = (be16(entry, 24).unwrap_or(0), be16(entry, 26).unwrap_or(0));
                if (w, h) != (720, 720) && (w, h) != (1920, 1920) {
                    problems.push(format!("size {w}x{h} (needs 720x720 or 1920x1920)"));
                }
                let avcc = child(entry.get(78..).ok_or("short avc1 entry")?, b"avcC")?.ok_or("missing avcC box")?;
                let profile = *avcc.get(1).ok_or("short avcC box")?;
                if profile != 77 && profile != 100 {
                    problems.push(format!("H.264 profile {profile} (needs Main 77 or High 100)"));
                }
                let sps_len = be16(avcc, 6).ok_or("short avcC box")? as usize;
                let sps = avcc.get(8..8 + sps_len).ok_or("short avcC box")?;
                match sps_format(sps) {
                    Some((1, 8, 8)) => {}
                    Some((c, l, _)) => problems.push(format!(
                        "pixel format chroma {} {}-bit (needs 4:2:0 8-bit, yuv420p)",
                        ["4:0:0", "4:2:0", "4:2:2", "4:4:4"].get(c as usize).unwrap_or(&"?"),
                        l
                    )),
                    None => problems.push("unreadable H.264 parameters".into()),
                }
                let fps = average_fps(t.stbl, t.timescale)?;
                if fps > 30.05 {
                    problems.push(format!("{fps:.2} frames per second (needs 30 or lower)"));
                }
            }
            b"soun" => {
                let (fmt, entry) = sample_entry(t.stbl)?;
                let aac = &fmt == b"mp4a"
                    && entry
                        .get(28..)
                        .and_then(|b| child(b, b"esds").ok().flatten())
                        .and_then(esds_object_type)
                        == Some(0x40);
                if !aac {
                    problems.push(format!("audio codec {} is not AAC (needs AAC or no audio)", String::from_utf8_lossy(&fmt)));
                }
            }
            _ => {}
        }
    }
    if video != 1 {
        problems.push(format!("{video} video tracks (needs exactly 1)"));
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_high_profile_420_sps() {
        // SPS of the face's own 720x720 High@3.1 boot video
        let sps = [
            0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0xb4, 0x16, 0xec, 0x04, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00,
            0x00, 0x0f, 0x03, 0xc6, 0x0c, 0x65, 0x80,
        ];
        assert_eq!(super::sps_format(&sps), Some((1, 8, 8)));
    }

    #[test]
    fn rejects_non_mp4() {
        assert!(!super::check(b"not a video file at all").is_empty());
    }
}
