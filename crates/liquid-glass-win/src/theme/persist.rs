//! Backward-compatible theme INI codec, PID-scoped atomic file writer, surgical INI group
//! patcher, and debounced `AppearanceSave` state machine.

use super::Theme;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const QUIET_DEBOUNCE: Duration = Duration::from_millis(170);

/// Key naming convention used when serializing [`Theme`] keys to `settings.ini`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IniKeyStyle {
    /// Standard keys (`bg_opacity`, `bg_blur`, `live_refraction`, space-separated `custom`).
    #[default]
    Standard,
    /// Nyades Pulse backward-compatible keys (`background_opacity`, `background_blur`,
    /// `live_refraction`, comma-separated `custom` + `0`/`1` booleans).
    PulseCompat,
}

/// Returns true if `key` is a theme/appearance INI key in either standard or Pulse-compatible style.
pub fn is_appearance_key(key: &str) -> bool {
    matches!(
        key.trim(),
        "theme"
            | "custom"
            | "custom_ext"
            | "hue_shift"
            | "bg_opacity"
            | "background_opacity"
            | "bg_blur"
            | "background_blur"
            | "glass_refraction"
            | "glass_dispersion"
            | "glass_depth"
            | "live_refraction"
            | "live_desktop_refraction"
            | "reduce_motion"
            | "reduce_transparency"
    )
}

/// Attempts to parse a single `key=value` INI pair into `theme`. Returns `true` if recognized.
///
/// Accepts both space-separated (`08080A 18181C ...`) and comma-separated (`08080A,18181C,...`)
/// hex color lists, and both `true`/`false` and `1`/`0` booleans.
pub fn parse_ini_key(theme: &mut Theme, key: &str, val: &str) -> bool {
    let v = val.trim();
    match key.trim() {
        "theme" => {
            if let Some(i) = v.parse::<u8>().ok().filter(|&n| n <= 6) {
                theme.index = i;
            }
        }
        "custom" => {
            if let Some(colors) = parse_four_hex(v) {
                theme.custom = colors;
            }
        }
        "custom_ext" => {
            let tokens: Vec<&str> = v
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|t| !t.is_empty())
                .collect();
            if tokens.len() >= 4
                && let (Some(a), Some(b), Some(c), Some(d)) = (
                    parse_hex6(tokens[0]),
                    parse_hex6(tokens[1]),
                    parse_hex6(tokens[2]),
                    parse_hex6(tokens[3]),
                )
            {
                theme.custom_ext = [a, b, c, d];
                if let Some(m) = tokens.get(4).and_then(|t| t.parse::<u8>().ok()) {
                    theme.custom_ext_mask = m & 0x0f;
                }
            }
        }
        "hue_shift" => {
            if let Ok(d) = v.parse::<i16>() {
                theme.hue_shift = d.clamp(-180, 180);
            }
        }
        "bg_opacity" | "background_opacity" => {
            if let Ok(n) = v.parse::<u8>() {
                theme.background_opacity = n.min(100);
            }
        }
        "bg_blur" | "background_blur" => {
            if let Ok(n) = v.parse::<u8>() {
                theme.background_blur = n.min(100);
            }
        }
        "glass_refraction" => {
            if let Ok(n) = v.parse::<u8>() {
                theme.glass_refraction = n.min(100);
            }
        }
        "glass_dispersion" => {
            if let Ok(n) = v.parse::<u8>() {
                theme.glass_dispersion = n.min(100);
            }
        }
        "glass_depth" => {
            if let Ok(n) = v.parse::<u8>() {
                theme.glass_depth = n.min(100);
            }
        }
        "live_refraction" | "live_desktop_refraction" => {
            theme.live_desktop_refraction = parse_bool(v);
        }
        "reduce_motion" => {
            theme.reduce_motion = parse_bool(v);
        }
        "reduce_transparency" => {
            theme.reduce_transparency = parse_bool(v);
        }
        _ => return false,
    }
    true
}

