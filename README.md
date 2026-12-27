# Conchy Lock

Lock a Wayland session and unlock it through PAM. The lock screen uses your desktop palette, a blurred wallpaper and an optional avatar.

[Conchy OS](https://github.com/conchy-os/conchy-os) · [Login screen](https://github.com/conchy-os/conchy-greet) · [Idle policy](https://github.com/conchy-os/conchy-idle)

![Offline preview of password entry over the Meridian wallpaper](docs/media/lock.jpg)

## Preview without locking your session

```bash
cargo build --release
./target/release/conchy-lock --demo            # regular window, password: demo
./target/release/conchy-lock --png out.png --state failed   # offline preview: idle|typing|checking|failed|caps
```

The locker uses `ext-session-lock-v1`, handles PAM authentication on a worker thread and draws into shared memory with tiny-skia and cosmic-text.

## Manual installation

Use the distribution package when available. The commands below replace the PAM policy and user configuration at their destination paths. Review [the policy](packaging/pam.d/conchy-lock) and preserve any local changes before installing.

```bash
sudo install -Dm755 target/release/conchy-lock /usr/local/bin/conchy-lock
sudo install -Dm644 packaging/pam.d/conchy-lock /etc/pam.d/conchy-lock
install -Dm644 config/lock.kdl ~/.config/conchy/lock.kdl
```

Bind `conchy-lock` to a key or configure Conchy Idle to start it before sleep.

## Config

`~/.config/conchy/theme.kdl` supplies the palette (base16), `~/.config/conchy/lock.kdl` the wallpaper, blur and dim.
`~/.face` is used as the avatar if present.

## Shared UI Crate

`crates/ui` (`conchy-lock-ui`) contains the shared `tiny-skia` scene, layout geometry, password input state machine, theme/config loader, and `--png` preview renderer used by `conchy-lock` and `conchy-greet` (with no Wayland or PAM dependencies).
