//! Splits one unfolded-cube video into the four face videos with ffmpeg.
//!
//! The source is a 2160x1440 canvas of 720x720 tiles laid out as seen from the front of the PC,
//! every tile upright, with Top's bottom edge touching Front:
//!
//! ```text
//!            [ TOP   ]
//! [ LEFT  ]  [ FRONT ]  [ RIGHT ]
//! ```
//!
//! A source of another size is scaled to 2160x1440. Each tile is written as front.mp4,
//! right.mp4, top.mp4 and left.mp4 in the face video format (H.264 High, 720x720, yuv420p,
//! at most 30 frames per second, no audio), ready for `ttlcd logo` or `ttlcd standby`.

use std::path::Path;
use std::process::Command;

pub const CANVAS_W: u32 = 2160;
pub const CANVAS_H: u32 = 1440;
const TILE: u32 = 720;

/// Face name and the tile's top-left corner on the canvas.
pub const TILES: [(&str, u32, u32); 4] = [("front", TILE, TILE), ("right", 2 * TILE, TILE), ("top", TILE, 0), ("left", 0, TILE)];

pub fn filter() -> String {
    let mut f = format!("[0:v]scale={CANVAS_W}:{CANVAS_H}:flags=lanczos,setsar=1,format=yuv420p,split=4[s0][s1][s2][s3]");
    for (i, (name, x, y)) in TILES.iter().enumerate() {
        f += &format!(";[s{i}]crop={TILE}:{TILE}:{x}:{y}[{name}]");
    }
    f
}

fn source_size(input: &Path) -> Option<(u32, u32)> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0"])
        .arg(input)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut it = text.trim().split(',').map(|v| v.trim().parse::<u32>());
    match (it.next(), it.next()) {
        (Some(Ok(w)), Some(Ok(h))) => Some((w, h)),
        _ => None,
    }
}

pub fn split(input: &Path, outdir: &Path, say: &dyn Fn(&str)) -> Result<(), String> {
    let (w, h) = source_size(input).ok_or_else(|| format!("{}: ffprobe could not read the video size (is ffmpeg installed?)", input.display()))?;
    if w * 2 != h * 3 {
        say(&format!("source is {w}x{h}, not 3:2; it is stretched to {CANVAS_W}x{CANVAS_H}"));
    } else if w != CANVAS_W {
        say(&format!("source is {w}x{h}; scaled to {CANVAS_W}x{CANVAS_H}"));
    }
    std::fs::create_dir_all(outdir).map_err(|e| format!("{}: {e}", outdir.display()))?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]).arg(input).args(["-filter_complex", &filter()]);
    for (name, _, _) in TILES {
        cmd.args(["-map", &format!("[{name}]"), "-c:v", "libx264", "-profile:v", "high", "-pix_fmt", "yuv420p", "-fpsmax", "30", "-an", "-movflags", "+faststart"]);
        cmd.arg(outdir.join(format!("{name}.mp4")));
    }
    say("encoding the four faces");
    let status = cmd.status().map_err(|e| format!("ffmpeg: {e} (is ffmpeg installed?)"))?;
    if !status.success() {
        return Err(format!("ffmpeg failed ({status})"));
    }
    let mut bad = false;
    for (name, _, _) in TILES {
        let path = outdir.join(format!("{name}.mp4"));
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let errors = crate::mp4spec::check(&data);
        if errors.is_empty() {
            say(&format!("{}  {} KB", path.display(), data.len() / 1024));
        } else {
            say(&format!("{}: does not match the face format: {}", path.display(), errors.join("; ")));
            bad = true;
        }
    }
    if bad {
        return Err("some face videos do not match the face format".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_the_cross_layout() {
        let f = filter();
        assert!(f.contains("[s0]crop=720:720:720:720[front]"));
        assert!(f.contains("[s1]crop=720:720:1440:720[right]"));
        assert!(f.contains("[s2]crop=720:720:720:0[top]"));
        assert!(f.contains("[s3]crop=720:720:0:720[left]"));
    }
}
