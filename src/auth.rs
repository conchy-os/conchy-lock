//! Concurrent PAM authentication (password + optional fingerprint) on worker
//! threads, so a slow `pam_faildelay` or waiting fingerprint sensor never
//! freezes the UI and whichever method succeeds first unlocks immediately.

use std::{
    ffi::{CStr, CString},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use pam::PamReturnCode;
use zeroize::Zeroizing;

/// Default PAM service used for password authentication.
pub const PAM_PASSWORD_SERVICE: &str = "conchy-lock";

/// Dedicated PAM service used for parallel fingerprint authentication (`pam_fprintd.so`).
pub const PAM_FINGERPRINT_SERVICE: &str = "conchy-lock-fprint";

/// Maximum fingerprint verification attempts per lock session before falling
/// back to password-only.
const MAX_FINGERPRINT_ATTEMPTS: usize = 5;

/// Cooldown between fingerprint attempts so the user has time to lift and
/// reposition their finger on touch sensors (where `pam_fprintd` has no debounce).
const FINGERPRINT_RETRY_DELAY: Duration = Duration::from_millis(1500);

/// Authentication method that unlocked the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    Password,
    Fingerprint,
}

/// Events emitted by the concurrent authentication coordinator to the UI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthEvent {
    /// Either password or fingerprint succeeded first.
    Unlocked(AuthMethod),
    /// Password verification failed (wrong password).
    PasswordDenied,
    /// Password PAM backend errored (missing service, module error, etc.).
    PasswordError(String),
    /// Subtle informational status from fingerprint verification (e.g. sensor ready).
    FingerprintPrompt(String),
    /// Fingerprint did not match (non-fatal; password remains usable).
    FingerprintNoMatch(String),
    /// Fingerprint auth is unavailable (no reader, no enrolled prints, or no PAM service).
    FingerprintUnavailable,
}

/// Cooperative cancellation flag shared between the race coordinator and a worker.
#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Password backend selection.
#[derive(Clone)]
pub enum Backend {
    Pam {
        service: String,
    },
    /// `--demo`: password is literally "demo". Never used when actually locking.
    Demo,
}

impl Backend {
    pub fn pam() -> Self {
        // Ship /etc/pam.d/conchy-lock; fall back to `login` so a half-installed
        // system can still unlock.
        let service = if Path::new("/etc/pam.d/conchy-lock").exists() {
            PAM_PASSWORD_SERVICE
        } else {
            tracing::warn!("/etc/pam.d/conchy-lock missing, falling back to `login`");
            "login"
        };
        Backend::Pam {
            service: service.into(),
        }
    }
}

/// Fingerprint backend selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FingerprintBackend {
    Pam { service: String },
    Disabled,
}

impl FingerprintBackend {
    /// Enables parallel fingerprint verification only when `/etc/pam.d/conchy-lock-fprint`
    /// is installed; otherwise falls back cleanly to password-only authentication.
    pub fn detect() -> Self {
        if conchy_lock_ui::input::password_only() {
            return Self::Disabled;
        }
        Self::detect_in(Path::new("/etc/pam.d"))
    }

    fn detect_in(pam_dir: &Path) -> Self {
        if pam_dir.join(PAM_FINGERPRINT_SERVICE).exists() {
            Self::Pam {
                service: PAM_FINGERPRINT_SERVICE.to_owned(),
            }
        } else {
            Self::Disabled
        }
    }
}

/// Result returned by a password verification worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordOutcome {
    Ok,
    Denied,
    Error(String),
    Cancelled,
}

/// Progress update emitted while fingerprint verification is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintProgress {
    Prompt(String),
    NoMatch(String),
}

/// Final result returned by a fingerprint verification worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintOutcome {
    Matched,
    Exhausted(String),
    Unavailable,
    Cancelled,
}

type EventSink = Arc<dyn Fn(AuthEvent) + Send + Sync>;

struct RaceState {
    winner: Option<AuthMethod>,
    cancelled_all: bool,
}

/// Coordinates parallel password and fingerprint authentication so whichever
/// succeeds first unlocks immediately and cancels the losing branch cleanly.
#[derive(Clone)]
pub struct AuthRaceCoordinator {
    state: Arc<Mutex<RaceState>>,
    password_cancel: CancelToken,
    fingerprint_cancel: CancelToken,
    emit: EventSink,
}

