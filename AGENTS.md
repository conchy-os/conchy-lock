# conchy-lock — Agent Guidelines

`conchy-lock` is the standalone screen locker for **Conchy OS**. It speaks `ext-session-lock-v1`, authenticates via PAM on a dedicated worker thread (`pam` + `zeroize`), and renders CPU-side into `wl_shm` (`Xrgb8888`) buffers using `tiny-skia`, `cosmic-text`, and `smithay-client-toolkit` (no GPU context; separate from `conchy-shell` because GPUI lacks `ext-session-lock-v1` support).

## Shared Conchy OS Rules

- **Rolling release**: Conchy OS is a rolling distribution — do not introduce release version numbers, versioned release tags, or semver-driven roadmap milestones. (`Cargo.toml` keeps `version = "0.1.0"` solely because Cargo requires a semver field.)
- **Rust-only for our own code**: Write all Conchy OS components in pure Rust. Never introduce GTK, Qt, Electron, or C/C++/Python/JS reimplementations for our own code.
- **One utility = one task**: `conchy-lock` does screen locking and unlock authentication only. Do not add unrelated shell, bar, launcher, idle-daemon, or session-management responsibilities.
- **Target platforms**: **Void Linux (`glibc` / `runit` / `xbps`) first**, **Arch Linux second**. Never add systemd-only dependencies or assumptions.
- **Git workflow**: Single long-lived branch `main`. Use short-lived PR branches for changes and delete them after merge. Do not run `git commit` or `git push` unless explicitly instructed.
- **Roadmap workflow**: Project-wide progress and Phase tasks are tracked in the `conchy-os` repository (`conchy-os/ROADMAP.md` and `conchy-os/roadmap.json`); follow [`../conchy-os/.agents/skills/conchy-dev/SKILL.md`](../conchy-os/.agents/skills/conchy-dev/SKILL.md). Do not invent out-of-band tracking files inside this repository.
- **Mandatory verification gates**: Every Rust change must pass all three checks cleanly before finishing:
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```

## Safety Rules (CRITICAL)

- **Never touch the live user desktop session**:
  - **NEVER** invoke bare `conchy-lock` (without `--png` or an isolated nested Wayland test setup) against the live desktop session — it will attempt to lock the user's real compositor session via `ext-session-lock-v1`.
  - **NEVER** install `/etc/pam.d/conchy-lock`, `/usr/local/bin/conchy-lock`, or modify `~/.config/conchy/` without explicit user consent.
  - **NEVER** run `hyprctl`, start background daemons on the host D-Bus session bus, or pop windows onto the user's live compositor session.
- **Isolate `XDG_CONFIG_HOME` (and `HOME`)**:
  - `conchy-lock` reads `~/.config/conchy/theme.kdl`, `~/.config/conchy/lock.kdl`, and `~/.face` (plus `~/` wallpaper expansion). Any test or preview command must isolate `XDG_CONFIG_HOME` (and `HOME` when needed) inside a temporary directory (`mktemp -d` in shell or `tempfile::tempdir()` in Rust tests) and clean it up afterward.
  - **dconf / gsettings trap**: Even though `conchy-lock` itself does not use GTK/dconf, remember that isolating `XDG_CONFIG_HOME` alone does not prevent GLib/dconf/gsettings subprocesses from talking to the host user's dconf daemon over D-Bus (`DBUS_SESSION_BUS_ADDRESS`). Always isolate or disable D-Bus / set `GSETTINGS_BACKEND=memory` for any tool that might touch GLib/dconf.
- **Never use `pkill -f` matching your own command**: `pkill -f` matches full command lines and can terminate your own shell/agent process or unrelated user processes.
- **Never load unverified `.so` files**: Do not test with untrusted shared libraries, `LD_PRELOAD`, or unreviewed PAM modules. PAM configuration ships in `packaging/pam.d/conchy-lock`.

## Repository Specifics

- **No sibling path dependencies**: `Cargo.toml` must use registry crates only — never add `path = "../..."` dependencies to sibling Conchy repositories.
- **Comment language**: All comments, docstrings, and documentation in this repository are in **English**. Preserve existing unrelated comments and docstrings, and write new ones in English.
- **Code layout**:
  - `crates/ui` (`conchy-lock-ui`) — shared lock/greeter UI library crate (no Wayland or PAM dependencies)
    - `crates/ui/src/theme.rs` — KDL config & palette loading (`theme.kdl` base16 with Nord fallback, `lock.kdl`)
    - `crates/ui/src/background.rs` — cover-scaling, downsampled Gaussian blur, vignette, dithering, BGRA conversion
    - `crates/ui/src/layout.rs` — shared geometry metrics (`Layout`, `Rect`, `region_rect`, `REGION_W`/`REGION_H`)
    - `crates/ui/src/input.rs` — zeroized password buffer, edit/submit/failure state machine (`PasswordInput`, `UiState`, `Phase`)
    - `crates/ui/src/scene.rs` — `tiny-skia` + `cosmic-text` lock/greeter UI drawing and animation math
    - `crates/ui/src/preview.rs` — frame compositing, `Xrgb8888` SHM renderer, and offline `--png` preview API
  - `src/main.rs` — CLI parsing (`--demo`, `--wallpaper`, `--png`, `--state`, `--size`, `--scale`)
  - `src/app.rs` — Wayland / `ext-session-lock-v1` / `--demo` `xdg_shell` event loop and SHM buffers
  - `src/auth.rs` — worker-thread PAM authentication (with `Backend::Demo` for `--demo`)
  - `config/lock.kdl` — sample lock configuration
  - `packaging/pam.d/conchy-lock` — PAM service file mirroring `login`

## Void Linux Build Dependencies

On Void Linux (`glibc`), install:

```sh
xbps-install -y rust cargo pkg-config gcc clang clang21-devel pam-devel wayland-devel libxkbcommon-devel
```

(`clang-sys` in `pam-sys` searches for unversioned `libclang.so`, which on Void lives under `/usr/lib/llvm/*/lib` from `clang*-devel`, so set `export LIBCLANG_PATH=$(dirname "$(find /usr/lib/llvm -name 'libclang.so' | head -n1)")` when building on Void.)

(CI containers starting from `ghcr.io/void-linux/void-glibc-full:latest` also install `git bash zstd`.)

## Build, Verification, and Safe Testing Commands

```sh
# Build
cargo build
cargo build --release

# Mandatory verification
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Safe Preview / Testing Flags

- **Offline PNG preview (recommended for automated verification — requires no Wayland session)**:
  ```sh
  tmp=$(mktemp -d)
  XDG_CONFIG_HOME="$tmp/cfg" HOME="$tmp/home" cargo run -- --png "$tmp/out.png" --state failed
  # --state accepts: idle | typing | checking | failed | caps
  # Optional flags: --size 1440x900 --scale 2 --wallpaper /path/to/image.png
  rm -rf "$tmp"
  ```
- **Interactive window preview (manual/isolated compositor only)**:
  ```sh
  ./target/release/conchy-lock --demo
  ```
  Opens a normal `xdg_shell` window instead of acquiring `ext-session-lock-v1`, and accepts the literal password `demo` (`Backend::Demo` instead of PAM). Still connects to `WAYLAND_DISPLAY`, so do **not** run `--demo` on a user's live desktop session without permission.
