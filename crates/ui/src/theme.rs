//! Palette and lock/greeter visual configuration.
//!
//! Colors come from `~/.config/conchy/theme.kdl` (the same base16 theme the
//! shell uses) so the lock and greeter screens always match the rest of the
//! desktop. Lock-specific options live in `~/.config/conchy/lock.kdl`:
//!
//! ```kdl
//! wallpaper "~/wallpapers/h_1.jpg"
//! blur 28      // logical px
//! dim 0.30     // 0..1 darkening on top of the blurred wallpaper
//! ```

use std::path::{Path, PathBuf};

use kdl::KdlDocument;

/// RGB color triplet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Parses a `#RRGGBB` or `RRGGBB` hex string (ignoring trailing alpha bytes if present).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('#');
        if s.len() < 6 {
            return None;
        }
        let p = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
        Some(Rgb(p(0)?, p(2)?, p(4)?))
    }

    /// Converts to a `tiny_skia::Color` with the given normalized opacity (`0.0..=1.0`).
    pub fn skia(self, alpha: f32) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(
            self.0,
            self.1,
            self.2,
            (alpha.clamp(0.0, 1.0) * 255.0) as u8,
        )
    }

    /// Linearly interpolates between `self` and `other` with `t` clamped to `0.0..=1.0`.
    pub fn lerp(self, o: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8;
        Rgb(m(self.0, o.0), m(self.1, o.1), m(self.2, o.2))
    }
}

/// Semantic color palette mapped from base16 `theme.kdl` (Nord fallback).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub base: Rgb,
    pub surface: Rgb,
    pub text: Rgb,
    pub subtext: Rgb,
    pub accent: Rgb,
    pub danger: Rgb,
    pub success: Rgb,
    pub warn: Rgb,
}

impl Default for Palette {
    /// Nord.
    fn default() -> Self {
        Self {
            base: Rgb(0, 0, 0),
            surface: Rgb(0x3b, 0x42, 0x52),
            text: Rgb(0xec, 0xef, 0xf4),
            subtext: Rgb(0xd8, 0xde, 0xe9),
            accent: Rgb(224, 189, 166),
            danger: Rgb(0xbf, 0x61, 0x6a),
            success: Rgb(0xa3, 0xbe, 0x8c),
            warn: Rgb(0xeb, 0xcb, 0x8b),
        }
    }
}

/// Returns the factory defaults directory (`$CONCHY_DEFAULTS_DIR` or `/usr/share/conchy/defaults`).
pub fn defaults_dir() -> PathBuf {
    std::env::var_os("CONCHY_DEFAULTS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/share/conchy/defaults"))
}

/// Returns the Conchy OS configuration directory (`$XDG_CONFIG_HOME/conchy` or `~/.config/conchy`).
pub fn conchy_config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_default()
        .join("conchy")
}

/// Expands a leading `~/` against `$HOME`.
pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

/// Returns the shared greeter per-user cache directory (`/var/lib/conchy-greet/users/<username>`).
pub fn greeter_user_dir(username: &str) -> Option<PathBuf> {
    if username.is_empty()
        || username == "."
        || username == ".."
        || username.contains('/')
        || username.contains('\0')
    {
        return None;
    }
    Some(PathBuf::from("/var/lib/conchy-greet/users").join(username))
}

