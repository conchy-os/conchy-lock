//! Shared tiny-skia lock and greeter screen UI library for Conchy OS.
//!
//! Provides the visual theme/configuration loader, blurred wallpaper
//! background builder, layout metrics, zeroized password input state machine,
//! scene renderer, SHM frame compositor, and offline `--png` preview helper used
//! by both `conchy-lock` and `conchy-greet`.

pub mod background;
pub mod error_dialog;
pub mod input;
pub mod layout;
pub mod preview;
pub mod scene;
pub mod theme;

pub use background::{build as build_background, load_wallpaper, load_wallpaper_path, Background};
pub use error_dialog::{render_error_pixmap, render_error_png, render_error_xrgb};
pub use image::RgbaImage;
pub use input::{HintTone, PasswordInput, Phase, StatusHint, UiState};
pub use layout::{region_rect, Layout, Point, Rect, RegionRect, REGION_H, REGION_W};
pub use preview::{
    clock_strings, compose, parse_size, render_frame_xrgb, render_png, render_preview_pixmap,
    PreviewAvatar, PreviewOptions, PreviewState,
};
pub use scene::{fade_in, load_avatar_from_home, load_avatar_from_path, Scene, SceneOptions};
pub use theme::{conchy_config_dir, expand_tilde, LockConfig, Palette, Rgb};
