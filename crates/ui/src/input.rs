//! Password input state machine, zeroized secret buffer, and UI state.
//!
//! Shared between `conchy-lock` and `conchy-greet` so both get identical
//! dot-pop timing, failure shake/attempt counters, Caps Lock indicator state,
//! and secure password zeroization without duplicating input logic.

use std::time::{Duration, Instant};

use zeroize::Zeroizing;

/// Authentication / UI feedback phase.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Checking,
    Failed,
    Success,
}

/// Visual tone for a non-blocking status hint shown below the password pill.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HintTone {
    /// Subtle informational hint (e.g. active fingerprint prompt).
    Info,
    /// Non-fatal warning hint (e.g. fingerprint mismatch while password remains usable).
    Warn,
}

/// Optional status hint rendered below the password pill when no error/Caps Lock banner is shown.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StatusHint {
    pub text: String,
    pub tone: HintTone,
}

impl StatusHint {
    /// Creates a subtle informational hint.
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: HintTone::Info,
        }
    }

    /// Creates a non-fatal warning hint.
    pub fn warn(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: HintTone::Warn,
        }
    }
}

/// Snapshot of UI state rendered by [`crate::Scene`].
#[derive(Clone, Debug)]
pub struct UiState {
    pub time: String,
    pub date: String,
    pub len: usize,
    pub phase: Phase,
    pub caps: bool,
    pub attempts: u32,
    pub message: Option<String>,
    /// Optional subtle status hint (e.g. active fingerprint sensor prompt or mismatch notice).
    pub hint: Option<StatusHint>,
    /// Optional session name chip (used by greeters such as `conchy-greet`).
    pub session: Option<String>,
    /// Optional active keyboard layout chip (used by greeters such as `conchy-greet`).
    pub keyboard_layout: Option<String>,
    pub started: Instant,
    pub phase_since: Instant,
    pub last_key: Instant,
}

impl UiState {
    /// Creates an initial `Idle` UI state at `now` with the given clock and date strings.
    pub fn new(time: String, date: String, now: Instant) -> Self {
        Self {
            time,
            date,
            len: 0,
            phase: Phase::Idle,
            caps: false,
            attempts: 0,
            message: None,
            hint: None,
            session: None,
            keyboard_layout: None,
            started: now,
            phase_since: now,
            last_key: now - Duration::from_secs(10),
        }
    }
}

/// Manages the zeroized password buffer together with its visual [`UiState`].
pub struct PasswordInput {
    password: Zeroizing<String>,
    ui: UiState,
}

impl PasswordInput {
    /// Creates a new empty password input state at `now`.
    pub fn new(time: String, date: String, now: Instant) -> Self {
        Self {
            password: Zeroizing::new(String::new()),
            ui: UiState::new(time, date, now),
        }
    }

    /// Returns an immutable view of the current [`UiState`].
    pub fn ui(&self) -> &UiState {
        &self.ui
    }

    /// Returns a mutable view of the [`UiState`] (for preview builders or greeter metadata).
    pub fn ui_mut(&mut self) -> &mut UiState {
        &mut self.ui
    }

    /// Returns `true` while authentication is in flight or has already succeeded.
    pub fn is_locked_for_input(&self) -> bool {
        matches!(self.ui.phase, Phase::Checking | Phase::Success)
    }

    /// Updates the displayed clock and date strings, returning `true` if either changed.
    pub fn set_clock(&mut self, time: String, date: String) -> bool {
        if self.ui.time != time || self.ui.date != date {
            self.ui.time = time;
            self.ui.date = date;
            true
        } else {
            false
        }
    }

    /// Updates Caps Lock state, returning `true` if it changed.
    pub fn set_caps(&mut self, caps: bool) -> bool {
        if self.ui.caps != caps {
            self.ui.caps = caps;
            true
        } else {
            false
        }
    }

    /// Updates the optional subtle status hint (e.g. fingerprint prompt/status),
    /// returning `true` if it changed.
    pub fn set_hint(&mut self, hint: Option<StatusHint>) -> bool {
        if self.ui.hint != hint {
            self.ui.hint = hint;
            true
        } else {
            false
        }
    }

    /// Transitions into [`Phase::Idle`] without counting a failed password attempt
    /// (used when a passwordless/fingerprint attempt falls back to password entry).
    pub fn cancel_checking(&mut self, now: Instant) {
        if self.ui.phase == Phase::Checking {
            self.ui.phase = Phase::Idle;
            self.ui.phase_since = now;
        }
    }

    /// Transitions into [`Phase::Checking`] for a passwordless/biometric attempt
    /// (when the password buffer is empty).
    ///
    /// Returns `true` if the transition occurred.
    pub fn begin_empty_submit(&mut self, now: Instant) -> bool {
        if self.is_locked_for_input() || !self.password.is_empty() {
            return false;
        }
        self.ui.phase = Phase::Checking;
        self.ui.phase_since = now;
        self.ui.message = None;
        true
    }

    /// Updates the optional session badge shown by greeters, returning `true` if it changed.
    pub fn set_session(&mut self, session: Option<String>) -> bool {
        if self.ui.session != session {
            self.ui.session = session;
            true
        } else {
            false
        }
    }

    /// Updates the optional keyboard layout badge shown by greeters, returning `true` if it changed.
    pub fn set_keyboard_layout(&mut self, layout: Option<String>) -> bool {
        if self.ui.keyboard_layout != layout {
            self.ui.keyboard_layout = layout;
            true
        } else {
            false
        }
    }