/// Returns the user's last applied wallpaper recorded by `conchy-shell`
/// (`$XDG_STATE_HOME/conchy/wallpaper` or `~/.local/state/conchy/wallpaper`).
pub fn last_shell_wallpaper() -> Option<PathBuf> {
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    let raw = std::fs::read_to_string(state_home.join("conchy/wallpaper")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = expand_tilde(trimmed);
    path.is_file().then_some(path)
}

/// Loads `theme.kdl` from factory defaults (`/usr/share/conchy/defaults/theme.kdl`),
/// layered with the user file (`~/.config/conchy/theme.kdl`), falling back to Nord.
impl Palette {
    pub fn load() -> Self {
        Self::load_layered(
            &defaults_dir().join("theme.kdl"),
            &conchy_config_dir().join("theme.kdl"),
        )
    }

    /// Loads `theme.kdl` for `username` inside `conchy-greet`: factory defaults
    /// layered with `/var/lib/conchy-greet/users/<username>/theme.kdl` when present.
    pub fn load_for_greeter_user(username: &str) -> Self {
        let user_path = greeter_user_dir(username)
            .map(|d| d.join("theme.kdl"))
            .unwrap_or_default();
        Self::load_layered(&defaults_dir().join("theme.kdl"), &user_path)
    }

    /// Loads factory defaults first and applies user overrides on top.
    pub fn load_layered(defaults_path: &Path, user_path: &Path) -> Self {
        let mut pal = Self::default();
        if let Ok(src) = std::fs::read_to_string(defaults_path) {
            Self::parse_kdl(&src, &mut pal);
        }
        if let Ok(src) = std::fs::read_to_string(user_path) {
            Self::parse_kdl(&src, &mut pal);
        }
        pal
    }

    /// Loads `theme.kdl` from an explicit Conchy config directory, falling back to Nord.
    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_file(&dir.join("theme.kdl"))
    }

    /// Loads a palette from a specific `theme.kdl` path, falling back to Nord.
    pub fn load_from_file(path: &Path) -> Self {
        let mut pal = Self::default();
        let Ok(src) = std::fs::read_to_string(path) else {
            return pal;
        };
        Self::parse_kdl(&src, &mut pal);
        pal
    }

    fn parse_kdl(src: &str, pal: &mut Self) {
        let Ok(doc) = src.parse::<KdlDocument>() else {
            tracing::warn!("theme.kdl: parse error, using Nord");
            return;
        };
        let Some(b16) = doc.get("base16").and_then(|n| n.children()) else {
            return;
        };
        let get = |name: &str| {
            b16.get(name)
                .and_then(|n| n.get(0))
                .and_then(|e| e.value().as_string())
                .and_then(Rgb::parse)
        };
        if let Some(c) = get("base00") {
            pal.base = c;
        }
        if let Some(c) = get("base01") {
            pal.surface = c;
        }
        if let Some(c) = get("base06") {
            pal.text = c;
        }
        if let Some(c) = get("base04") {
            pal.subtext = c;
        }
        if let Some(c) = get("base0e") {
            pal.accent = c;
        }
        if let Some(c) = get("base08") {
            pal.danger = c;
        }
        if let Some(c) = get("base0b") {
            pal.success = c;
        }
        if let Some(c) = get("base0a") {
            pal.warn = c;
        }
    }
}

/// Lock/greeter background configuration loaded from `lock.kdl`.
#[derive(Clone, Debug, PartialEq)]
pub struct LockConfig {
    pub wallpaper: Option<PathBuf>,
    /// Blur radius in logical pixels.
    pub blur: f32,
    /// Dimming opacity (`0.0..=1.0`) applied over the blurred wallpaper.
    pub dim: f32,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self {
            wallpaper: None,
            blur: 28.0,
            dim: 0.16,
        }
    }
}

impl LockConfig {
    /// Loads `lock.kdl` from factory defaults (`/usr/share/conchy/defaults/lock.kdl`),
    /// layered with the user file (`~/.config/conchy/lock.kdl`). If the user's
    /// `lock.kdl` does not set `wallpaper`, falls back to the last wallpaper
    /// recorded by `conchy-shell` before using the factory default wallpaper.
    pub fn load() -> Self {
        let user_path = conchy_config_dir().join("lock.kdl");
        let user_sets_wallpaper = std::fs::read_to_string(&user_path)
            .ok()
            .and_then(|src| src.parse::<KdlDocument>().ok())
            .is_some_and(|doc| {
                doc.get("wallpaper")
                    .and_then(|n| n.get(0))
                    .and_then(|e| e.value().as_string())
                    .is_some()
            });
        let mut cfg = Self::load_layered(&defaults_dir().join("lock.kdl"), &user_path);
        if !user_sets_wallpaper {
            if let Some(wp) = last_shell_wallpaper() {
                cfg.wallpaper = Some(wp);
            }
        }
        cfg
    }

    /// Loads `lock.kdl` for `username` inside `conchy-greet`: factory defaults
    /// layered with `/var/lib/conchy-greet/users/<username>/lock.kdl` when present.
    pub fn load_for_greeter_user(username: &str) -> Self {
        let user_path = greeter_user_dir(username)
            .map(|d| d.join("lock.kdl"))
            .unwrap_or_default();
        Self::load_layered(&defaults_dir().join("lock.kdl"), &user_path)
    }