impl AuthRaceCoordinator {
    pub fn new<F>(emit: F) -> Self
    where
        F: Fn(AuthEvent) + Send + Sync + 'static,
    {
        Self {
            state: Arc::new(Mutex::new(RaceState {
                winner: None,
                cancelled_all: false,
            })),
            password_cancel: CancelToken::new(),
            fingerprint_cancel: CancelToken::new(),
            emit: Arc::new(emit),
        }
    }

    /// Returns the cancellation token observed by the fingerprint worker.
    pub fn fingerprint_cancel(&self) -> CancelToken {
        self.fingerprint_cancel.clone()
    }

    /// Returns the cancellation token observed by the password worker.
    pub fn password_cancel(&self) -> CancelToken {
        self.password_cancel.clone()
    }

    /// Returns the winning authentication method once resolved.
    #[cfg(test)]
    pub fn winner(&self) -> Option<AuthMethod> {
        self.state.lock().unwrap().winner
    }

    /// Cancels both authentication branches (used on shutdown or external exit).
    pub fn cancel_all(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.cancelled_all = true;
        }
        self.password_cancel.cancel();
        self.fingerprint_cancel.cancel();
    }

    fn try_win(&self, method: AuthMethod) -> bool {
        let won = {
            let mut st = self.state.lock().unwrap();
            if st.winner.is_some() || st.cancelled_all {
                false
            } else {
                st.winner = Some(method);
                true
            }
        };
        if won {
            match method {
                AuthMethod::Password => self.fingerprint_cancel.cancel(),
                AuthMethod::Fingerprint => self.password_cancel.cancel(),
            }
            (self.emit)(AuthEvent::Unlocked(method));
        }
        won
    }

    fn emit_if_active(&self, token: &CancelToken, event: AuthEvent) {
        if token.is_cancelled() {
            return;
        }
        let active = {
            let st = self.state.lock().unwrap();
            st.winner.is_none() && !st.cancelled_all
        };
        if active {
            (self.emit)(event);
        }
    }

    /// Spawns a password authentication worker using the real PAM or demo backend.
    pub fn spawn_password(&self, backend: Backend, user: String, password: Zeroizing<String>) {
        self.spawn_password_with(move |cancel| {
            run_password_backend(backend, user, password, &cancel)
        });
    }

    /// Spawns a password authentication worker using a custom runner (for testing).
    pub fn spawn_password_with<F>(&self, runner: F)
    where
        F: FnOnce(CancelToken) -> PasswordOutcome + Send + 'static,
    {
        let coord = self.clone();
        let cancel = self.password_cancel();
        thread::spawn(move || match runner(cancel.clone()) {
            PasswordOutcome::Ok => {
                coord.try_win(AuthMethod::Password);
            }
            PasswordOutcome::Denied => {
                coord.emit_if_active(&cancel, AuthEvent::PasswordDenied);
            }
            PasswordOutcome::Error(err) => {
                coord.emit_if_active(&cancel, AuthEvent::PasswordError(err));
            }
            PasswordOutcome::Cancelled => {}
        });
    }

    /// Spawns a parallel fingerprint authentication worker when configured.
    pub fn spawn_fingerprint(&self, backend: FingerprintBackend, user: String) {
        match backend {
            FingerprintBackend::Disabled => {
                self.emit_if_active(&self.fingerprint_cancel, AuthEvent::FingerprintUnavailable);
            }
            FingerprintBackend::Pam { service } => {
                self.spawn_fingerprint_with(move |cancel, progress| {
                    run_pam_fingerprint(&service, &user, &cancel, progress)
                });
            }
        }
    }

    /// Spawns a fingerprint authentication worker using a custom runner (for testing).
    pub fn spawn_fingerprint_with<F>(&self, runner: F)
    where
        F: FnOnce(CancelToken, &dyn Fn(FingerprintProgress)) -> FingerprintOutcome + Send + 'static,
    {
        let coord = self.clone();
        let cancel = self.fingerprint_cancel();
        thread::spawn(move || {
            let progress_coord = coord.clone();
            let progress_cancel = cancel.clone();
            let on_progress = move |update: FingerprintProgress| match update {
                FingerprintProgress::Prompt(msg) => {
                    progress_coord
                        .emit_if_active(&progress_cancel, AuthEvent::FingerprintPrompt(msg));
                }
                FingerprintProgress::NoMatch(msg) => {
                    progress_coord
                        .emit_if_active(&progress_cancel, AuthEvent::FingerprintNoMatch(msg));
                }
            };

            match runner(cancel.clone(), &on_progress) {
                FingerprintOutcome::Matched => {
                    coord.try_win(AuthMethod::Fingerprint);
                }
                FingerprintOutcome::Exhausted(msg) => {
                    coord.emit_if_active(&cancel, AuthEvent::FingerprintNoMatch(msg));
                }
                FingerprintOutcome::Unavailable => {
                    coord.emit_if_active(&cancel, AuthEvent::FingerprintUnavailable);
                }
                FingerprintOutcome::Cancelled => {}
            }
        });
    }
}

