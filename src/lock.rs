//! `rillway lock`: covers all monitors until the password was entered or `loginctl` unlocks the
//! session.
//!
//! The compositor keeps the session locked even if this program crashes. A supervisor then
//! starts the lock screen again, so that there is always a way to unlock.

use std::{
    collections::HashMap,
    env,
    error::Error,
    fs::{File, TryLockError},
    path::PathBuf,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

use calloop::{
    EventLoop, LoopHandle,
    channel::{self, Event as ChannelEvent},
};
use calloop_wayland_source::WaylandSource;
use chrono::Local;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
};
use wayland_client::{
    Connection, QueueHandle, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
};
use zeroize::Zeroizing;

use crate::{
    auth::{self, Password, User, Verdict},
    config::{self, Config, Settings},
    fingerprint::{self, Event as FingerEvent, Finger},
    guard,
    launcher::Key,
    lock_gl::{Layer, Painter, Scene},
    lock_scene::{LOCK_TIME, Layout, Pose, UNLOCK_TIME},
    lock_ui::{self, Desktop, Facts, Music, Panels, Photographer, Studio},
    logind::{Session, Signal},
    media,
    panel::ANIMATION_STEP,
    sounds::{self, Sound},
    system,
    wallpaper::pixel_size,
    wallpaper_gl::{Renderer, Target, Texture},
};

pub(crate) const SCREEN_ARGUMENT: &str = "lock-screen";
/// Follows after a crash, when the session is locked already.
pub(crate) const AGAIN_ARGUMENT: &str = "again";
/// The exit code if the compositor does not allow to lock the session.
const REFUSED: i32 = 2;
const MAX_CRASHES: u32 = 20;
/// Crashes after this time have nothing to do with the previous ones.
const STABLE_TIME: Duration = Duration::from_secs(10);
/// In bytes. Growing the text would leave copies of it in the memory.
const MAX_PASSWORD: usize = 512;
/// The grid and the warnings move in steps, because redrawing at the rate of a fast screen is
/// expensive.
const MOTION_STEP: Duration = Duration::from_millis(33);
/// The symbol for fingerprints pulses more slowly, because the processor draws it.
const PULSE_STEP: Duration = Duration::from_millis(100);
const PULSE_TIME: Duration = Duration::from_millis(2400);
/// How long a problem with a finger is shown.
const FINGER_HINT_TIME: Duration = Duration::from_millis(2500);
/// How long a frame gets to appear before the session is unlocked.
const LAST_FRAME: Duration = Duration::from_millis(40);

/// Keeps the lock screen running until the session is unlocked.
pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let runtime = env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let display = env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    let name = format!("rillway-lock-{}", display.replace('/', "-"));
    let guard = File::create(PathBuf::from(runtime).join(name))?;
    match guard.try_lock() {
        Ok(()) => {}
        // The session is locked already.
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    let program = guard::own_program()?;
    let mut crashes = 0;
    loop {
        let start = Instant::now();
        let status = Command::new(&program)
            .arg(SCREEN_ARGUMENT)
            .args((crashes > 0).then_some(AGAIN_ARGUMENT))
            // Nobody else can lock while this file is open, even if only the child is left.
            .stdin(guard.try_clone()?)
            .status()?;
        if status.success() {
            return Ok(());
        }
        if status.code() == Some(REFUSED) {
            return Err("the compositor did not lock the session".into());
        }
        crashes = if start.elapsed() > STABLE_TIME {
            1
        } else {
            crashes + 1
        };
        if crashes == MAX_CRASHES {
            return Err(format!("the lock screen keeps stopping with {status}").into());
        }
        eprintln!("rillway: the lock screen stopped with {status} and starts again");
        thread::sleep(Duration::from_millis(150) * crashes);
    }
}