    /// Loads factory defaults first and applies user overrides on top.
    pub fn load_layered(defaults_path: &Path, user_path: &Path) -> Self {
        let mut cfg = Self::default();
        if let Ok(src) = std::fs::read_to_string(defaults_path) {
            Self::parse_kdl(&src, &mut cfg);
        }
        if let Ok(src) = std::fs::read_to_string(user_path) {
            Self::parse_kdl(&src, &mut cfg);
        }
        cfg
    }

    /// Loads `lock.kdl` from an explicit Conchy config directory, falling back to defaults.
    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_file(&dir.join("lock.kdl"))
    }

    /// Loads lock configuration from a specific `lock.kdl` path, falling back to defaults.
    pub fn load_from_file(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(src) = std::fs::read_to_string(path) else {
            return cfg;
        };
        Self::parse_kdl(&src, &mut cfg);
        cfg
    }

    fn parse_kdl(src: &str, cfg: &mut Self) {
        let Ok(doc) = src.parse::<KdlDocument>() else {
            tracing::warn!("lock.kdl: parse error, using defaults");
            return;
        };
        if let Some(p) = doc
            .get("wallpaper")
            .and_then(|n| n.get(0))
            .and_then(|e| e.value().as_string())
        {
            cfg.wallpaper = Some(expand_tilde(p));
        }
        let num = |name: &str| {
            doc.get(name).and_then(|n| n.get(0)).and_then(|e| {
                let v = e.value();
                v.as_f64().or_else(|| v.as_i64().map(|i| i as f64))
            })
        };
        if let Some(v) = num("blur") {
            cfg.blur = (v as f32).max(0.0);
        }
        if let Some(v) = num("dim") {
            cfg.dim = (v as f32).clamp(0.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_parse_and_lerp() {
        assert_eq!(Rgb::parse("#2e3440"), Some(Rgb(0x2e, 0x34, 0x40)));
        assert_eq!(Rgb::parse("eceff4"), Some(Rgb(0xec, 0xef, 0xf4)));
        assert_eq!(Rgb::parse("bad"), None);
        assert_eq!(
            Rgb(0, 100, 200).lerp(Rgb(100, 200, 0), 0.5),
            Rgb(50, 150, 100)
        );
    }

    #[test]
    fn palette_parses_base16_kdl_and_keeps_fallback() {
        let mut pal = Palette::default();
        Palette::parse_kdl(
            r##"
            base16 {
                base00 "#11111b"
                base0e "#cba6f7"
            }
            "##,
            &mut pal,
        );
        assert_eq!(pal.base, Rgb(0x11, 0x11, 0x1b));
        assert_eq!(pal.accent, Rgb(0xcb, 0xa6, 0xf7));
        assert_eq!(pal.text, Palette::default().text);
    }

    #[test]
    fn lock_config_parses_and_clamps() {
        let mut cfg = LockConfig::default();
        LockConfig::parse_kdl(
            r#"
            wallpaper "/tmp/wall.png"
            blur 32
            dim 1.5
            "#,
            &mut cfg,
        );
        assert_eq!(cfg.wallpaper, Some(PathBuf::from("/tmp/wall.png")));
        assert_eq!(cfg.blur, 32.0);
        assert_eq!(cfg.dim, 1.0);
    }

    #[test]
    fn layered_defaults_merge_user_overrides_for_palette_and_lock() {
        let dir = std::env::temp_dir().join(format!("conchy-lock-layered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let def_theme = dir.join("defaults-theme.kdl");
        let usr_theme = dir.join("user-theme.kdl");
        std::fs::write(
            &def_theme,
            "base16 {\n    base00 \"#101010\"\n    base0e \"#aabbcc\"\n}\n",
        )
        .unwrap();
        std::fs::write(&usr_theme, "base16 {\n    base0e \"#ff00aa\"\n}\n").unwrap();

        let pal = Palette::load_layered(&def_theme, &usr_theme);
        assert_eq!(pal.base, Rgb(0x10, 0x10, 0x10));
        assert_eq!(pal.accent, Rgb(0xff, 0x00, 0xaa));

        let def_lock = dir.join("defaults-lock.kdl");
        let usr_lock = dir.join("user-lock.kdl");
        std::fs::write(&def_lock, "blur 18\ndim 0.25\n").unwrap();
        std::fs::write(&usr_lock, "dim 0.5\n").unwrap();

        let cfg = LockConfig::load_layered(&def_lock, &usr_lock);
        assert_eq!(cfg.blur, 18.0);
        assert_eq!(cfg.dim, 0.5);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
