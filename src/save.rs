
use crate::api::{Api, Track, STOPPED};
use crate::config::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub fn file_name_max(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    if out.chars().count() > max {
        out = out.chars().take(max).collect();
    }
    let out = out.trim_end_matches(['.', ' ']).trim_start().to_string();
    if out.is_empty() {
        return "_".into();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{out}")
    } else {
        out
    }
}

pub fn audio_ext(b: &[u8]) -> &'static str {
    match b {
        [b'I', b'D', b'3', ..] => "mp3",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [0xFF, x, ..] if x & 0xF6 == 0xF0 => "aac",
        _ => "mp3",
    }
}

pub fn track_file_stem(t: &Track) -> String {
    file_name_max(&format!("{} — {}", t.artists, t.title), 120)
}

pub fn saved_already(dir: &std::path::Path, t: &Track) -> bool {
    let stem = track_file_stem(t);
    ["mp3", "m4a", "aac", "flac"]
        .iter()
        .any(|e| std::fs::metadata(dir.join(format!("{stem}.{e}"))).is_ok_and(|m| m.is_file() && m.len() > 0))
}

struct DownloadStaging(std::path::PathBuf);

impl DownloadStaging {
    fn new(dir: &std::path::Path) -> Result<Self, String> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|error| error.to_string())?;
        let path = dir.join(format!(".yamusic-{:032x}.part", u128::from_ne_bytes(nonce)));
        std::fs::create_dir(&path).map_err(|error| error.to_string())?;
        Ok(Self(path))
    }

    fn audio(&self) -> std::path::PathBuf {
        self.0.join("audio")
    }

    fn tagged(&self) -> std::path::PathBuf {
        self.0.join("tagged")
    }
}

impl Drop for DownloadStaging {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.audio());
        let _ = std::fs::remove_file(self.tagged());
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub fn save_track(api: &Api, dir: &std::path::Path, t: &Track, flac: bool, stop: &AtomicBool) -> Result<std::path::PathBuf, String> {
    let check_stop = || {
        if stop.load(Ordering::Relaxed) { Err(STOPPED.to_owned()) } else { Ok(()) }
    };
    check_stop()?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stem = track_file_stem(t);
    let staging = DownloadStaging::new(dir)?;
    let part = staging.audio();
    let mut last = String::new();
    for attempt in 0..3 {
        check_stop()?;
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2 * attempt));
            check_stop()?;
        }
        let url = || {
            if flac {
                match api.flac_url(&t.id) {
                    Ok(Some(u)) => return Ok(u),
                    Ok(None) => {}
                    Err(e) => log(format!("flac {}: {e}", t.id)),
                }
            }
            api.mp3_url(&t.id, crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed)).map(|link| link.url)
        };
        match url().and_then(|u| api.download_to(&u, &part, stop)) {
            Ok(n) if n > 0 => {
                last.clear();
                break;
            }
            Ok(_) => last = "пустой файл".into(),
            Err(e) => last = e,
        }
    }
    if !last.is_empty() {
        return Err(last);
    }
    check_stop()?;
    let finish = || -> Result<std::path::PathBuf, String> {
        let mut head = [0u8; 16];
        {
            use std::io::Read as _;
            let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
            let n = f.read(&mut head).map_err(|e| e.to_string())?;
            if n < head.len() {
                return Err("файл слишком короткий".into());
            }
        }
        let ext = audio_ext(&head);
        let path = dir.join(format!("{stem}.{ext}"));
        let remux = flac && ext == "m4a";
        let title = if t.version.is_empty() { t.title.clone() } else { format!("{} ({})", t.title, t.version) };
        let cover = if ext == "mp3" || remux { t.cover_url(400).and_then(|u| api.fetch_cover(&u).ok()) } else { None };
        let tags = crate::tags::Tags { title: &title, artist: &t.artists, album: &t.album_title, year: t.year, track: t.position, cover: cover.as_deref() };
        if remux {
            let path = dir.join(format!("{stem}.flac"));
            let tmp = staging.tagged();
            match crate::flac::from_mp4(&part, &tmp, crate::tags::flac_blocks(&tags)) {
                Ok(()) => {
                    check_stop()?;
                    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
                    return Ok(path);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    log(format!("flac {}: {e}", t.id));
                }
            }
        }
        if ext == "mp3" {
            let tag = crate::tags::id3(&tags);
            let tagged = staging.tagged();
            {
                use std::io::{Read as _, Seek as _, Write as _};
                let mut src = std::fs::File::open(&part).map_err(|e| e.to_string())?;
                let mut probe = vec![0u8; 10];
                let _ = src.read(&mut probe);
                let skip = crate::tags::existing_id3_len(&probe) as u64;
                src.seek(std::io::SeekFrom::Start(skip)).map_err(|e| e.to_string())?;
                let mut out = std::fs::File::create(&tagged).map_err(|e| e.to_string())?;
                out.write_all(&tag).map_err(|e| e.to_string())?;
                std::io::copy(&mut src, &mut out).map_err(|e| e.to_string())?;
                out.sync_all().map_err(|e| e.to_string())?;
            }
            check_stop()?;
            std::fs::rename(&tagged, &path).map_err(|e| e.to_string())?;
        } else {
            check_stop()?;
            std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        }
        Ok(path)
    };
    finish()
}

#[cfg(test)]
#[test]
fn aborted_download_does_not_remove_another_jobs_audio() {
    let fixture = DownloadStaging::new(&std::env::temp_dir()).unwrap();
    let first = DownloadStaging::new(&fixture.0).unwrap();
    let second = DownloadStaging::new(&fixture.0).unwrap();
    std::fs::write(first.audio(), b"first download").unwrap();
    std::fs::write(first.tagged(), b"partial tagging output").unwrap();
    std::fs::write(second.audio(), b"second download").unwrap();

    let aborted = first.0.clone();
    drop(first);

    assert!(!aborted.exists());
    assert_eq!(std::fs::read(second.audio()).unwrap(), b"second download");
}