fn run_password_backend(
    backend: Backend,
    user: String,
    password: Zeroizing<String>,
    cancel: &CancelToken,
) -> PasswordOutcome {
    if cancel.is_cancelled() {
        drop(password);
        return PasswordOutcome::Cancelled;
    }
    let result = match backend {
        Backend::Demo => {
            for _ in 0..14 {
                if cancel.is_cancelled() {
                    drop(password);
                    return PasswordOutcome::Cancelled;
                }
                thread::sleep(Duration::from_millis(50));
            }
            if password.as_str() == "demo" {
                PasswordOutcome::Ok
            } else {
                PasswordOutcome::Denied
            }
        }
        Backend::Pam { service } => match pam::Client::with_password(&service) {
            Err(e) => PasswordOutcome::Error(e.to_string()),
            Ok(mut client) => {
                client
                    .conversation_mut()
                    .set_credentials(&user, password.as_str());
                match client.authenticate() {
                    Ok(()) => PasswordOutcome::Ok,
                    Err(_) => PasswordOutcome::Denied,
                }
            }
        },
    };
    // `password` is zeroized on drop here.
    drop(password);
    if cancel.is_cancelled() {
        PasswordOutcome::Cancelled
    } else {
        result
    }
}

struct PamFingerprintConv<'a> {
    user: String,
    cancel: CancelToken,
    on_progress: &'a dyn Fn(FingerprintProgress),
    last_error: Option<String>,
}

impl pam::Conversation for PamFingerprintConv<'_> {
    fn prompt_echo(&mut self, _msg: &CStr) -> Result<CString, ()> {
        if self.cancel.is_cancelled() {
            return Err(());
        }
        CString::new(self.user.as_str()).map_err(|_| ())
    }

    fn prompt_blind(&mut self, _msg: &CStr) -> Result<CString, ()> {
        // Fingerprint-only PAM service must never request a password.
        Err(())
    }

    fn info(&mut self, msg: &CStr) {
        if self.cancel.is_cancelled() {
            return;
        }
        let text = normalize_fingerprint_message(&msg.to_string_lossy());
        if !text.is_empty() {
            (self.on_progress)(FingerprintProgress::Prompt(text));
        }
    }

    fn error(&mut self, msg: &CStr) {
        let text = normalize_fingerprint_message(&msg.to_string_lossy());
        if !text.is_empty() {
            self.last_error = Some(text);
        }
    }
}

fn normalize_fingerprint_message(raw: &str) -> String {
    raw.trim().trim_end_matches(':').trim().to_owned()
}

