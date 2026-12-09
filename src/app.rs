//! Wayland side: ext-session-lock surfaces (or one xdg window in `--demo`),
//! keyboard input, SHM buffers and the frame loop.

use std::{
    io::Write,
    os::unix::io::{FromRawFd, RawFd},
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{anyhow, Result};
use conchy_lock_ui::{
    background, clock_strings, render_error_xrgb, render_frame_xrgb, Background, LockConfig,
    Palette, PasswordInput, RgbaImage, Scene, StatusHint,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_registry, delegate_seat,
    delegate_session_lock, delegate_shm, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            channel::{self, Event as ChannelEvent},
            timer::{TimeoutAction, Timer},
            EventLoop, LoopHandle,
        },
        calloop_wayland_source::WaylandSource,
        client::{
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface},
            Connection, QueueHandle,
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        Capability, SeatHandler, SeatState,
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};

use crate::auth::{AuthEvent, AuthRaceCoordinator, Backend, FingerprintBackend};

pub struct Options {
    pub demo: bool,
    pub wallpaper: Option<std::path::PathBuf>,
    pub ready_fd: Option<std::os::unix::io::RawFd>,
    pub error_dialog: Option<(String, String)>,
}

enum Kind {
    Lock(#[allow(dead_code)] SessionLockSurface),
    Window(#[allow(dead_code)] Window),
}

struct Surf {
    wl: wl_surface::WlSurface,
    _kind: Kind,
    output: Option<wl_output::WlOutput>,
    /// logical size, 0 until the first configure
    size: (u32, u32),
    scale: i32,
    pool: Option<SlotPool>,
    bg: Option<Rc<Background>>,
    frame_pending: bool,
    dirty: bool,
}

pub struct App {
    conn: Connection,
    qh: QueueHandle<App>,
    loop_handle: LoopHandle<'static, App>,

    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    compositor: CompositorState,
    lock_state: Option<SessionLockState>,
    xdg: Option<XdgShell>,
    session_lock: Option<SessionLock>,
    keyboard: Option<wl_keyboard::WlKeyboard>,

    surfs: Vec<Surf>,

    cfg: LockConfig,
    pal: Palette,
    wallpaper: Option<RgbaImage>,
    scene: Scene,

    input: PasswordInput,
    user: String,
    backend: Backend,
    fingerprint_backend: FingerprintBackend,
    auth: AuthRaceCoordinator,

    locked: bool,
    ready_fd: Option<std::os::unix::io::RawFd>,
    error_dialog: Option<(String, String)>,
    exit: bool,
    exit_error: Option<String>,
}

pub fn run(opts: Options) -> Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();
    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| anyhow!("wayland source: {e}"))?;

    let mut cfg = LockConfig::load();
    if let Some(w) = opts.wallpaper {
        cfg.wallpaper = Some(w);
    }
    let pal = Palette::load();
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".into());
    let wallpaper = background::load_wallpaper(&cfg);

    let (auth_tx, auth_rx) = channel::channel::<AuthEvent>();
    loop_handle
        .insert_source(auth_rx, |ev, _, app| {
            if let ChannelEvent::Msg(r) = ev {
                app.on_auth(r);
            }
        })
        .map_err(|e| anyhow!("auth channel: {e}"))?;
    let auth = AuthRaceCoordinator::new(move |ev| {
        let _ = auth_tx.send(ev);
    });

    // Clock: wake every second, redraw only when the minute text changed.
    loop_handle
        .insert_source(Timer::from_duration(Duration::from_secs(1)), |_, _, app| {
            app.tick();
            TimeoutAction::ToDuration(Duration::from_secs(1))
        })
        .map_err(|e| anyhow!("timer: {e}"))?;