/// Shows the lock screen. Only returns if something goes wrong. `is_locked` tells whether the
/// desktop is hidden already.
pub(crate) fn run_screen(is_locked: bool) -> Result<(), Box<dyn Error>> {
    let settings = config::config_home().map_or_else(Settings::default, |directory| {
        Config::load(directory.join("rillway")).settings().clone()
    });
    let user = User::current()?;
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<Locker> = EventLoop::try_new()?;

    let (verdicts, verdict_source) = channel::channel();
    let passwords = auth::start(&user, move |verdict| verdicts.send(verdict).is_ok())?;
    let (snapshots, snapshot_source) = channel::channel();
    // Only stops reading the state of the computer when it is dropped.
    let _actions = system::start(move |snapshot| snapshots.send(snapshot).is_ok())?;
    let (signals, signal_source) = channel::channel();
    // Listens before locking, so that no signal is missed.
    let session = Session::find()
        .and_then(|session| {
            let received = session.signals()?;
            Ok((session, received))
        })
        .inspect_err(|error| eprintln!("rillway: loginctl cannot unlock the screen: {error}"))
        .ok()
        .map(|(session, received)| {
            let forward = move || {
                for signal in received {
                    if signals.send(signal).is_err() {
                        return;
                    }
                }
            };
            thread::Builder::new()
                .name("session".into())
                .spawn(forward)
                .map(|_| session)
        })
        .transpose()?;

    let (fingers, finger_source) = channel::channel();
    let finger_events = if settings.lock.fingerprint {
        Some(fingerprint::start(move |finger| {
            fingers.send(finger).is_ok()
        })?)
    } else {
        None
    };

    let (media_updates, media_source) = channel::channel();
    // If a strange picture was the reason for a crash, it must not cause another one.
    let _media_requests = if settings.lock.music && !is_locked {
        let requests = media::start(move |update| media_updates.send(update).is_ok())?;
        requests.send(media::Request::LoadArtwork)?;
        // The players are only followed until this is dropped.
        Some(requests)
    } else {
        None
    };

    let studio = Studio::new(&settings)?;
    let renderer = Renderer::new(&connection)?;
    let painter = Painter::new(&renderer, studio.colors()?)?;
    let now = Local::now();
    let mut locker = Locker {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        viewporter: globals.bind(&qh, 1..=1, ())?,
        lock_state: SessionLockState::new(&globals, &qh),
        qh,
        loop_handle: event_loop.handle(),
        keyboard: None,
        pointer: None,
        is_ctrl_pressed: false,
        lock: None,
        known_outputs: Vec::new(),
        screens: Vec::new(),
        desktops: HashMap::new(),
        studio,
        painter,
        panels: Panels::new(user, &settings.lock.picture),
        settings,
        session,
        passwords,
        finger_events,
        finger_changed: Instant::now(),
        password: empty_password(),
        facts: Facts {
            now,
            since: now,
            ..Facts::default()
        },
        stage: Stage::Waiting,
        was_locked: is_locked,
        start: Instant::now(),
        motion_step: 0,
        failure: None,
        renderer,
        connection: connection.clone(),
    };
    // The names of the monitors arrive after the monitors.
    queue.roundtrip(&mut locker)?;
    queue.roundtrip(&mut locker)?;

    let handle = event_loop.handle();
    handle
        .insert_source(
            verdict_source,
            |event, _, locker: &mut Locker| match event {
                ChannelEvent::Msg(verdict) => locker.judge(verdict),
                // Nobody could unlock the session anymore. Starting again helps.
                ChannelEvent::Closed => locker.fail("passwords cannot be checked anymore"),
            },
        )
        .map_err(|error| error.error)?;
    handle
        .insert_source(snapshot_source, |event, _, locker: &mut Locker| {
            if let ChannelEvent::Msg(snapshot) = event {
                locker.facts.tiles = lock_ui::tiles(&snapshot);
                locker.panels.show(&locker.facts);
            }
        })
        .map_err(|error| error.error)?;
    handle
        .insert_source(signal_source, |event, _, locker: &mut Locker| {
            if let ChannelEvent::Msg(signal) = event {
                locker.handle_signal(signal);
            }
        })
        .map_err(|error| error.error)?;
    handle
        .insert_source(finger_source, |event, _, locker: &mut Locker| {
            if let ChannelEvent::Msg(finger) = event {
                locker.show_finger(finger);
            }
        })
        .map_err(|error| error.error)?;
    handle
        .insert_source(media_source, |event, _, locker: &mut Locker| match event {
            ChannelEvent::Msg(media::Update::Players(players)) => {
                locker.facts.music = Music::find(&players, locker.facts.music.as_ref());
                locker.panels.show(&locker.facts);
            }
            ChannelEvent::Msg(media::Update::Artwork(cover)) => locker.panels.show_cover(cover),
            ChannelEvent::Closed => {}
        })
        .map_err(|error| error.error)?;
    WaylandSource::new(connection, queue)
        .insert(handle)
        .map_err(|error| error.error)?;

    locker.lock(is_locked)?;
    loop {
        event_loop.dispatch(locker.time_to_wait(), &mut locker)?;
        if let Some(failure) = locker.failure.take() {
            return Err(failure.into());
        }
        locker.update()?;
        if locker.is_finished() {
            locker.finish()?;
        }
    }
}