/// Serializes all [`Theme`] keys as `key=value` lines in the requested [`IniKeyStyle`].
pub fn encode_ini_lines(theme: &Theme, style: IniKeyStyle) -> Vec<String> {
    let [a, b, c, d] = theme.custom;
    let [e0, e1, e2, e3] = theme.custom_ext;
    match style {
        IniKeyStyle::Standard => vec![
            format!("theme={}", theme.index),
            format!("custom={a:06X} {b:06X} {c:06X} {d:06X}"),
            format!(
                "custom_ext={e0:06X} {e1:06X} {e2:06X} {e3:06X} {}",
                theme.custom_ext_mask & 0x0f
            ),
            format!("hue_shift={}", theme.hue_shift),
            format!("bg_opacity={}", theme.background_opacity),
            format!("bg_blur={}", theme.background_blur),
            format!("glass_refraction={}", theme.glass_refraction),
            format!("glass_dispersion={}", theme.glass_dispersion),
            format!("glass_depth={}", theme.glass_depth),
            format!("live_refraction={}", theme.live_desktop_refraction),
            format!("reduce_motion={}", theme.reduce_motion),
            format!("reduce_transparency={}", theme.reduce_transparency),
        ],
        IniKeyStyle::PulseCompat => vec![
            format!("theme={}", theme.index),
            format!("custom={a:06x},{b:06x},{c:06x},{d:06x}"),
            format!(
                "custom_ext={e0:06x},{e1:06x},{e2:06x},{e3:06x},{}",
                theme.custom_ext_mask & 0x0f
            ),
            format!("hue_shift={}", theme.hue_shift),
            format!("background_opacity={}", theme.background_opacity),
            format!("background_blur={}", theme.background_blur),
            format!("glass_refraction={}", theme.glass_refraction),
            format!("glass_dispersion={}", theme.glass_dispersion),
            format!("glass_depth={}", theme.glass_depth),
            format!(
                "live_refraction={}",
                u8::from(theme.live_desktop_refraction)
            ),
            format!("reduce_motion={}", u8::from(theme.reduce_motion)),
            format!(
                "reduce_transparency={}",
                u8::from(theme.reduce_transparency)
            ),
        ],
    }
}

/// Atomically writes `bytes` to `path` via a PID-scoped `.tmp` file + `sync_all()` +
/// 3× Windows Defender / antivirus lock retry on `fs::rename`.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let pid = std::process::id();
    let tmp = path.with_file_name(format!("{file_name}.{pid}.tmp"));
    let write_res = (|| -> io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let mut last_err = None;
    for attempt in 0..3 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(12));
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
}