    let now = Instant::now();
    let (time, date) = clock_strings();
    let mut app = App {
        conn: conn.clone(),
        qh: qh.clone(),
        loop_handle: loop_handle.clone(),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh)?,
        compositor: CompositorState::bind(&globals, &qh)?,
        lock_state: None,
        xdg: None,
        session_lock: None,
        keyboard: None,
        surfs: Vec::new(),
        scene: Scene::new(pal.clone(), user.clone()),
        cfg,
        pal,
        wallpaper,
        input: PasswordInput::new(time, date, now),
        user,
        backend: if opts.demo || opts.error_dialog.is_some() {
            Backend::Demo
        } else {
            Backend::pam()
        },
        fingerprint_backend: if opts.demo || opts.error_dialog.is_some() {
            FingerprintBackend::Disabled
        } else {
            FingerprintBackend::detect()
        },
        auth,
        locked: false,
        ready_fd: opts.ready_fd,
        error_dialog: opts.error_dialog.clone(),
        exit: false,
        exit_error: None,
    };

    // Let outputs/seats announce themselves before we lock.
    event_loop.dispatch(Duration::from_millis(50), &mut app)?;
    event_loop.dispatch(Duration::from_millis(50), &mut app)?;

    if let Some((title, _)) = opts.error_dialog {
        app.xdg = Some(XdgShell::bind(&globals, &qh).map_err(|e| anyhow!("xdg_shell: {e}"))?);
        app.create_error_window(&title);
    } else if opts.demo {
        app.xdg = Some(XdgShell::bind(&globals, &qh).map_err(|e| anyhow!("xdg_shell: {e}"))?);
        app.create_demo_window();
    } else {
        let state = SessionLockState::new(&globals, &qh);
        let lock = state
            .lock(&qh)
            .map_err(|e| anyhow!("compositor has no ext-session-lock: {e}"))?;
        app.lock_state = Some(state);
        app.session_lock = Some(lock);
        // Create surfaces right away: the compositor only confirms `locked`
        // once every output shows one of ours.
        let outs: Vec<_> = app.outputs.outputs().collect();
        for o in outs {
            app.create_lock_surface(o);
        }
        app.start_fingerprint_auth();
    }

    app.draw_dirty();
    while !app.exit {
        event_loop.dispatch(None, &mut app)?;
        app.draw_dirty();
    }
    conn.flush().ok();

    match app.exit_error {
        Some(e) => Err(anyhow!(e)),
        None => Ok(()),
    }
}

impl App {
    fn create_lock_surface(&mut self, output: wl_output::WlOutput) {
        let Some(lock) = &self.session_lock else {
            return;
        };
        if self
            .surfs
            .iter()
            .any(|s| s.output.as_ref() == Some(&output))
        {
            return;
        }
        let wl = self.compositor.create_surface(&self.qh);
        let scale = self
            .outputs
            .info(&output)
            .map(|i| i.scale_factor)
            .unwrap_or(1)
            .max(1);
        let ls = lock.create_lock_surface(wl.clone(), &output, &self.qh);
        wl.set_buffer_scale(scale);
        self.surfs.push(Surf {
            wl,
            _kind: Kind::Lock(ls),
            output: Some(output),
            size: (0, 0),
            scale,
            pool: None,
            bg: None,
            frame_pending: false,
            dirty: false,
        });
    }

    fn create_error_window(&mut self, title: &str) {
        let Some(xdg) = &self.xdg else { return };
        let wl = self.compositor.create_surface(&self.qh);
        let window = xdg.create_window(wl.clone(), WindowDecorations::ServerDefault, &self.qh);
        window.set_title(title);
        window.set_app_id("org.conchy.error-dialog");
        window.set_min_size(Some((560, 280)));
        window.set_max_size(Some((760, 480)));
        window.commit();
        self.surfs.push(Surf {
            wl,
            _kind: Kind::Window(window),
            output: None,
            size: (0, 0),
            scale: 1,
            pool: None,
            bg: None,
            frame_pending: false,
            dirty: false,
        });
    }

    fn create_demo_window(&mut self) {
        let Some(xdg) = &self.xdg else { return };
        let wl = self.compositor.create_surface(&self.qh);
        let window = xdg.create_window(wl.clone(), WindowDecorations::ServerDefault, &self.qh);
        window.set_title("conchy-lock (demo — password: demo)");
        window.set_app_id("org.conchy.lock.demo");
        window.set_min_size(Some((800, 600)));
        window.commit();
        self.surfs.push(Surf {
            wl,
            _kind: Kind::Window(window),
            output: None,
            size: (0, 0),
            scale: 1,
            pool: None,
            bg: None,
            frame_pending: false,
            dirty: false,
        });
    }

    fn idx(&self, wl: &wl_surface::WlSurface) -> Option<usize> {
        self.surfs.iter().position(|s| &s.wl == wl)
    }

    fn tick(&mut self) {
        let (time, date) = clock_strings();
        if self.input.set_clock(time, date) {
            self.redraw_all();
        }
    }

    fn redraw_all(&mut self) {
        for i in 0..self.surfs.len() {
            self.request_draw(i);
        }
    }

    /// Queue a redraw for surface `i`; actual drawing runs after `dispatch`
    /// returns so SCTK finishes emitting `xdg_surface.ack_configure` first.
    fn request_draw(&mut self, i: usize) {
        self.surfs[i].dirty = true;
    }