fn empty_password() -> Password {
    Zeroizing::new(String::with_capacity(MAX_PASSWORD))
}

/// Ends the lock screen without any cleanup. A crash in there would make the supervisor lock
/// the session again.
fn exit() -> ! {
    // SAFETY: Nothing has to be written or removed, and the system releases everything else.
    unsafe { libc::_exit(0) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// The compositor has yet to confirm that nothing else is visible.
    Waiting,
    Locking(Instant),
    /// Contains how far the lock screen was there.
    Unlocking(Instant, f32),
}

impl Stage {
    /// From 0 (the desktop) to 1 (the lock screen).
    fn progress(self, now: Instant) -> f32 {
        let since = |start| now.saturating_duration_since(start);
        match self {
            Self::Waiting => 0.0,
            Self::Locking(start) => since(start).div_duration_f32(LOCK_TIME).min(1.0),
            Self::Unlocking(start, from) => {
                (from - since(start).div_duration_f32(UNLOCK_TIME)).max(0.0)
            }
        }
    }

    fn is_moving(self, now: Instant) -> bool {
        match self {
            Self::Waiting => false,
            Self::Locking(_) => self.progress(now) < 1.0,
            Self::Unlocking(..) => self.progress(now) > 0.0,
        }
    }
}

struct Locker {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    viewporter: WpViewporter,
    lock_state: SessionLockState,
    qh: QueueHandle<Self>,
    /// Repeats keys that are held down.
    loop_handle: LoopHandle<'static, Self>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    is_ctrl_pressed: bool,
    lock: Option<SessionLock>,
    known_outputs: Vec<wl_output::WlOutput>,
    screens: Vec<Screen>,
    /// By the name of the monitor.
    desktops: HashMap<String, Desktop>,
    studio: Studio,
    painter: Painter,
    panels: Panels,
    settings: Settings,
    session: Option<Session>,
    passwords: std::sync::mpsc::Sender<Password>,
    /// `None` if fingers do not matter.
    finger_events: Option<std::sync::mpsc::Sender<FingerEvent>>,
    finger_changed: Instant,
    password: Password,
    facts: Facts,
    stage: Stage,
    /// Whether another lock screen was there before.
    was_locked: bool,
    start: Instant,
    /// How often the grid and the warnings have moved.
    motion_step: u128,
    /// Why the lock screen has to be started again.
    failure: Option<String>,
    renderer: Renderer,
    /// Has to outlive the renderer.
    connection: Connection,
}

struct Screen {
    output: wl_output::WlOutput,
    monitor: String,
    surface: SessionLockSurface,
    viewport: WpViewport,
    /// Known once the compositor has sent the size.
    view: Option<View>,
    needs_frame: bool,
    frame_pending: bool,
}

struct View {
    target: Target,
    layout: Layout,
    layers: Vec<Layer>,
    labels: Vec<Texture>,
}

impl Locker {
    fn lock(&mut self, is_locked: bool) -> Result<(), Box<dyn Error>> {
        let monitors: Vec<String> = self
            .known_outputs
            .iter()
            .filter_map(|output| self.outputs.info(output)?.name)
            .collect();
        // Everything has to be ready before the desktop disappears.
        self.desktops = self.photographer().take(&monitors, is_locked);
        self.lock = Some(self.lock_state.lock(&self.qh)?);
        for output in self.known_outputs.clone() {
            self.add_screen(output);
        }
        Ok(())
    }

    fn photographer(&self) -> Photographer<'_> {
        Photographer {
            studio: &self.studio,
            renderer: &self.renderer,
            painter: &self.painter,
            settings: &self.settings,
            wallpapers: HashMap::new(),
        }
    }

    fn add_screen(&mut self, output: wl_output::WlOutput) {
        let Some(lock) = &self.lock else {
            return;
        };
        let monitor = self
            .outputs
            .info(&output)
            .and_then(|info| info.name)
            .unwrap_or_default();
        let surface = self.compositor.create_surface(&self.qh);
        let viewport = self.viewporter.get_viewport(&surface, &self.qh, ());
        let surface = lock.create_lock_surface(surface, &output, &self.qh);
        self.screens.push(Screen {
            output,
            monitor,
            surface,
            viewport,
            view: None,
            needs_frame: true,
            frame_pending: false,
        });
    }

    fn remove_screen(&mut self, output: &wl_output::WlOutput) {
        self.known_outputs.retain(|known| known != output);
        let Some(index) = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
        else {
            return;
        };
        let screen = self.screens.remove(index);
        if let Some(view) = screen.view {
            self.renderer.destroy_target(view.target);
        }
        screen.viewport.destroy();
    }

    /// Arranges everything for the pixels of the monitor, whatever its scale is.
    fn resize(&mut self, index: usize, logical: (u32, u32)) -> Result<(), Box<dyn Error>> {
        let screen = &self.screens[index];
        let mode = self.outputs.info(&screen.output).and_then(|info| {
            let mode = info.modes.iter().find(|mode| mode.current)?;
            Some(mode.dimensions)
        });
        let monitor = screen.monitor.clone();
        if !self.desktops.contains_key(&monitor) {
            let desktop = self.photographer().wallpaper(&monitor);
            self.desktops.insert(monitor.clone(), desktop);
        }
        let desktop = &self.desktops[&monitor];
        let points = (logical.0 as i32, logical.1 as i32);
        let pixels = mode.map_or(points, |mode| pixel_size(logical, mode));
        let scale = pixels.0 as f32 / points.0.max(1) as f32;
        let layout = Layout::new(pixels, scale, desktop.names.len());
        let labels = self
            .studio
            .labels(&self.renderer, &desktop.names, layout.unit)?;
        self.panels.add(&self.studio, layout.unit, &self.facts)?;

        let screen = &mut self.screens[index];
        screen.viewport.set_destination(points.0, points.1);
        let target = match screen.view.take() {
            Some(mut view) => {
                self.renderer.resize(&mut view.target, pixels);
                view.target
            }
            None => {
                let surface = screen.surface.wl_surface();
                self.renderer.create_target(surface, pixels)?
            }
        };
        screen.view = Some(View {
            target,
            layout,
            layers: desktop.layers(pixels),
            labels,
        });
        screen.needs_frame = true;
        Ok(())
    }

    /// Until when nothing changes on its own.
    fn time_to_wait(&self) -> Option<Duration> {
        let is_animated = matches!(self.stage, Stage::Unlocking(..)) || self.panels.is_moving();
        if is_animated {
            return Some(ANIMATION_STEP);
        }
        // Screens that are off do not ask for frames, so nothing has to move there.
        if self.screens.iter().any(|screen| !screen.frame_pending) {
            return Some(MOTION_STEP);
        }
        // The clock shows seconds.
        let past = Local::now().timestamp_subsec_millis() % 1000;
        Some(Duration::from_millis(u64::from(1000 - past) + 1))
    }

    /// Draws whatever has changed.
    fn update(&mut self) -> Result<(), Box<dyn Error>> {
        slint::platform::update_timers_and_animations();
        let time = Local::now();
        if time.timestamp() != self.facts.now.timestamp() {
            self.facts.now = time;
            self.panels.show(&self.facts);
        }
        self.update_finger();
        let has_changed = self.panels.update(&self.renderer)?;
        let now = Instant::now();
        let is_moving = self.stage.is_moving(now);
        let pose = Pose::new(self.stage.progress(now));
        let time = self.start.elapsed();
        let motion_step = time.as_millis() / MOTION_STEP.as_millis();
        let has_moved = motion_step != self.motion_step;
        self.motion_step = motion_step;
        for screen in &mut self.screens {
            let Some(view) = &screen.view else {
                continue;
            };
            screen.needs_frame |= has_changed || has_moved;
            if !screen.needs_frame || screen.frame_pending {
                continue;
            }
            // Nothing more is drawn until the screen has shown this. One that is off never does.
            let surface = screen.surface.wl_surface();
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
            screen.frame_pending = true;
            let scene = Scene {
                layout: &view.layout,
                pose,
                layers: &view.layers,
                labels: &view.labels,
                panel: self.panels.texture(view.layout.unit),
                time: time.as_secs_f32(),
                tick: (self.facts.now.timestamp_subsec_millis() / 45) as f32,
            };
            self.renderer
                .draw_with(&view.target, |size| self.painter.paint(size, &scene))?;
            // Also draws the end of the movement.
            screen.needs_frame = is_moving;
        }
        Ok(())
    }

    /// Lets the symbol pulse, and removes problems after a while.
    fn update_finger(&mut self) {
        let since = self.finger_changed.elapsed();
        let pulse = match self.facts.finger {
            Finger::Waiting => {
                let step = since.as_millis() / PULSE_STEP.as_millis();
                let turn = step as f32 * PULSE_STEP.div_duration_f32(PULSE_TIME);
                0.5 + 0.5 * (turn * std::f32::consts::TAU).cos()
            }
            Finger::Unclear(_) | Finger::Wrong if since > FINGER_HINT_TIME => {
                self.show_finger(Finger::Waiting);
                return;
            }
            _ => return,
        };
        if pulse != self.facts.pulse {
            self.facts.pulse = pulse;
            self.panels.show(&self.facts);
        }
    }

    fn show_finger(&mut self, finger: Finger) {
        if self.facts.is_accepted {
            return;
        }
        self.finger_changed = Instant::now();
        self.facts.finger = finger;
        // The hint about the finger takes its place.
        if finger == Finger::Wrong {
            self.facts.problem.clear();
        }
        self.panels.show(&self.facts);
        if finger == Finger::Accepted {
            self.unlock();
        }
    }

    fn handle_signal(&mut self, signal: Signal) {
        let event = match signal {
            Signal::Unlock => {
                self.unlock();
                return;
            }
            Signal::Sleep => FingerEvent::Sleep,
            Signal::Wake => FingerEvent::Wake,
            Signal::Lock => return,
        };
        if let Some(events) = &self.finger_events {
            // Nobody listens anymore after too many wrong fingers.
            let _ = events.send(event);
        }
    }

    fn redraw(&mut self) {
        for screen in &mut self.screens {
            screen.needs_frame = true;
        }
    }

    fn press_key(&mut self, event: &KeyEvent) {
        if self.facts.is_checking || self.facts.is_accepted {
            return;
        }
        let key = match event.keysym {
            Keysym::Escape => Some(Key::DeleteAll),
            symbol => Key::read(symbol, event.utf8.as_deref(), self.is_ctrl_pressed),
        };
        match key {
            // An empty one would only count as a failed attempt.
            Some(Key::Launch) if !self.password.is_empty() => {
                let password = std::mem::replace(&mut self.password, empty_password());
                self.facts.is_checking = true;
                self.facts.problem.clear();
                if self.passwords.send(password).is_err() {
                    self.fail("passwords cannot be checked anymore");
                }
            }
            Some(Key::Text(text)) if self.password.len() + text.len() > MAX_PASSWORD => {}
            Some(key) => key.edit(&mut self.password),
            None => {}
        }
        self.show_password();
    }

    fn show_password(&mut self) {
        self.facts.password_length = self.password.chars().count();
        self.panels.show(&self.facts);
    }

    fn judge(&mut self, verdict: Verdict) {
        if self.facts.is_accepted {
            // A finger was faster.
            return;
        }
        self.facts.is_checking = false;
        match verdict {
            Ok(()) => self.unlock(),
            Err(problem) => {
                self.facts.problem = problem;
                self.facts.failures += 1;
                self.panels.show(&self.facts);
            }
        }
    }

    /// Returns to the desktop. The session is unlocked at the end of the animation.
    fn unlock(&mut self) {
        if matches!(self.stage, Stage::Unlocking(..)) {
            return;
        }
        let now = Instant::now();
        self.stage = Stage::Unlocking(now, self.stage.progress(now));
        sounds::play(Sound::Unlock, &self.settings.lock);
        self.password = empty_password();
        self.facts.is_accepted = true;
        self.show_password();
        self.redraw();
    }

    fn is_finished(&self) -> bool {
        let Stage::Unlocking(start, _) = self.stage else {
            return false;
        };
        // Does not depend on frames, which screens that are off do not ask for.
        start.elapsed() >= UNLOCK_TIME + LAST_FRAME
            && self.lock.as_ref().is_some_and(SessionLock::is_locked)
    }

    fn finish(&mut self) -> Result<(), Box<dyn Error>> {
        if let Some(lock) = &self.lock {
            lock.unlock();
        }
        // The compositor would keep the session locked if it did not get the request.
        self.connection.roundtrip()?;
        self.end()
    }

    /// Tells the system that the session is not locked anymore.
    fn end(&self) -> ! {
        self.tell_session(false);
        exit()
    }

    fn tell_session(&self, is_locked: bool) {
        if let Some(session) = &self.session
            && let Err(error) = session.set_locked(is_locked)
        {
            eprintln!("rillway: could not tell the system about the lock: {error}");
        }
    }

    fn play_lock_sound(&self) {
        // Only the animation is repeated after a crash. Going to sleep would interrupt the
        // sound, and the rest of it would follow when the computer wakes up.
        let is_unwanted = self.was_locked
            || self
                .session
                .as_ref()
                .is_some_and(|session| session.is_going_to_sleep().unwrap_or(false));
        if !is_unwanted {
            sounds::play(Sound::Lock, &self.settings.lock);
        }
    }

    fn fail(&mut self, reason: &str) {
        self.failure.get_or_insert_with(|| reason.into());
    }
}

