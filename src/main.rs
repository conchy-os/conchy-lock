//! conchy-lock: ext-session-lock screen locker for Conchy OS.

mod app;
mod auth;

use anyhow::Result;
use clap::Parser;
use conchy_lock_ui::{parse_size, render_error_png, render_png, PreviewOptions, PreviewState};

#[derive(Parser)]
#[command(version, about = "Conchy OS screen locker")]
struct Cli {
    /// Safe preview: render in a regular window instead of locking the
    /// session. Accepts the password "demo".
    #[arg(long)]
    demo: bool,

    /// Wallpaper to blur (overrides ~/.config/conchy/lock.kdl).
    #[arg(long, value_name = "PATH")]
    wallpaper: Option<std::path::PathBuf>,

    /// Render a preview to a PNG file and exit (no Wayland needed).
    #[arg(long, value_name = "FILE")]
    png: Option<std::path::PathBuf>,

    /// With --png: idle | typing | checking | failed | caps | success
    #[arg(long, default_value = "idle")]
    state: String,

    /// With --png: logical size, e.g. 1440x900
    #[arg(long, default_value = "1440x900")]
    size: String,

    /// With --png: integer scale
    #[arg(long, default_value_t = 2)]
    scale: u32,

    /// File descriptor to write `READY=1\n` to once the session lock is active.
    #[arg(long, value_name = "FD")]
    ready_fd: Option<i32>,

    /// Show a pure-CPU Wayland error dialog instead of locking the screen.
    #[arg(long)]
    error_dialog: bool,

    /// Title displayed with --error-dialog.
    #[arg(long, default_value = "Conchy OS — Graphics Error")]
    error_title: String,

    /// Body text displayed with --error-dialog.
    #[arg(long, default_value = "Failed to initialize Vulkan/GPU renderer.")]
    error_message: String,
}

fn run_png(cli: &Cli, out: &std::path::Path) -> Result<()> {
    let (width, height) = parse_size(&cli.size)?;
    if cli.error_dialog {
        return render_error_png(
            out,
            width,
            height,
            cli.scale,
            &cli.error_title,
            &cli.error_message,
        );
    }
    let state: PreviewState = cli.state.parse()?;
    render_png(
        out,
        &PreviewOptions {
            width,
            height,
            scale: cli.scale,
            wallpaper: cli.wallpaper.clone(),
            state,
            ..Default::default()
        },
    )
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    if let Some(out) = &cli.png {
        if let Err(e) = run_png(&cli, out) {
            eprintln!("conchy-lock: {e}");
            std::process::exit(1);
        }
        return;
    }
    let ready_fd = cli.ready_fd.or_else(|| {
        std::env::var("CONCHY_LOCK_READY_FD")
            .ok()
            .and_then(|v| v.trim().parse::<i32>().ok())
    });
    let error_dialog = cli
        .error_dialog
        .then_some((cli.error_title, cli.error_message));
    if let Err(e) = app::run(app::Options {
        demo: cli.demo,
        wallpaper: cli.wallpaper,
        ready_fd,
        error_dialog,
    }) {
        eprintln!("conchy-lock: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_png_preview_flags() {
        let cli = Cli::try_parse_from([
            "conchy-lock",
            "--png",
            "/tmp/out.png",
            "--state",
            "failed",
            "--size",
            "1280x720",
            "--scale",
            "1",
        ])
        .unwrap();
        assert_eq!(cli.png, Some(std::path::PathBuf::from("/tmp/out.png")));
        assert_eq!(cli.state, "failed");
        assert_eq!(cli.size, "1280x720");
        assert_eq!(cli.scale, 1);
        assert_eq!(parse_size(&cli.size).unwrap(), (1280, 720));
        assert_eq!(
            cli.state.parse::<PreviewState>().unwrap(),
            PreviewState::Failed
        );
    }

    #[test]
    fn cli_parses_ready_fd() {
        let cli = Cli::try_parse_from(["conchy-lock", "--ready-fd", "4"]).unwrap();
        assert_eq!(cli.ready_fd, Some(4));
    }

    #[test]
    fn cli_parses_error_dialog_flags() {
        let cli = Cli::try_parse_from([
            "conchy-lock",
            "--error-dialog",
            "--error-title",
            "GPU Error",
            "--error-message",
            "Install mesa-vulkan-lavapipe",
        ])
        .unwrap();
        assert!(cli.error_dialog);
        assert_eq!(cli.error_title, "GPU Error");
        assert_eq!(cli.error_message, "Install mesa-vulkan-lavapipe");
    }
}