    fn draw_dirty(&mut self) {
        let mut drew = false;
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if s.dirty && s.size.0 > 0 && !s.frame_pending {
                self.draw(i);
                drew = true;
            }
        }
        if drew {
            let _ = self.conn.flush();
        }
    }

    fn draw(&mut self, i: usize) {
        let now = Instant::now();
        let (lw, lh, scale) = {
            let s = &self.surfs[i];
            (s.size.0, s.size.1, s.scale.max(1) as u32)
        };
        let (pw, ph) = (lw * scale, lh * scale);
        if pw == 0 || ph == 0 {
            return;
        }

        if let Some((ref title, ref message)) = self.error_dialog {
            let s = &mut self.surfs[i];
            let pool = s.pool.get_or_insert_with(|| {
                SlotPool::new((pw * ph * 4) as usize * 2, &self.shm).expect("shm pool")
            });
            let stride = pw as i32 * 4;
            let Ok((buffer, canvas)) =
                pool.create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Xrgb8888)
            else {
                tracing::warn!("shm buffer allocation failed");
                return;
            };
            if let Err(e) = render_error_xrgb(canvas, pw, ph, scale, title, message, &self.pal) {
                tracing::warn!("error dialog render failed: {e}");
                return;
            }
            s.wl.set_buffer_scale(s.scale);
            s.wl.damage_buffer(0, 0, pw as i32, ph as i32);
            s.dirty = false;
            if buffer.attach_to(&s.wl).is_err() {
                tracing::warn!("attach failed");
            }
            s.wl.commit();
            return;
        }

        // Background: built lazily, cached per (physical) size.
        let stale = self.surfs[i]
            .bg
            .as_ref()
            .is_none_or(|b| b.width != pw || b.height != ph);
        if stale {
            let bg = background::build(
                self.wallpaper.as_ref(),
                pw,
                ph,
                scale as f32,
                &self.cfg,
                &self.pal,
            );
            self.surfs[i].bg = Some(Rc::new(bg));
        }
        let bg = self.surfs[i].bg.clone().unwrap();

        let s = &mut self.surfs[i];
        let pool = s.pool.get_or_insert_with(|| {
            SlotPool::new((pw * ph * 4) as usize * 2, &self.shm).expect("shm pool")
        });
        let stride = pw as i32 * 4;
        let Ok((buffer, canvas)) =
            pool.create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Xrgb8888)
        else {
            tracing::warn!("shm buffer allocation failed");
            return;
        };

        let animating =
            match render_frame_xrgb(&bg, &mut self.scene, self.input.ui(), scale, now, canvas) {
                Ok(anim) => anim,
                Err(e) => {
                    tracing::warn!("frame render failed: {e}");
                    return;
                }
            };

        s.wl.set_buffer_scale(s.scale);
        s.wl.damage_buffer(0, 0, pw as i32, ph as i32);
        if animating {
            s.wl.frame(&self.qh, s.wl.clone());
            s.frame_pending = true;
        }
        s.dirty = false;
        if buffer.attach_to(&s.wl).is_err() {
            tracing::warn!("attach failed");
        }
        s.wl.commit();
    }

    // ---------------------------------------------------------------- input

    fn handle_key(&mut self, ev: KeyEvent) {
        if self.error_dialog.is_some() {
            if matches!(
                ev.keysym,
                Keysym::Return | Keysym::KP_Enter | Keysym::Escape | Keysym::q | Keysym::Q
            ) {
                self.exit = true;
            }
            return;
        }
        if self.input.is_locked_for_input() {
            return;
        }
        match ev.keysym {
            Keysym::Return | Keysym::KP_Enter => self.submit(),
            Keysym::BackSpace => {
                if self.input.backspace() {
                    self.redraw_all();
                }
            }
            Keysym::Escape => {
                if self.input.clear() {
                    self.redraw_all();
                }
            }
            _ => {
                if let Some(text) = ev.utf8 {
                    if self.input.push_text(&text, Instant::now()) {
                        self.redraw_all();
                    }
                }
            }
        }
    }

    fn start_fingerprint_auth(&mut self) {
        if matches!(self.fingerprint_backend, FingerprintBackend::Pam { .. }) {
            self.input
                .set_hint(Some(StatusHint::info("Touch fingerprint sensor")));
            self.auth
                .spawn_fingerprint(self.fingerprint_backend.clone(), self.user.clone());
        }
    }

    fn submit(&mut self) {
        let Some(pw) = self.input.begin_submit(Instant::now()) else {
            return;
        };
        self.auth
            .spawn_password(self.backend.clone(), self.user.clone(), pw);
        self.redraw_all();
    }

    fn on_auth(&mut self, ev: AuthEvent) {
        let now = Instant::now();
        match ev {
            AuthEvent::Unlocked(method) => {
                tracing::info!("session unlocked via {method:?}");
                self.input.set_hint(None);
                self.input.finish_success(now);
                self.redraw_all();
                self.unlock_and_exit();
            }
            AuthEvent::PasswordDenied => {
                self.input.finish_failure(None, now);
                self.redraw_all();
            }
            AuthEvent::PasswordError(e) => {
                tracing::error!("PAM error: {e}");
                self.input.finish_failure(None, now);
                self.redraw_all();
            }
            AuthEvent::FingerprintPrompt(msg) => {
                if self.input.set_hint(Some(StatusHint::info(msg))) {
                    self.redraw_all();
                }
            }
            AuthEvent::FingerprintNoMatch(msg) => {
                if self.input.set_hint(Some(StatusHint::warn(msg))) {
                    self.redraw_all();
                }
            }
            AuthEvent::FingerprintUnavailable => {
                if self.input.set_hint(None) {
                    self.redraw_all();
                }
            }
        }
    }

    fn unlock_and_exit(&mut self) {
        self.auth.cancel_all();
        if let Some(lock) = self.session_lock.take() {
            lock.unlock();
            // Make sure the unlock request actually reaches the compositor
            // before we exit, otherwise the session stays locked.
            let _ = self.conn.roundtrip();
        }
        self.exit = true;
    }
}