    /// Appends non-control UTF-8 characters to the password buffer.
    ///
    /// Returns `true` if at least one character was added and the UI should redraw.
    pub fn push_text(&mut self, text: &str, now: Instant) -> bool {
        if self.is_locked_for_input() {
            return false;
        }
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        self.password.push_str(&clean);
        self.ui.last_key = now;
        self.after_edit();
        true
    }

    /// Removes the last character from the password buffer.
    ///
    /// Returns `true` if the buffer changed and the UI should redraw.
    pub fn backspace(&mut self) -> bool {
        if self.is_locked_for_input() {
            return false;
        }
        if self.password.pop().is_some() {
            self.after_edit();
            true
        } else {
            false
        }
    }

    /// Clears the password buffer.
    ///
    /// Returns `true` if the buffer was non-empty and cleared.
    pub fn clear(&mut self) -> bool {
        if self.is_locked_for_input() || self.password.is_empty() {
            return false;
        }
        self.password.clear();
        self.after_edit();
        true
    }

    /// Transitions into [`Phase::Checking`] and extracts the zeroized password for verification.
    ///
    /// Returns `None` if input is empty or authentication is already in progress/succeeded.
    pub fn begin_submit(&mut self, now: Instant) -> Option<Zeroizing<String>> {
        if self.is_locked_for_input() || self.password.is_empty() {
            return None;
        }
        self.ui.phase = Phase::Checking;
        self.ui.phase_since = now;
        self.ui.message = None;
        Some(std::mem::take(&mut self.password))
    }

    /// Transitions into [`Phase::Success`] after authentication succeeds.
    pub fn finish_success(&mut self, now: Instant) {
        self.ui.phase = Phase::Success;
        self.ui.phase_since = now;
    }

    /// Transitions into [`Phase::Failed`], increments attempts, clears password length, and sets feedback message.
    pub fn finish_failure(&mut self, custom_message: Option<String>, now: Instant) {
        self.password.clear();
        self.ui.attempts += 1;
        self.ui.phase = Phase::Failed;
        self.ui.phase_since = now;
        self.ui.len = 0;
        self.ui.message = Some(custom_message.unwrap_or_else(|| {
            if self.ui.attempts > 1 {
                format!("Wrong password · {} attempts", self.ui.attempts)
            } else {
                "Wrong password".to_owned()
            }
        }));
    }

    fn after_edit(&mut self) {
        self.ui.len = self.password.chars().count();
        if self.ui.phase == Phase::Failed {
            self.ui.phase = Phase::Idle;
        }
        self.ui.message = None;
    }
}

/// Match the optional fingerprint step in the system PAM stack. Older
/// installations without the policy command keep their existing behavior.
pub fn password_only() -> bool {
    std::process::Command::new("/usr/bin/conchy-system")
        .arg("password-only")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_lifecycle_handles_typing_submit_failure_and_clear() {
        let t0 = Instant::now();
        let mut input = PasswordInput::new("12:00".into(), "Monday, 1 June".into(), t0);

        assert!(!input.push_text("\n\x03", t0));
        assert!(input.begin_submit(t0).is_none());

        assert!(input.push_text("ab", t0));
        assert!(input.push_text("c", t0));
        assert_eq!(input.ui().len, 3);
        assert!(input.backspace());
        assert_eq!(input.ui().len, 2);

        let pw = input.begin_submit(t0).expect("non-empty submit");
        assert_eq!(pw.as_str(), "ab");
        assert_eq!(input.ui().phase, Phase::Checking);
        assert!(!input.push_text("x", t0));
        assert!(!input.backspace());

        input.finish_failure(None, t0);
        assert_eq!(input.ui().phase, Phase::Failed);
        assert_eq!(input.ui().attempts, 1);
        assert_eq!(input.ui().len, 0);
        assert_eq!(input.ui().message.as_deref(), Some("Wrong password"));

        assert!(input.push_text("z", t0));
        assert_eq!(input.ui().phase, Phase::Idle);
        assert!(input.ui().message.is_none());
        assert!(input.clear());
        assert_eq!(input.ui().len, 0);

        let _ = input.push_text("ok", t0);
        let _ = input.begin_submit(t0);
        input.finish_failure(None, t0);
        assert_eq!(
            input.ui().message.as_deref(),
            Some("Wrong password · 2 attempts")
        );
    }

    #[test]
    fn hint_and_empty_submit_support_fingerprint_flow() {
        let t0 = Instant::now();
        let mut input = PasswordInput::new("12:00".into(), "Monday, 1 June".into(), t0);

        assert!(input.set_hint(Some(StatusHint::info("Touch fingerprint sensor"))));
        assert!(!input.set_hint(Some(StatusHint::info("Touch fingerprint sensor"))));
        assert_eq!(
            input.ui().hint,
            Some(StatusHint::info("Touch fingerprint sensor"))
        );

        assert!(input.begin_empty_submit(t0));
        assert_eq!(input.ui().phase, Phase::Checking);
        assert!(input.is_locked_for_input());

        // Cancelling checking (e.g. falling back to password entry) does not increment attempts.
        input.cancel_checking(t0);
        assert_eq!(input.ui().phase, Phase::Idle);
        assert_eq!(input.ui().attempts, 0);

        assert!(input.set_hint(Some(StatusHint::warn("Fingerprint did not match"))));
        assert!(input.set_hint(None));
        assert!(input.ui().hint.is_none());
    }
}