impl SessionLockHandler for Locker {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.tell_session(true);
        if self.stage == Stage::Waiting {
            self.play_lock_sound();
            self.stage = Stage::Locking(Instant::now());
        }
        self.redraw();
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, lock: SessionLock) {
        if lock.is_locked() {
            // The compositor has unlocked the session.
            self.end();
        }
        process::exit(REFUSED);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let index = self
            .screens
            .iter()
            .position(|screen| screen.surface.wl_surface() == surface.wl_surface());
        if let Some(index) = index
            && let Err(error) = self.resize(index, configure.new_size)
        {
            self.fail(&format!("a monitor stays empty: {error}"));
        }
    }
}

impl CompositorHandler for Locker {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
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
        for screen in &mut self.screens {
            if screen.surface.wl_surface() == surface {
                screen.frame_pending = false;
            }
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

impl OutputHandler for Locker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.known_outputs.push(output.clone());
        // Only has an effect while the session is locked.
        self.add_screen(output);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.remove_screen(&output);
    }
}

impl SeatHandler for Locker {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer if self.pointer.is_none() => {
                self.pointer = self
                    .seats
                    .get_pointer(qh, &seat)
                    .inspect_err(|error| eprintln!("rillway: the pointer stays visible: {error}"))
                    .ok();
            }
            Capability::Keyboard if self.keyboard.is_none() => {
                let keyboard = self.seats.get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.loop_handle.clone(),
                    Box::new(|locker: &mut Self, _, event| locker.press_key(&event)),
                );
                match keyboard {
                    Ok(keyboard) => self.keyboard = Some(keyboard),
                    Err(error) => self.fail(&format!("the keyboard is unavailable: {error}")),
                }
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer => {
                if let Some(pointer) = self.pointer.take() {
                    pointer.release();
                }
            }
            Capability::Keyboard => {
                if let Some(keyboard) = self.keyboard.take() {
                    keyboard.release();
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Locker {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            // There is nothing to click.
            if let PointerEventKind::Enter { serial } = event.kind {
                pointer.set_cursor(serial, None, 0, 0);
            }
        }
    }
}

impl KeyboardHandler for Locker {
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
        event: KeyEvent,
    ) {
        Locker::press_key(self, &event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
        // The keyboard was created with a callback for this.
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
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.is_ctrl_pressed = modifiers.ctrl;
        if self.facts.caps_lock != modifiers.caps_lock {
            self.facts.caps_lock = modifiers.caps_lock;
            self.panels.show(&self.facts);
        }
    }
}

impl ProvidesRegistryState for Locker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

delegate_dispatch2!(Locker);
delegate_registry!(Locker);
delegate_noop!(Locker: ignore WpViewporter);
delegate_noop!(Locker: ignore WpViewport);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocking_starts_from_where_the_animation_is() {
        let start = Instant::now();
        let after = |time: Duration| start + time;
        assert_eq!(Stage::Waiting.progress(start), 0.0);
        let locking = Stage::Locking(start);
        assert_eq!(locking.progress(start), 0.0);
        assert!(locking.is_moving(after(LOCK_TIME / 2)));
        assert_eq!(locking.progress(after(LOCK_TIME * 2)), 1.0);
        assert!(!locking.is_moving(after(LOCK_TIME * 2)));

        let half = locking.progress(after(LOCK_TIME / 2));
        let unlocking = Stage::Unlocking(start, half);
        assert_eq!(unlocking.progress(start), half);
        assert_eq!(unlocking.progress(after(UNLOCK_TIME)), 0.0);
        assert!(!unlocking.is_moving(after(UNLOCK_TIME)));
    }
}