fn run_pam_fingerprint(
    service: &str,
    user: &str,
    cancel: &CancelToken,
    on_progress: &dyn Fn(FingerprintProgress),
) -> FingerprintOutcome {
    for attempt in 0..MAX_FINGERPRINT_ATTEMPTS {
        if cancel.is_cancelled() {
            return FingerprintOutcome::Cancelled;
        }
        let conv = PamFingerprintConv {
            user: user.to_owned(),
            cancel: cancel.clone(),
            on_progress,
            last_error: None,
        };
        let Ok(mut client) = pam::Client::with_conversation(service, conv) else {
            return FingerprintOutcome::Unavailable;
        };

        match client.authenticate() {
            Ok(()) => {
                return if cancel.is_cancelled() {
                    FingerprintOutcome::Cancelled
                } else {
                    FingerprintOutcome::Matched
                };
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    return FingerprintOutcome::Cancelled;
                }
                let last_error = client.conversation_mut().last_error.take();
                match err.0 {
                    PamReturnCode::Auth_Err => {
                        let msg = last_error.unwrap_or_else(|| {
                            "Fingerprint did not match — lift finger & try again".to_owned()
                        });
                        if attempt + 1 < MAX_FINGERPRINT_ATTEMPTS {
                            on_progress(FingerprintProgress::NoMatch(msg));
                            if sleep_cancellable(FINGERPRINT_RETRY_DELAY, cancel) {
                                return FingerprintOutcome::Cancelled;
                            }
                            continue;
                        }
                        return FingerprintOutcome::Exhausted(
                            "Fingerprint did not match — enter password".to_owned(),
                        );
                    }
                    PamReturnCode::Conv_Err => {
                        // `pam` 0.8 returns `Conv_Err` when a PAM module emits `PAM_ERROR_MSG`
                        // (such as `pam_fprintd` reporting a non-matching scan).
                        if let Some(msg) = last_error {
                            if attempt + 1 < MAX_FINGERPRINT_ATTEMPTS {
                                on_progress(FingerprintProgress::NoMatch(msg));
                                if sleep_cancellable(FINGERPRINT_RETRY_DELAY, cancel) {
                                    return FingerprintOutcome::Cancelled;
                                }
                                continue;
                            }
                            return FingerprintOutcome::Exhausted(
                                "Fingerprint did not match — enter password".to_owned(),
                            );
                        }
                        return FingerprintOutcome::Unavailable;
                    }
                    PamReturnCode::MaxTries => {
                        return FingerprintOutcome::Exhausted(
                            "Too many fingerprint attempts — enter password".to_owned(),
                        );
                    }
                    _ => return FingerprintOutcome::Unavailable,
                }
            }
        }
    }
    FingerprintOutcome::Exhausted("Fingerprint did not match — enter password".to_owned())
}