/// Surgically replaces only INI lines matching `is_key` in `path`, preserving UTF-8 BOM,
/// CRLF/LF newlines, comments, unknown keys, and refusing NUL-corrupted files.
///
/// Returns `Ok(true)` if disk contents changed, `Ok(false)` if identical.
pub fn atomic_patch_ini<F>(path: &Path, new_lines: &[String], mut is_key: F) -> io::Result<bool>
where
    F: FnMut(&str) -> bool,
{
    let original = match fs::read_to_string(path) {
        Ok(raw) if raw.contains('\0') => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "existing INI contains NUL bytes",
            ));
        }
        Ok(raw) => Some(raw),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };

    let raw = original.as_deref().unwrap_or_default();
    let body = raw.trim_start_matches('\u{feff}');
    let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let mut next = String::with_capacity(raw.len() + 256);
    next.push_str(&raw[..raw.len() - body.len()]);
    for row in new_lines {
        next.push_str(row);
        next.push_str(newline);
    }
    for row in body.split_inclusive('\n') {
        let keep = row
            .split_once('=')
            .is_none_or(|(key, _)| !is_key(key.trim()));
        if keep {
            next.push_str(row);
        }
    }
    if original.as_deref() == Some(next.as_str()) {
        return Ok(false);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings.ini");
    let tmp = path.with_file_name(format!("{file_name}.patch-{}.tmp", std::process::id()));
    let commit = (|| -> io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(next.as_bytes())?;
        f.sync_all()?;
        drop(f);
        // Optimistic concurrency check against external edits during write
        let current = match fs::read_to_string(path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if current != original {
            return Err(io::Error::new(
                ErrorKind::ResourceBusy,
                "settings changed concurrently while saving",
            ));
        }
        let mut last_err = None;
        for attempt in 0..3 {
            match fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(12));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
    })();
    if let Err(e) = commit {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(true)
}

/// Debounced appearance save state machine (promoted from Nyades Pulse).
///
/// Avoids disk writes on every slider drag frame while flushing immediately on release,
/// keyboard commit, or overlay close.
#[derive(Clone, Copy, Debug)]
pub struct AppearanceSave {
    last_saved: Theme,
    observed: Theme,
    deadline: Option<Instant>,
    retry_on_release: bool,
}

impl AppearanceSave {
    /// Initializes the debouncer with the currently persisted `theme`.
    pub fn new(theme: Theme) -> Self {
        Self {
            last_saved: theme,
            observed: theme,
            deadline: None,
            retry_on_release: false,
        }
    }

    /// Time remaining until the pending debounced save is due (`Duration::MAX` if clean).
    pub fn remaining(&self, now: Instant) -> Duration {
        self.deadline
            .map_or(Duration::MAX, |t| t.saturating_duration_since(now))
    }

    /// Marks `theme` as already saved externally (e.g. after a full settings save).
    pub fn mark_saved(&mut self, theme: Theme) {
        self.last_saved = theme;
        self.observed = theme;
        self.deadline = None;
        self.retry_on_release = false;
    }

    /// Advances the debouncer. `held` is true while the user is actively dragging a slider/picker.
    /// Calls `save(theme)` only when the debounce window expires or the pointer is released.
    pub fn tick<E, F>(&mut self, theme: Theme, held: bool, now: Instant, save: F) -> Result<bool, E>
    where
        F: FnOnce(Theme) -> Result<bool, E>,
    {
        if self.observed != theme {
            self.observed = theme;
            self.retry_on_release = false;
            self.deadline = (theme != self.last_saved).then_some(now + QUIET_DEBOUNCE);
        }
        if let Some(deadline) = self.deadline {
            if held && now < deadline {
                return Ok(false);
            }
        } else if held || !self.retry_on_release {
            return Ok(false);
        }
        self.deadline = None;
        self.retry_on_release = held;
        let written = save(theme)?;
        self.retry_on_release = false;
        self.last_saved = theme;
        Ok(written)
    }
}

fn parse_bool(v: &str) -> bool {
    v.eq_ignore_ascii_case("true") || v == "1"
}

fn parse_hex6(token: &str) -> Option<u32> {
    let t = token.trim().trim_start_matches('#');
    if t.len() != 6 {
        return None;
    }
    u32::from_str_radix(t, 16).ok()
}

fn parse_four_hex(v: &str) -> Option<[u32; 4]> {
    let mut parts = v
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty());
    let a = parse_hex6(parts.next()?)?;
    let b = parse_hex6(parts.next()?)?;
    let c = parse_hex6(parts.next()?)?;
    let d = parse_hex6(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c, d])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_round_trips_both_standard_and_pulse_compat_styles() {
        let original = Theme {
            index: 6,
            hue_shift: -42,
            background_opacity: 14,
            background_blur: 77,
            glass_refraction: 85,
            glass_dispersion: 64,
            glass_depth: 59,
            live_desktop_refraction: false,
            reduce_motion: true,
            reduce_transparency: true,
            custom: [0x10_1214, 0x20_2226, 0xf2_f4f8, 0x73_caff],
            custom_ext: [0x14_161a, 0x26_2a32, 0x55_88ff, 0xff_aa66],
            custom_ext_mask: 0b1011,
        };
        for style in [IniKeyStyle::Standard, IniKeyStyle::PulseCompat] {
            let lines = encode_ini_lines(&original, style);
            let mut parsed = Theme::default();
            for line in &lines {
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                assert!(parse_ini_key(&mut parsed, k, v));
            }
            assert_eq!(parsed, original);
        }
    }

    #[test]
    fn surgical_ini_patch_preserves_bom_crlf_comments_and_other_keys() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "lgw-patch-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir_all(&dir)?;
        let path = dir.join("settings.ini");
        let tail = "# user comment\r\nwatch_live_hr=1\r\nunknown=kept";
        fs::write(&path, format!("\u{feff}theme=0\r\n{tail}"))?;

        let mut t = Theme::default();
        t.apply_preset(2);
        let lines = encode_ini_lines(&t, IniKeyStyle::PulseCompat);
        assert!(atomic_patch_ini(&path, &lines, is_appearance_key)?);
        assert!(!atomic_patch_ini(&path, &lines, is_appearance_key)?);

        let saved = fs::read_to_string(&path)?;
        assert!(saved.starts_with('\u{feff}'));
        assert!(saved.contains("theme=2\r\n"));
        assert!(saved.contains(tail));

        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
        Ok(())
    }

    #[test]
    fn appearance_save_debounces_drag_and_flushes_on_release() {
        let start = Instant::now();
        let initial = Theme::default();
        let mut saver = AppearanceSave::new(initial);
        let mut edited = initial;
        edited.background_blur = 42;
        let mut writes = 0usize;

        let res = saver.tick(edited, true, start, |_| -> Result<bool, ()> {
            writes += 1;
            Ok(true)
        });
        assert_eq!(res, Ok(false));
        assert_eq!(writes, 0);

        let res2 = saver.tick(
            edited,
            false,
            start + Duration::from_millis(10),
            |_| -> Result<bool, ()> {
                writes += 1;
                Ok(true)
            },
        );
        assert_eq!(res2, Ok(true));
        assert_eq!(writes, 1);
    }
}
