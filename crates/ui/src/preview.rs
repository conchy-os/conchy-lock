//! Frame compositing, `wl_shm` XRGB8888 output blitting, and offline `--png` preview.
//!
//! Used by both `conchy-lock` and `conchy-greet` so frame composition and
//! `--png` preview rendering live in one place.

use std::{
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Result};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::{
    background::{self, Background},
    input::{Phase, UiState},
    layout::region_rect,
    scene::{self, Scene, SceneOptions},
    theme::{LockConfig, Palette},
};

/// Intro fade duration in seconds.
pub const FADE_DURATION_SECS: f32 = 0.35;

/// Formats the current local clock and date strings (`HH:MM`, `Weekday, D Month`).
pub fn clock_strings() -> (String, String) {
    let n = chrono::Local::now();
    (
        n.format("%H:%M").to_string(),
        n.format("%A, %-d %B").to_string(),
    )
}

/// Parses a `WIDTHxHEIGHT` string (such as `"1440x900"`) into positive pixel dimensions.
pub fn parse_size(spec: &str) -> Result<(u32, u32)> {
    let (w, h) = spec
        .split_once('x')
        .ok_or_else(|| anyhow!("invalid size '{spec}' (expected WIDTHxHEIGHT, e.g. 1440x900)"))?;
    let w: u32 = w
        .parse()
        .map_err(|_| anyhow!("invalid width in size '{spec}'"))?;
    let h: u32 = h
        .parse()
        .map_err(|_| anyhow!("invalid height in size '{spec}'"))?;
    if w == 0 || h == 0 {
        bail!("size must be non-zero, got {w}x{h}");
    }
    Ok((w, h))
}

/// Composes the repainted centre region: background crop + scene layer with
/// the intro fade. Returns `(region_pixmap, x, y, still_animating)`.
pub fn compose(
    bg: &Background,
    scene: &mut Scene,
    ui: &UiState,
    scale: u32,
    now: Instant,
) -> (Pixmap, u32, u32, bool) {
    let (pw, ph) = (bg.width, bg.height);
    let region = region_rect(pw, ph, scale);
    let (rx, ry, rw, rh) = (region.x, region.y, region.width, region.height);

    let mut layer = Pixmap::new(rw, rh).unwrap();
    let animating = scene.draw(&mut layer, ui, scale.max(1) as f32, now);

    let mut base = Pixmap::new(rw, rh).unwrap();
    for row in 0..rh as usize {
        let src = ((ry as usize + row) * pw as usize + rx as usize) * 4;
        let dst = row * rw as usize * 4;
        base.data_mut()[dst..dst + rw as usize * 4]
            .copy_from_slice(&bg.rgba.data()[src..src + rw as usize * 4]);
    }
    let opacity = scene::fade_in(ui, now);
    base.draw_pixmap(
        0,
        0,
        layer.as_ref(),
        &PixmapPaint {
            opacity,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    (base, rx, ry, animating)
}

/// Renders a full frame into a `wl_shm::Format::Xrgb8888` BGRA buffer (`canvas`).
///
/// Returns `true` if animations or intro fade are still active and another frame should be scheduled.
pub fn render_frame_xrgb(
    bg: &Background,
    scene: &mut Scene,
    ui: &UiState,
    scale: u32,
    now: Instant,
    canvas: &mut [u8],
) -> Result<bool> {
    if canvas.len() < bg.bgra.len() {
        bail!(
            "SHM canvas too small: got {} bytes, need {}",
            canvas.len(),
            bg.bgra.len()
        );
    }
    let (base, rx, ry, animating) = compose(bg, scene, ui, scale, now);
    let (pw, rw, rh) = (
        bg.width as usize,
        base.width() as usize,
        base.height() as usize,
    );

    canvas[..bg.bgra.len()].copy_from_slice(&bg.bgra);
    for row in 0..rh {
        let dst = ((ry as usize + row) * pw + rx as usize) * 4;
        let src = row * rw * 4;
        let out = &mut canvas[dst..dst + rw * 4];
        out.copy_from_slice(&base.data()[src..src + rw * 4]);
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
    }

    let fade_anim = now.duration_since(ui.started).as_secs_f32() < FADE_DURATION_SECS;
    Ok(animating || fade_anim)
}

/// Visual state preset for offline `--png` preview rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PreviewState {
    #[default]
    Idle,
    Typing,
    Fingerprint,
    Checking,
    Failed,
    Caps,
    Success,
}

impl FromStr for PreviewState {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "idle" => Ok(Self::Idle),
            "fingerprint" => Ok(Self::Fingerprint),
            "typing" => Ok(Self::Typing),
            "checking" => Ok(Self::Checking),
            "failed" => Ok(Self::Failed),
            "caps" => Ok(Self::Caps),
            "success" => Ok(Self::Success),
            _ => bail!(
                "unknown preview state '{s}' (expected: idle, typing, fingerprint, checking, failed, caps, success)"
            ),
        }
    }
}