// ------------------------------------------------------------------ traits --

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if let Some(i) = self.idx(surface) {
            self.surfs[i].scale = new_factor.max(1);
            self.surfs[i].bg = None;
            self.request_draw(i);
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(i) = self.idx(surface) {
            self.surfs[i].frame_pending = false;
            self.surfs[i].dirty = true;
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        // Hot-plugged monitor while locked: cover it immediately.
        self.create_lock_surface(output);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.surfs.retain(|s| s.output.as_ref() != Some(&output));
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        tracing::info!("session locked");
        self.locked = true;
        send_ready_signal(&mut self.ready_fd);
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.auth.cancel_all();
        self.exit_error = Some(if self.locked {
            "session lock was terminated by the compositor".into()
        } else {
            "compositor refused the session lock (is another locker running?)".into()
        });
        self.exit = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _serial: u32,
    ) {
        let wl = surface.wl_surface().clone();
        if let Some(i) = self.idx(&wl) {
            self.surfs[i].size = configure.new_size;
            self.surfs[i].bg = None;
            self.request_draw(i);
        }
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.auth.cancel_all();
        self.exit = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let (def_w, def_h) = if self.error_dialog.is_some() {
            (640, 360)
        } else {
            (1280, 800)
        };
        let w = configure.new_size.0.map_or(def_w, |v| v.get());
        let h = configure.new_size.1.map_or(def_h, |v| v.get());
        if let Some(i) = self.idx(window.wl_surface()) {
            self.surfs[i].size = (w, h);
            self.surfs[i].bg = None;
            self.request_draw(i);
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            match self.seats.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|app: &mut App, _kbd, ev| app.handle_key(ev)),
            ) {
                Ok(kb) => self.keyboard = Some(kb),
                Err(e) => tracing::error!("keyboard: {e}"),
            }
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        cap: Capability,
    ) {
        if cap == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        ev: KeyEvent,
    ) {
        self.handle_key(ev);
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        ev: KeyEvent,
    ) {
        self.handle_key(ev);
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        if self.input.set_caps(m.caps_lock) {
            self.redraw_all();
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_session_lock!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);

fn send_ready_signal(ready_fd: &mut Option<RawFd>) {
    let Some(fd) = ready_fd.take() else {
        return;
    };
    if fd < 0 {
        tracing::warn!("ignoring invalid ready fd {fd}");
        return;
    }
    // SAFETY: `--ready-fd` / `CONCHY_LOCK_READY_FD` transfers ownership of an
    // inherited writable pipe or socket fd used solely to emit `READY=1\n`.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let _ = file.write_all(b"READY=1\n");
    let _ = file.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::io::IntoRawFd;

    #[test]
    fn send_ready_signal_writes_ready_and_closes_fd() {
        let (mut reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut fd = Some(writer.into_raw_fd());
        send_ready_signal(&mut fd);
        assert!(fd.is_none());

        let mut buf = String::new();
        reader.read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "READY=1\n");
    }
}