fn sleep_cancellable(total: Duration, cancel: &CancelToken) -> bool {
    let step = Duration::from_millis(50);
    let mut remaining = total;
    while !remaining.is_zero() {
        if cancel.is_cancelled() {
            return true;
        }
        let chunk = remaining.min(step);
        thread::sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
    cancel.is_cancelled()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn make_coord() -> (AuthRaceCoordinator, mpsc::Receiver<AuthEvent>) {
        let (tx, rx) = mpsc::channel();
        let coord = AuthRaceCoordinator::new(move |ev| {
            let _ = tx.send(ev);
        });
        (coord, rx)
    }

    #[test]
    fn fingerprint_first_unlocks_and_cancels_password_branch() {
        let (coord, rx) = make_coord();
        let (pw_started_tx, pw_started_rx) = mpsc::channel();
        let (pw_done_tx, pw_done_rx) = mpsc::channel();

        coord.spawn_password_with(move |cancel| {
            let _ = pw_started_tx.send(());
            while !cancel.is_cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            let _ = pw_done_tx.send(true);
            PasswordOutcome::Ok // late result must be ignored
        });

        pw_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("password worker started");

        coord.spawn_fingerprint_with(move |_cancel, progress| {
            progress(FingerprintProgress::Prompt(
                "Touch fingerprint sensor".to_owned(),
            ));
            FingerprintOutcome::Matched
        });

        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::FingerprintPrompt("Touch fingerprint sensor".to_owned())
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::Unlocked(AuthMethod::Fingerprint)
        );
        assert!(coord.password_cancel().is_cancelled());
        assert!(!coord.fingerprint_cancel().is_cancelled());
        assert_eq!(coord.winner(), Some(AuthMethod::Fingerprint));
        assert!(pw_done_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[test]
    fn password_first_unlocks_and_cancels_fingerprint_branch() {
        let (coord, rx) = make_coord();
        let (fp_started_tx, fp_started_rx) = mpsc::channel();
        let (fp_cancelled_tx, fp_cancelled_rx) = mpsc::channel();

        coord.spawn_fingerprint_with(move |cancel, progress| {
            progress(FingerprintProgress::Prompt(
                "Place finger on sensor".to_owned(),
            ));
            let _ = fp_started_tx.send(());
            while !cancel.is_cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            let _ = fp_cancelled_tx.send(true);
            FingerprintOutcome::Matched // late match must be ignored
        });

        fp_started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("fingerprint worker started");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::FingerprintPrompt("Place finger on sensor".to_owned())
        );

        coord.spawn_password_with(|_cancel| PasswordOutcome::Ok);

        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::Unlocked(AuthMethod::Password)
        );
        assert!(coord.fingerprint_cancel().is_cancelled());
        assert!(!coord.password_cancel().is_cancelled());
        assert_eq!(coord.winner(), Some(AuthMethod::Password));
        assert!(fp_cancelled_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[test]
    fn fingerprint_no_match_does_not_block_password_unlock() {
        let (coord, rx) = make_coord();

        coord.spawn_fingerprint_with(|_cancel, progress| {
            progress(FingerprintProgress::NoMatch(
                "Failed to match fingerprint".to_owned(),
            ));
            FingerprintOutcome::Exhausted("Fingerprint did not match — enter password".to_owned())
        });

        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::FingerprintNoMatch("Failed to match fingerprint".to_owned())
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::FingerprintNoMatch("Fingerprint did not match — enter password".to_owned())
        );
        assert_eq!(coord.winner(), None);

        coord.spawn_password_with(|_cancel| PasswordOutcome::Ok);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::Unlocked(AuthMethod::Password)
        );
        assert_eq!(coord.winner(), Some(AuthMethod::Password));
    }

    #[test]
    fn password_denied_leaves_fingerprint_active_to_unlock() {
        let (coord, rx) = make_coord();
        let (unlock_tx, unlock_rx) = mpsc::channel();

        coord.spawn_fingerprint_with(move |cancel, _progress| {
            let _ = unlock_rx.recv_timeout(Duration::from_secs(1));
            if cancel.is_cancelled() {
                FingerprintOutcome::Cancelled
            } else {
                FingerprintOutcome::Matched
            }
        });

        coord.spawn_password_with(|_cancel| PasswordOutcome::Denied);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::PasswordDenied
        );
        assert!(!coord.fingerprint_cancel().is_cancelled());

        let _ = unlock_tx.send(());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::Unlocked(AuthMethod::Fingerprint)
        );
    }

    #[test]
    fn fingerprint_unavailable_falls_back_cleanly_to_password() {
        let (coord, rx) = make_coord();

        coord.spawn_fingerprint(FingerprintBackend::Disabled, "alice".to_owned());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            AuthEvent::FingerprintUnavailable
        );
        assert_eq!(coord.winner(), None);

        coord.spawn_password(
            Backend::Demo,
            "alice".to_owned(),
            Zeroizing::new("demo".to_owned()),
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            AuthEvent::Unlocked(AuthMethod::Password)
        );
    }

    #[test]
    fn detect_fingerprint_backend_checks_pam_service_file() {
        let dir =
            std::env::temp_dir().join(format!("conchy-lock-fprint-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(
            FingerprintBackend::detect_in(&dir),
            FingerprintBackend::Disabled
        );

        std::fs::write(
            dir.join(PAM_FINGERPRINT_SERVICE),
            "auth required pam_fprintd.so\n",
        )
        .unwrap();
        assert_eq!(
            FingerprintBackend::detect_in(&dir),
            FingerprintBackend::Pam {
                service: PAM_FINGERPRINT_SERVICE.to_owned(),
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_all_suppresses_late_results_from_both_branches() {
        let (coord, rx) = make_coord();
        coord.cancel_all();

        coord.spawn_fingerprint_with(|cancel, _| {
            assert!(cancel.is_cancelled());
            FingerprintOutcome::Matched
        });
        coord.spawn_password_with(|cancel| {
            assert!(cancel.is_cancelled());
            PasswordOutcome::Ok
        });

        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(coord.winner(), None);
    }
}