/// Selects how the user avatar is resolved during offline `--png` preview rendering.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreviewAvatar {
    /// Load `~/.face` from `$HOME` (default `conchy-lock` behaviour).
    #[default]
    Home,
    /// Load an avatar image from an explicit path (useful for `conchy-greet` previews).
    Path(PathBuf),
    /// Do not load an avatar image; render the user initial monogram.
    None,
}

/// Configuration for [`render_preview_pixmap`] and [`render_png`].
#[derive(Clone, Debug)]
pub struct PreviewOptions {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub wallpaper: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub state: PreviewState,
    pub user: Option<String>,
    pub greeting_prefix: Option<String>,
    pub placeholder: Option<String>,
    pub session: Option<String>,
    pub keyboard_layout: Option<String>,
    pub avatar: PreviewAvatar,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            width: 1440,
            height: 900,
            scale: 2,
            wallpaper: None,
            config_dir: None,
            state: PreviewState::Idle,
            user: None,
            greeting_prefix: None,
            placeholder: None,
            session: None,
            keyboard_layout: None,
            avatar: PreviewAvatar::Home,
        }
    }
}

/// Renders an offline preview image into a full-resolution RGBA [`Pixmap`] without Wayland.
pub fn render_preview_pixmap(opts: &PreviewOptions) -> Result<Pixmap> {
    if opts.width == 0 || opts.height == 0 {
        bail!(
            "preview size must be non-zero, got {}x{}",
            opts.width,
            opts.height
        );
    }
    if opts.scale == 0 {
        bail!("preview scale must be >= 1");
    }

    let (mut cfg, pal) = match &opts.config_dir {
        Some(dir) => (LockConfig::load_from_dir(dir), Palette::load_from_dir(dir)),
        None => (LockConfig::load(), Palette::load()),
    };
    if let Some(w) = &opts.wallpaper {
        cfg.wallpaper = Some(w.clone());
    }

    let user = opts
        .user
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .or_else(|| std::env::var("LOGNAME").ok())
        .unwrap_or_else(|| "user".into());

    let avatar = match &opts.avatar {
        PreviewAvatar::Home => scene::load_avatar_from_home(),
        PreviewAvatar::Path(p) => scene::load_avatar_from_path(p),
        PreviewAvatar::None => None,
    };

    let mut scene_opts = SceneOptions::greeter(user, avatar);
    if let Some(prefix) = &opts.greeting_prefix {
        scene_opts.greeting_prefix = prefix.clone();
    }
    if let Some(placeholder) = &opts.placeholder {
        scene_opts.placeholder = placeholder.clone();
    }

    let wp = background::load_wallpaper(&cfg);
    let bg = background::build(
        wp.as_ref(),
        opts.width * opts.scale,
        opts.height * opts.scale,
        opts.scale as f32,
        &cfg,
        &pal,
    );
    let mut scene = Scene::with_options(pal, scene_opts);

    let now = Instant::now();
    let long_ago = now - Duration::from_secs(60);
    let (time, date) = clock_strings();
    let mut ui = UiState::new(time, date, long_ago);
    ui.phase_since = now;
    ui.session = opts.session.clone();
    ui.keyboard_layout = opts.keyboard_layout.clone();

    match opts.state {
        PreviewState::Idle => {}
        PreviewState::Fingerprint => {
            ui.hint = Some(crate::input::StatusHint::info(
                "Touch the fingerprint sensor",
            ))
        }
        PreviewState::Typing => ui.len = 9,
        PreviewState::Checking => {
            ui.len = 9;
            ui.phase = Phase::Checking;
            ui.phase_since = now - Duration::from_millis(300);
        }
        PreviewState::Failed => {
            ui.phase = Phase::Failed;
            ui.attempts = 2;
            ui.message = Some("Wrong password · 2 attempts".into());
            ui.phase_since = now - Duration::from_millis(700);
        }
        PreviewState::Caps => {
            ui.len = 3;
            ui.caps = true;
        }
        PreviewState::Success => {
            ui.len = 9;
            ui.phase = Phase::Success;
        }
    }

    let (region, rx, ry, _) = compose(&bg, &mut scene, &ui, opts.scale, now);
    let mut full = bg.rgba.clone();
    full.draw_pixmap(
        rx as i32,
        ry as i32,
        region.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(full)
}

/// Renders an offline `--png` preview to `path` (no Wayland session required).
pub fn render_png(path: &Path, opts: &PreviewOptions) -> Result<()> {
    let full = render_preview_pixmap(opts)?;
    full.save_png(path).map_err(|e| anyhow!("png: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("conchy-lock-ui-test-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_sizes_and_preview_states() {
        assert_eq!(parse_size("1440x900").unwrap(), (1440, 900));
        assert!(parse_size("0x900").is_err());
        assert!(parse_size("bad").is_err());

        for name in ["idle", "typing", "checking", "failed", "caps", "success"] {
            assert!(PreviewState::from_str(name).is_ok());
        }
        assert!(PreviewState::from_str("bogus").is_err());
    }

    #[test]
    fn renders_lock_and_greeter_png_previews_in_isolated_dir() {
        let tmp = TempDir::new();
        std::fs::write(
            tmp.0.join("theme.kdl"),
            "base16 {\n  base00 \"#1e1e2e\"\n  base0e \"#89b4fa\"\n}\n",
        )
        .unwrap();

        let lock_png = tmp.0.join("lock.png");
        render_png(
            &lock_png,
            &PreviewOptions {
                width: 800,
                height: 600,
                scale: 1,
                config_dir: Some(tmp.0.clone()),
                state: PreviewState::Failed,
                user: Some("alice".into()),
                avatar: PreviewAvatar::None,
                ..Default::default()
            },
        )
        .unwrap();
        let bytes = std::fs::read(&lock_png).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let greet_png = tmp.0.join("greet.png");
        render_png(
            &greet_png,
            &PreviewOptions {
                width: 800,
                height: 600,
                scale: 1,
                config_dir: Some(tmp.0.clone()),
                state: PreviewState::Caps,
                user: Some("michael".into()),
                greeting_prefix: Some("Sign in as ".into()),
                session: Some("Conchy OS".into()),
                keyboard_layout: Some("US".into()),
                avatar: PreviewAvatar::None,
                ..Default::default()
            },
        )
        .unwrap();
        let greet_bytes = std::fs::read(&greet_png).unwrap();
        assert!(greet_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_ne!(bytes, greet_bytes);
    }

    #[test]
    fn render_frame_xrgb_populates_shm_canvas() {
        let cfg = LockConfig::default();
        let pal = Palette::default();
        let bg = background::build(None, 320, 240, 1.0, &cfg, &pal);
        let mut scene = Scene::with_options(
            pal,
            SceneOptions {
                user: "tester".into(),
                greeting_prefix: "Welcome back, ".into(),
                placeholder: "Enter password".into(),
                avatar: None,
            },
        );
        let now = Instant::now();
        let ui = UiState::new("12:34".into(), "Monday, 30 November".into(), now);
        let mut canvas = vec![0u8; bg.bgra.len()];
        let anim = render_frame_xrgb(&bg, &mut scene, &ui, 1, now, &mut canvas).unwrap();
        assert!(anim); // fade-in active at t=0
        assert!(canvas.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }
}
