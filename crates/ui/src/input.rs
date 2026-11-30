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
}
