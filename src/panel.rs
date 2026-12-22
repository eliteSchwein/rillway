use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

use calloop::{
    EventLoop,
    channel::{self, Event as ChannelEvent},
};
use calloop_wayland_source::WaylandSource;
use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize,
    platform::{
        Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent, set_platform,
        software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType},
        update_timers_and_animations,
    },
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::protocols::wp::{
        cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{
            BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerData, PointerEvent, PointerEventKind,
            PointerHandler, cursor_shape::CursorShapeManager,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};

use crate::{
    Cursor, Overlay, TopBar, TrayMenu, controls,
    status::Status,
    system,
    tray::{self, Request, Update},
    tray_ui::{self, MENU_WIDTH, MenuView},
};

const BAR_HEIGHT: u32 = 34;
pub(crate) const CONTROL_CENTER: &str = "CONTROL CENTER";
pub(crate) const SYSTEM: &str = "SYSTEM";
pub(crate) const CALENDAR: &str = "CALENDAR";
const OVERLAY_SIZE: (u32, u32) = (440, 444);
const POPUP_GAP: i32 = 6;
const OPEN_TIME: Duration = Duration::from_millis(220);
const CLOSE_TIME: Duration = Duration::from_millis(140);
/// How long to wait for the next step of an animation that no frame callback drives.
const ANIMATION_STEP: Duration = Duration::from_millis(16);
/// From linux/input-event-codes.h, which `wl_keyboard` key codes follow.
const KEY_ESC: u32 = 1;

/// Requests that need the panel, which is not reachable from within a Slint callback.
#[derive(Clone, Copy, Debug, PartialEq)]
enum UiEvent {
    /// Contains the title.
    ToggleOverlay(&'static str),
    SelectMenuRow(usize),
    MenuBack,
}

#[derive(Clone, Copy)]
enum Placement {
    Center,
    /// Contains the distance to the right edge.
    Right(i32),
}

/// How far the popup has unfolded.
#[derive(Default)]
struct Reveal {
    /// From 0 (closed) to 1 (open).
    progress: f32,
    opening: bool,
    /// The previous step, or `None` before the first one.
    updated: Option<Instant>,
}

impl Reveal {
    fn open() -> Self {
        Self {
            opening: true,
            ..Self::default()
        }
    }

    /// Folds up from wherever it is now.
    fn close(&mut self) {
        self.opening = false;
        self.updated = None;
    }

    fn is_moving(&self) -> bool {
        self.progress != if self.opening { 1.0 } else { 0.0 }
    }

    fn advance(&mut self, now: Instant) {
        let elapsed = self
            .updated
            .replace(now)
            .map_or(Duration::ZERO, |updated| now.duration_since(updated));
        let step = if self.opening {
            elapsed.div_duration_f32(OPEN_TIME)
        } else {
            -elapsed.div_duration_f32(CLOSE_TIME)
        };
        self.progress = (self.progress + step).clamp(0.0, 1.0);
    }

    /// The visible share: opening slows down at the end, closing speeds up.
    fn visible(&self) -> f32 {
        1.0 - (1.0 - self.progress).powi(3)
    }
}

type Windows = Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>>;

/// Hands each new component its own window and records it for the panel to draw.
#[derive(Default)]
struct SlintPlatform(Windows);

impl Platform for SlintPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        self.0.borrow_mut().push(window.clone());
        Ok(window)
    }
}

/// A Slint window, and whether the pointer is over something clickable in it.
#[derive(Clone)]
struct UiWindow {
    window: Rc<MinimalSoftwareWindow>,
    over_clickable: Rc<Cell<bool>>,
}

impl UiWindow {
    /// `component` must be the one created last.
    fn new<'a, C: ComponentHandle>(
        component: &'a C,
        windows: &Windows,
    ) -> Result<Self, Box<dyn Error>>
    where
        Cursor<'a>: slint::Global<'a, C>,
    {
        component.show()?;
        let window = windows
            .borrow_mut()
            .pop()
            .ok_or("Slint did not create a window")?;
        let over_clickable = Rc::new(Cell::new(false));
        component.global::<Cursor>().on_over_clickable({
            let over_clickable = over_clickable.clone();
            move || over_clickable.set(true)
        });
        Ok(Self {
            window,
            over_clickable,
        })
    }
}

struct Ui {
    bar: TopBar,
    bar_window: UiWindow,
    overlay: Overlay,
    overlay_window: UiWindow,
    menu: TrayMenu,
    menu_window: UiWindow,
}

impl Ui {
    fn new() -> Result<Self, Box<dyn Error>> {
        let windows = Windows::default();
        set_platform(Box::new(SlintPlatform(windows.clone())))?;
        let bar = TopBar::new()?;
        let bar_window = UiWindow::new(&bar, &windows)?;
        let overlay = Overlay::new()?;
        let overlay_window = UiWindow::new(&overlay, &windows)?;
        let menu = TrayMenu::new()?;
        let menu_window = UiWindow::new(&menu, &windows)?;
        Ok(Self {
            bar,
            bar_window,
            overlay,
            overlay_window,
            menu,
            menu_window,
        })
    }

    fn connect(&self) -> Receiver<UiEvent> {
        let (sender, events) = mpsc::channel();
        let emit = move |event| {
            // The panel keeps the receiver for as long as these callbacks exist.
            let _ = sender.send(event);
        };
        self.bar.on_toggle_control_center({
            let emit = emit.clone();
            move || emit(UiEvent::ToggleOverlay(CONTROL_CENTER))
        });
        self.bar.on_toggle_system({
            let emit = emit.clone();
            move || emit(UiEvent::ToggleOverlay(SYSTEM))
        });
        self.bar.on_toggle_calendar({
            let emit = emit.clone();
            move || emit(UiEvent::ToggleOverlay(CALENDAR))
        });
        self.menu.on_back({
            let emit = emit.clone();
            move || emit(UiEvent::MenuBack)
        });
        self.menu.on_selected(move |row| {
            if let Ok(row) = usize::try_from(row) {
                emit(UiEvent::SelectMenuRow(row));
            }
        });
        events
    }
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|error| {
        format!("Wayland layer shell is unavailable ({error}). Use --preview to open a window.")
    })?;
    let shm = Shm::bind(&globals, &qh)?;

    let surface = compositor.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some("rillway"), None);
    layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
    layer.set_size(0, BAR_HEIGHT);
    layer.set_exclusive_zone(BAR_HEIGHT as i32);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();

    let ui = Ui::new()?;
    let mut status = Status::default();
    status.update(&ui.bar);

    let mut event_loop = EventLoop::try_new()?;
    let (snapshots, snapshot_source) = channel::channel();
    let actions = system::start(move |snapshot| snapshots.send(snapshot).is_ok())?;
    controls::connect(&ui.bar, actions);
    let ui_events = ui.connect();
    let (tray_updates, tray_source) = channel::channel();
    let tray = tray::start(move |update| tray_updates.send(update).is_ok())?;
    let menu_anchor = Rc::new(Cell::new(0.0));
    tray_ui::connect(&ui.bar, &tray, &menu_anchor);

    let mut panel = Panel {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        pool: SlotPool::new(1, &shm)?,
        shm,
        compositor,
        layer_shell,
        qh: qh.clone(),
        // These protocols are optional; the panel works without the features they enable.
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        cursor_shapes: CursorShapeManager::bind(&globals, &qh).ok(),
        pointer: None,
        keyboard: None,
        bar_output: None,
        bar: SlintSurface::new(layer, ui.bar_window.clone()),
        popup: None,
        closing: None,
        reveal: Reveal::default(),
        click_catcher: None,
        ui,
        ui_events,
        tray,
        tray_items: Vec::new(),
        menu: None,
        overlay: None,
        menu_anchor,
        closed: false,
    };

    event_loop
        .handle()
        .insert_source(snapshot_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(snapshot) = event {
                controls::show(&panel.ui.bar, &snapshot);
                // The number of graphics cards can change the layout.
                panel.update_input_region();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(tray_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(update) = event {
                panel.show_tray(update);
            }
        })
        .map_err(|error| error.error)?;
    WaylandSource::new(connection, queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;

    let mut next_update = Instant::now() + Duration::from_secs(1);
    while !panel.closed {
        let mut timeout = next_update.saturating_duration_since(Instant::now());
        if panel.needs_animation_step() {
            timeout = timeout.min(ANIMATION_STEP);
        }
        event_loop.dispatch(timeout, &mut panel)?;
        if panel.closed {
            break;
        }
        update_timers_and_animations();
        panel.handle_ui_events();
        let now = Instant::now();
        if now >= next_update {
            status.update(&panel.ui.bar);
            next_update = now + Duration::from_secs(1);
        }
        panel.advance_popup(now);
        panel.draw()?;
    }
    Ok(())
}

/// A layer surface showing the contents of one Slint window.
struct SlintSurface {
    layer: LayerSurface,
    ui: UiWindow,
    buffer: Option<Buffer>,
    pixels: Vec<PremultipliedRgbaColor>,
    logical_size: Option<(u32, u32)>,
    scale: u32,
    /// Whether the compositor has yet to ask for the next frame.
    frame_pending: bool,
}

impl SlintSurface {
    fn new(layer: LayerSurface, ui: UiWindow) -> Self {
        Self {
            layer,
            ui,
            buffer: None,
            pixels: Vec::new(),
            logical_size: None,
            scale: 1,
            frame_pending: false,
        }
    }

    fn configure(&mut self, size: (u32, u32)) {
        if self.logical_size != Some(size) {
            self.logical_size = Some(size);
            self.resize();
        }
    }

    fn set_scale(&mut self, scale: u32) {
        self.scale = scale;
        self.resize();
    }

    fn resize(&mut self) {
        let Some((width, height)) = self.logical_size else {
            return;
        };
        self.ui
            .window
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: self.scale as f32,
            });
        self.ui
            .window
            .set_size(PhysicalSize::new(width * self.scale, height * self.scale));
        // A reopened surface needs content even if its window did not change.
        self.ui.window.request_redraw();
        self.buffer = None;
    }

    fn draw(&mut self, pool: &mut SlotPool, qh: &QueueHandle<Panel>) -> Result<(), Box<dyn Error>> {
        let Some((width, height)) = self.logical_size else {
            return Ok(());
        };
        // Drawing faster than the screen refreshes would be wasted.
        if self.frame_pending {
            return Ok(());
        }
        let width = (width * self.scale) as usize;
        let height = (height * self.scale) as usize;
        let mut result = Ok(());
        self.ui.window.clone().draw_if_needed(|renderer| {
            self.pixels
                .resize(width * height, PremultipliedRgbaColor::default());
            renderer.render(&mut self.pixels, width);
            result = self.present(pool, qh, width as i32, height as i32);
        });
        result
    }

    fn present(
        &mut self,
        pool: &mut SlotPool,
        qh: &QueueHandle<Panel>,
        width: i32,
        height: i32,
    ) -> Result<(), Box<dyn Error>> {
        let reusable = self
            .buffer
            .take()
            .filter(|buffer| pool.canvas(buffer).is_some());
        let buffer = match reusable {
            Some(buffer) => buffer,
            None => {
                pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)?
                    .0
            }
        };
        let bytes = pool.canvas(&buffer).ok_or("the new buffer is in use")?;
        for (pixel, bytes) in self.pixels.iter().zip(bytes.as_chunks_mut::<4>().0) {
            *bytes = argb8888(*pixel);
        }

        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(self.scale as i32);
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, width, height);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        self.layer.commit();
        self.buffer = Some(buffer);
        Ok(())
    }

    /// Returns the matching cursor.
    fn pointer_event(&self, event: &PointerEvent) -> Shape {
        let position = LogicalPosition::new(event.position.0 as f32, event.position.1 as f32);
        let button = |code| match code {
            BTN_LEFT => PointerEventButton::Left,
            BTN_RIGHT => PointerEventButton::Right,
            BTN_MIDDLE => PointerEventButton::Middle,
            _ => PointerEventButton::Other,
        };
        let event = match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                WindowEvent::PointerMoved { position }
            }
            PointerEventKind::Leave { .. } => WindowEvent::PointerExited,
            PointerEventKind::Press { button: code, .. } => WindowEvent::PointerPressed {
                position,
                button: button(code),
            },
            PointerEventKind::Release { button: code, .. } => WindowEvent::PointerReleased {
                position,
                button: button(code),
            },
            PointerEventKind::Axis {
                horizontal,
                vertical,
                ..
            } => WindowEvent::PointerScrolled {
                position,
                // Wayland counts scrolling down as positive, Slint scrolling up.
                delta_x: -horizontal.absolute as f32,
                delta_y: -vertical.absolute as f32,
            },
        };
        // Clickable areas report themselves again on every movement.
        if matches!(event, WindowEvent::PointerMoved { .. }) {
            self.ui.over_clickable.set(false);
        }
        self.ui.window.dispatch_event(event);
        if self.ui.over_clickable.get() {
            Shape::Pointer
        } else {
            Shape::Default
        }
    }
}

/// An invisible surface over the free part of the output that notices clicks outside the control center.
struct ClickCatcher {
    layer: LayerSurface,
    viewport: WpViewport,
    buffer: Option<Buffer>,
}

impl Drop for ClickCatcher {
    fn drop(&mut self) {
        self.viewport.destroy();
    }
}

struct Pointer {
    pointer: wl_pointer::WlPointer,
    shapes: Option<WpCursorShapeDeviceV1>,
    /// The cursor shown since the pointer entered the current surface.
    shape: Option<Shape>,
}

impl Pointer {
    fn show(&mut self, shape: Shape) {
        if self.shape == Some(shape) {
            return;
        }
        let serial = self
            .pointer
            .data::<PointerData>()
            .and_then(PointerData::latest_enter_serial);
        if let (Some(shapes), Some(serial)) = (&self.shapes, serial) {
            shapes.set_shape(serial, shape);
            self.shape = Some(shape);
        }
    }
}

struct Panel {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    pool: SlotPool,
    compositor: CompositorState,
    layer_shell: LayerShell,
    qh: QueueHandle<Self>,
    viewporter: Option<WpViewporter>,
    cursor_shapes: Option<CursorShapeManager>,
    pointer: Option<Pointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    bar_output: Option<wl_output::WlOutput>,
    bar: SlintSurface,
    /// The control center or a tray menu; only one is open at a time.
    popup: Option<SlintSurface>,
    /// The previous popup while it folds up.
    closing: Option<SlintSurface>,
    /// Belongs to `popup`, or else to `closing`.
    reveal: Reveal,
    click_catcher: Option<ClickCatcher>,
    ui: Ui,
    ui_events: Receiver<UiEvent>,
    tray: Sender<Request>,
    tray_items: Vec<tray::Item>,
    menu: Option<MenuView>,
    /// The title of the open overlay.
    overlay: Option<&'static str>,
    menu_anchor: Rc<Cell<f32>>,
    closed: bool,
}

impl Panel {
    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        self.bar.draw(&mut self.pool, &self.qh)?;
        for popup in self.popup.iter_mut().chain(&mut self.closing) {
            popup.draw(&mut self.pool, &self.qh)?;
        }
        Ok(())
    }

    /// Whether an animation is running that no frame callback will continue.
    fn needs_animation_step(&self) -> bool {
        let popup = self.popup.iter().chain(&self.closing);
        let is_waiting =
            |surface: &SlintSurface| surface.logical_size.is_some() && !surface.frame_pending;
        popup
            .clone()
            .any(|popup| is_waiting(popup) && self.reveal.is_moving())
            || std::iter::once(&self.bar)
                .chain(popup)
                .any(|surface| is_waiting(surface) && surface.ui.window.has_active_animations())
    }

    fn advance_popup(&mut self, now: Instant) {
        // Opening starts once the compositor has shown the surface a size.
        let is_ready = self
            .popup
            .iter()
            .chain(&self.closing)
            .any(|popup| popup.logical_size.is_some());
        if is_ready && self.reveal.is_moving() {
            self.reveal.advance(now);
            self.show_reveal();
        }
        if !self.reveal.is_moving() {
            self.closing = None;
        }
    }

    fn show_reveal(&self) {
        // Only one popup is visible at a time.
        let visible = self.reveal.visible();
        self.ui.overlay.set_reveal(visible);
        self.ui.menu.set_reveal(visible);
    }

    fn handle_ui_events(&mut self) {
        while let Ok(event) = self.ui_events.try_recv() {
            match event {
                UiEvent::ToggleOverlay(title) => {
                    let was_open = self.overlay == Some(title);
                    self.close_popup();
                    if !was_open {
                        self.open_overlay(title);
                    }
                }
                UiEvent::SelectMenuRow(row) => {
                    let Some(menu) = &mut self.menu else {
                        continue;
                    };
                    if let Some(request) = menu.select(row) {
                        if self.tray.send(request).is_err() {
                            eprintln!("rillway: the tray has stopped");
                        }
                        self.close_popup();
                    } else {
                        self.update_menu();
                    }
                }
                UiEvent::MenuBack => {
                    if let Some(menu) = &mut self.menu {
                        menu.back();
                        self.update_menu();
                    }
                }
            }
        }
    }

    fn open_overlay(&mut self, title: &'static str) {
        let placement = match title {
            CALENDAR => Placement::Center,
            SYSTEM => Placement::Right(self.ui.bar.get_usage_margin() as i32),
            _ => Placement::Right(0),
        };
        self.ui.overlay.set_overlay_title(title.into());
        self.overlay = Some(title);
        self.ui.bar.set_open_overlay(title.into());
        self.open_popup(
            self.ui.overlay_window.clone(),
            OVERLAY_SIZE,
            placement,
            "rillway-overlay",
        );
    }

    fn show_tray(&mut self, update: Update) {
        match update {
            Update::Items(items) => {
                self.tray_items = items;
                self.show_tray_items();
            }
            Update::Menu(menu) => {
                let was_open = self
                    .menu
                    .as_ref()
                    .is_some_and(|open| open.address() == menu.address);
                self.close_popup();
                if was_open {
                    return;
                }
                let menu = MenuView::new(menu);
                menu.show(&self.ui.menu);
                let size = (MENU_WIDTH, menu.height());
                let bar_width = self.bar.logical_size.map_or(0, |size| size.0) as i32;
                let menu_width = MENU_WIDTH as i32;
                let right = bar_width - self.menu_anchor.get() as i32 - menu_width / 2;
                let right = right.clamp(0, (bar_width - menu_width).max(0));
                self.menu = Some(menu);
                self.open_popup(
                    self.ui.menu_window.clone(),
                    size,
                    Placement::Right(right),
                    "rillway-tray-menu",
                );
            }
        }
    }

    fn show_tray_items(&self) {
        tray_ui::show_items(&self.ui.bar, &self.tray_items, self.bar.scale);
        // The plate grows and shrinks with the number of icons.
        self.update_input_region();
    }

    /// Shows another level of the open menu, which usually has a different height.
    fn update_menu(&self) {
        if let (Some(menu), Some(popup)) = (&self.menu, &self.popup) {
            menu.show(&self.ui.menu);
            popup.layer.set_size(MENU_WIDTH, menu.height());
            popup.layer.commit();
        }
    }

    fn open_popup(
        &mut self,
        window: UiWindow,
        size: (u32, u32),
        placement: Placement,
        namespace: &'static str,
    ) {
        self.click_catcher = self.create_click_catcher();
        // Both may share a window, which can only be shown once.
        self.closing = None;
        self.reveal = Reveal::open();
        self.show_reveal();

        let surface = self.compositor.create_surface(&self.qh);
        // Above the click catcher, which shares its layer with the bar.
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some(namespace),
            self.bar_output.as_ref(),
        );
        let (anchor, right) = match placement {
            // The compositor centers surfaces along edges they are not anchored to.
            Placement::Center => (Anchor::TOP, 0),
            Placement::Right(margin) => (Anchor::TOP | Anchor::RIGHT, margin),
        };
        layer.set_anchor(anchor);
        layer.set_size(size.0, size.1);
        layer.set_margin(POPUP_GAP, right, 0, 0);
        // Needed so that Escape closes it.
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        let mut popup = SlintSurface::new(layer, window);
        popup.scale = self.bar.scale;
        self.popup = Some(popup);
    }

    fn create_click_catcher(&self) -> Option<ClickCatcher> {
        let viewporter = self.viewporter.as_ref()?;
        let surface = self.compositor.create_surface(&self.qh);
        let viewport = viewporter.get_viewport(&surface, &self.qh, ());
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some("rillway-click-catcher"),
            self.bar_output.as_ref(),
        );
        layer.set_anchor(Anchor::all());
        // Leaves out the bar, so that its plates can switch directly to another popup.
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Some(ClickCatcher {
            layer,
            viewport,
            buffer: None,
        })
    }

    fn close_popup(&mut self) {
        self.click_catcher = None;
        self.menu = None;
        self.overlay = None;
        self.ui.bar.set_open_overlay("".into());
        if let Some(popup) = self.popup.take() {
            popup.ui.window.dispatch_event(WindowEvent::PointerExited);
            // Returns the keyboard right away instead of after the animation.
            popup
                .layer
                .set_keyboard_interactivity(KeyboardInteractivity::None);
            popup.layer.commit();
            self.reveal.close();
            self.closing = Some(popup);
        }
    }

    fn update_input_region(&self) {
        let Some((width, height)) = self.bar.logical_size else {
            return;
        };
        match Region::new(&self.compositor) {
            Ok(region) => {
                let bar = &self.ui.bar;
                let (clock_x, clock_width) = (bar.get_clock_x(), bar.get_clock_width());
                region.add(clock_x as i32, 0, clock_width as i32, height as i32);
                let left = bar.get_interactive_x().max(0.0) as i32;
                region.add(left, 0, width as i32 - left, height as i32);
                // Applied by the commit of the redraw that follows any layout change.
                self.bar
                    .layer
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
            Err(error) => eprintln!("rillway: could not set the input region: {error}"),
        }
    }

    fn configure_click_catcher(&mut self, (width, height): (u32, u32)) {
        let Some(catcher) = &mut self.click_catcher else {
            return;
        };
        let buffer = self
            .pool
            .create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
            .map_err(Box::<dyn Error>::from)
            .and_then(|(buffer, bytes)| {
                bytes.fill(0);
                buffer.attach_to(catcher.layer.wl_surface())?;
                Ok(buffer)
            });
        match buffer {
            Ok(buffer) => {
                catcher
                    .viewport
                    .set_destination(width.max(1) as i32, height.max(1) as i32);
                catcher.layer.commit();
                catcher.buffer = Some(buffer);
            }
            Err(error) => {
                eprintln!("rillway: closing on outside clicks is unavailable: {error}");
                self.click_catcher = None;
            }
        }
    }

    fn slint_surface(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut SlintSurface> {
        std::iter::once(&mut self.bar)
            .chain(&mut self.popup)
            .find(|candidate| candidate.layer.wl_surface() == surface)
    }

    fn is_click_catcher(&self, surface: &wl_surface::WlSurface) -> bool {
        self.click_catcher
            .as_ref()
            .is_some_and(|catcher| catcher.layer.wl_surface() == surface)
    }
}

/// Wayland expects ARGB buffers as premultiplied little-endian words.
fn argb8888(pixel: PremultipliedRgbaColor) -> [u8; 4] {
    u32::from_be_bytes([pixel.alpha, pixel.red, pixel.green, pixel.blue]).to_le_bytes()
}

impl CompositorHandler for Panel {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if let Some(surface) = self.slint_surface(surface) {
            surface.set_scale(factor.max(1) as u32);
        }
        if self.bar.layer.wl_surface() == surface {
            self.show_tray_items();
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
        let surface = std::iter::once(&mut self.bar)
            .chain(&mut self.popup)
            .chain(&mut self.closing)
            .find(|candidate| candidate.layer.wl_surface() == surface);
        if let Some(surface) = surface {
            surface.frame_pending = false;
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if self.bar.layer.wl_surface() == surface {
            self.bar_output = Some(output.clone());
        }
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if self.bar.layer.wl_surface() == surface && self.bar_output.as_ref() == Some(output) {
            self.bar_output = None;
        }
    }
}

impl OutputHandler for Panel {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Panel {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if layer.wl_surface() == self.bar.layer.wl_surface() {
            self.closed = true;
        } else {
            let is_closing = self
                .closing
                .as_ref()
                .is_some_and(|closing| closing.layer.wl_surface() == layer.wl_surface());
            if !is_closing {
                self.close_popup();
            }
            self.closing = None;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let surface = layer.wl_surface();
        if self.is_click_catcher(surface) {
            self.configure_click_catcher(configure.new_size);
            return;
        }
        let is_bar = surface == self.bar.layer.wl_surface();
        let Some(target) = self.slint_surface(surface) else {
            return;
        };
        // Popups always request a size, so only the bar's width can be left open.
        let current = target.logical_size.unwrap_or((960, BAR_HEIGHT));
        let or_current = |size, current| if size == 0 { current } else { size };
        let (width, height) = configure.new_size;
        target.configure((or_current(width, current.0), or_current(height, current.1)));
        if is_bar {
            self.update_input_region();
        }
    }
}

impl SeatHandler for Panel {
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
                match self.seats.get_pointer(qh, &seat) {
                    Ok(pointer) => {
                        let shapes = self
                            .cursor_shapes
                            .as_ref()
                            .map(|shapes| shapes.get_shape_device(&pointer, qh));
                        self.pointer = Some(Pointer {
                            pointer,
                            shapes,
                            shape: None,
                        });
                    }
                    Err(error) => eprintln!("rillway: the pointer is unavailable: {error}"),
                }
            }
            Capability::Keyboard if self.keyboard.is_none() => {
                self.keyboard = Some(seat.get_keyboard(qh, ()));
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
                    if let Some(shapes) = pointer.shapes {
                        shapes.destroy();
                    }
                    pointer.pointer.release();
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

impl PointerHandler for Panel {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let is_enter = matches!(event.kind, PointerEventKind::Enter { .. });
            let shape = if self.is_click_catcher(&event.surface) {
                if matches!(event.kind, PointerEventKind::Press { .. }) {
                    self.close_popup();
                }
                Shape::Default
            } else if let Some(surface) = self.slint_surface(&event.surface) {
                surface.pointer_event(event)
            } else {
                continue;
            };
            if matches!(event.kind, PointerEventKind::Leave { .. }) {
                continue;
            }
            if let Some(pointer) = &mut self.pointer {
                if is_enter {
                    // Another application may have changed the cursor in the meantime.
                    pointer.shape = None;
                }
                pointer.show(shape);
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Panel {
    fn event(
        panel: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key: KEY_ESC,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            panel.close_popup();
        }
    }
}

impl ShmHandler for Panel {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Panel {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Panel);
delegate_output!(Panel);
delegate_shm!(Panel);
delegate_layer!(Panel);
delegate_seat!(Panel);
delegate_pointer!(Panel);
delegate_registry!(Panel);
delegate_noop!(Panel: WpViewporter);
delegate_noop!(Panel: WpViewport);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{Action, Snapshot, Wifi};

    #[test]
    fn argb8888_keeps_alpha_in_the_high_byte() {
        let pixel = PremultipliedRgbaColor {
            red: 1,
            green: 2,
            blue: 3,
            alpha: 4,
        };
        assert_eq!(argb8888(pixel), [3, 2, 1, 4]);
    }

    fn render(
        window: &MinimalSoftwareWindow,
        width: u32,
        height: u32,
    ) -> Vec<PremultipliedRgbaColor> {
        window.set_size(PhysicalSize::new(width, height));
        window.request_redraw();
        let mut pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        }));
        pixels
    }

    fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
        click_with(window, x, y, PointerEventButton::Left);
    }

    fn click_with(window: &MinimalSoftwareWindow, x: f32, y: f32, button: PointerEventButton) {
        let position = LogicalPosition::new(x, y);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    /// Lets all hover and highlight animations finish.
    fn settle(window: &MinimalSoftwareWindow) {
        std::thread::sleep(Duration::from_millis(350));
        update_timers_and_animations();
        // Slint notices the end of an animation while drawing.
        let size = window.size();
        render(window, size.width, size.height);
        assert!(!window.has_active_animations());
    }

    #[test]
    fn popup_unfolds_and_folds_up_from_where_it_is() {
        let start = Instant::now();
        let mut reveal = Reveal::open();
        reveal.advance(start);
        assert_eq!(reveal.visible(), 0.0);
        assert!(reveal.is_moving());

        let half = start + OPEN_TIME / 2;
        reveal.advance(half);
        let visible = reveal.visible();
        assert!(visible > 0.5 && visible < 1.0);

        // Closing must not jump, however long ago the last step was.
        reveal.close();
        let later = half + Duration::from_secs(5);
        reveal.advance(later);
        assert_eq!(reveal.visible(), visible);
        reveal.advance(later + CLOSE_TIME);
        assert_eq!(reveal.visible(), 0.0);
        assert!(!reveal.is_moving());

        let mut reveal = Reveal::open();
        reveal.advance(start);
        reveal.advance(start + OPEN_TIME * 2);
        assert_eq!(reveal.visible(), 1.0);
        assert!(!reveal.is_moving());
    }

    #[test]
    fn popup_only_covers_the_revealed_part() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (width, height) = OVERLAY_SIZE;
        let alpha = |y: u32| {
            render(&ui.overlay_window.window, width, height)[(y * width + width / 2) as usize].alpha
        };
        assert!(alpha(height - 10) > 200);
        ui.overlay.set_reveal(0.5);
        assert!(alpha(height / 2 - 10) > 200);
        assert_eq!(alpha(height / 2 + 10), 0);
        ui.overlay.set_reveal(0.0);
        assert_eq!(alpha(0), 0);
        Ok(())
    }

    #[test]
    fn hovering_fades_in_a_highlight() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        // On the line below the two meters.
        let red = || {
            let pixels = render(&ui.bar_window.window, 1600, BAR_HEIGHT);
            pixels[32 * 1600 + 1284].red
        };
        let idle = red();
        let window = &ui.bar_window.window;
        let position = LogicalPosition::new(1284.0, 17.0);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        red();
        settle(window);
        assert!(red() > idle + 50);
        window.dispatch_event(WindowEvent::PointerExited);
        red();
        settle(window);
        assert_eq!(red(), idle);
        Ok(())
    }

    #[test]
    fn highlight_spreads_from_the_pointer() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let window = &ui.bar_window.window;
        // Which part of the line along the bottom of the bar is lit, right of the clock.
        let lit = || {
            update_timers_and_animations();
            let pixels = render(window, 1600, BAR_HEIGHT);
            let is_lit = |x: &usize| pixels[32 * 1600 + x].red > 240;
            let first = (1000..1600).find(is_lit)?;
            Some((first, (1000..1600).rfind(is_lit)?))
        };
        // The system section, and both click areas of the status section.
        for x in [1220, 1350, 1420, 1580] {
            assert_eq!(lit(), None);
            let position = LogicalPosition::new(x as f32, 17.0);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            let mut steps = (0..100).map(|_| {
                std::thread::sleep(Duration::from_millis(2));
                lit()
            });
            let (left, right) = steps.find_map(|step| step).ok_or("nothing lit up")?;
            assert!((left..=right).contains(&x), "x={x}: {left}..{right}");
            settle(window);
            let (full_left, full_right) = lit().ok_or("the highlight disappeared")?;
            assert!(right - left < full_right - full_left, "x={x}");
            window.dispatch_event(WindowEvent::PointerExited);
            lit();
            settle(window);
        }
        Ok(())
    }

    #[test]
    fn bar_has_three_groups_and_highlights_the_open_section() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        tray_ui::show_items(&ui.bar, &tray_items(2), 1);
        let row = || {
            let start = BAR_HEIGHT as usize / 2 * 1600;
            render(&ui.bar_window.window, 1600, BAR_HEIGHT)[start..start + 1600].to_vec()
        };
        let closed = row();
        // No outline along the screen edge: the plates look the same there as further down.
        let top = &render(&ui.bar_window.window, 1600, BAR_HEIGHT)[..1600];
        for x in [700, 1284, 1500] {
            assert_eq!(argb8888(top[x]), argb8888(closed[x]), "x={x}");
        }
        let is_solid = |pixel: &PremultipliedRgbaColor| pixel.alpha == 255;
        assert!(is_solid(&closed[0]) && is_solid(&closed[1599]));
        // The second edge belongs to the stripe that ends the logo.
        let edges = closed
            .windows(2)
            .filter(|pair| is_solid(&pair[0]) && !is_solid(&pair[1]))
            .count();
        assert_eq!(edges, 3);
        for x in [200, 1000] {
            assert_eq!(closed[x].alpha, 0, "gap at x={x}");
        }

        for (title, x) in [(CALENDAR, 700), (SYSTEM, 1290), (CONTROL_CENTER, 1590)] {
            ui.bar.set_open_overlay(title.into());
            row();
            settle(&ui.bar_window.window);
            assert!(row()[x].red > closed[x].red + 50, "{title}");
        }
        Ok(())
    }

    /// The free space left and right of everything that `change` makes appear.
    fn margins(ui: &Ui, width: usize, change: impl FnOnce(&TopBar)) -> (usize, usize) {
        let before = render(&ui.bar_window.window, width as u32, BAR_HEIGHT);
        change(&ui.bar);
        let after = render(&ui.bar_window.window, width as u32, BAR_HEIGHT);
        let color = |p: PremultipliedRgbaColor| (p.red, p.green, p.blue);
        let columns = || {
            (0..after.len())
                .filter(|&index| color(after[index]) != color(before[index]))
                .map(|index| index % width)
        };
        let left = columns().min().expect("nothing was drawn");
        let right = columns().max().expect("nothing was drawn");
        (left, width - 1 - right)
    }

    #[test]
    fn time_is_in_the_exact_middle_of_the_screen() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        for (width, weekday) in [(1600, "WED"), (1600, "FRI"), (700, "MON")] {
            ui.bar.set_clock(crate::status::glyphs("  :  :  "));
            ui.bar.set_weekday(weekday.into());
            ui.bar.set_date("22 DEC".into());
            let (left, right) = margins(&ui, width, |bar| {
                // Same outer digits, so the text itself is symmetric.
                bar.set_clock(crate::status::glyphs("00:00:00"));
            });
            assert!(left.abs_diff(right) <= 2, "left={left}, right={right}");
        }
        Ok(())
    }

    fn tray_items(count: usize) -> Vec<tray::Item> {
        (0..count).map(tray::Item::for_test).collect()
    }

    #[test]
    fn tray_icons_react_to_every_button_and_never_reach_the_clock() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let events = ui.connect();
        let (sender, requests) = mpsc::channel();
        let anchor = Rc::new(Cell::new(0.0));
        tray_ui::connect(&ui.bar, &sender, &anchor);
        render(&ui.bar_window.window, 1600, BAR_HEIGHT);
        let without_tray = ui.bar.get_interactive_x();

        tray_ui::show_items(&ui.bar, &tray_items(2), 1);
        render(&ui.bar_window.window, 1600, BAR_HEIGHT);
        let left = ui.bar.get_interactive_x();
        assert_eq!(left, without_tray - 25.0 - 2.0 * 26.0);

        // The middle of the second icon.
        let (x, y) = (left + 6.0 + 26.0 + 13.0, 17.0);
        for button in [
            PointerEventButton::Left,
            PointerEventButton::Right,
            PointerEventButton::Middle,
        ] {
            click_with(&ui.bar_window.window, x, y, button);
        }
        let address = "app1/item".to_owned();
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            [
                Request::Activate(address.clone()),
                Request::OpenMenu(address.clone()),
                Request::ActivateSecondary(address),
            ]
        );
        assert_eq!(anchor.get(), x);
        assert_eq!(events.try_iter().count(), 0);

        tray_ui::show_items(&ui.bar, &tray_items(100), 1);
        render(&ui.bar_window.window, 1600, BAR_HEIGHT);
        let clock_right = 1600.0 / 2.0 + 248.0 / 2.0;
        assert!(ui.bar.get_interactive_x() >= clock_right);
        Ok(())
    }

    #[test]
    fn menu_rows_can_be_selected_unless_disabled() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let events = ui.connect();
        let entry = |id, enabled| tray::MenuEntry::Action {
            id,
            label: format!("Entry {id}"),
            enabled,
            checked: None,
            children: Vec::new(),
        };
        let menu = MenuView::new(tray::Menu {
            address: "app/item".into(),
            title: "App".into(),
            entries: vec![entry(1, false), tray::MenuEntry::Separator, entry(2, true)],
        });
        menu.show(&ui.menu);
        render(&ui.menu_window.window, MENU_WIDTH, menu.height());
        for y in [10.0, 50.0, 68.0, 90.0] {
            click(&ui.menu_window.window, 100.0, y);
        }
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::SelectMenuRow(2)]
        );
        Ok(())
    }

    #[test]
    fn only_the_sections_react_to_the_pointer() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (actions, performed) = mpsc::channel();
        controls::connect(&ui.bar, actions);
        let events = ui.connect();
        render(&ui.bar_window.window, 1600, BAR_HEIGHT);

        for x in [300.0, 1000.0] {
            click(&ui.bar_window.window, x, 17.0);
        }
        assert_eq!(events.try_iter().count(), 0);
        for x in [800.0, 1300.0, 1420.0, 1580.0] {
            click(&ui.bar_window.window, x, 17.0);
        }
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [CALENDAR, SYSTEM, CONTROL_CENTER, CONTROL_CENTER].map(UiEvent::ToggleOverlay)
        );

        // Scrolling only changes the volume over the audio indicator.
        for x in [1420.0, 1580.0] {
            ui.bar_window
                .window
                .dispatch_event(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(x, 17.0),
                    delta_x: 0.0,
                    delta_y: -15.0,
                });
        }
        assert_eq!(
            performed.try_iter().collect::<Vec<_>>(),
            [Action::NudgeVolume(-5)]
        );
        Ok(())
    }

    #[test]
    fn cable_and_wifi_are_shown_independently() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        for wired in [true, false] {
            for (wifi, reading, active) in [
                (None, "—", false),
                (Some(Wifi::Disconnected), "ON", false),
                (Some(Wifi::Connected { signal: Some(72) }), "72%", true),
            ] {
                let snapshot = Snapshot {
                    wired,
                    wifi,
                    ..Snapshot::default()
                };
                controls::show(&ui.bar, &snapshot);
                assert_eq!(ui.bar.get_wired(), wired);
                assert_eq!(ui.bar.get_wifi_reading(), reading);
                assert_eq!(ui.bar.get_wifi_active(), active);
            }
        }
        Ok(())
    }

    #[test]
    fn clickable_areas_ask_for_the_hand_cursor() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        tray_ui::show_items(&ui.bar, &tray_items(1), 1);
        render(&ui.bar_window.window, 1600, BAR_HEIGHT);
        let tray_x = ui.bar.get_interactive_x() + 19.0;
        let over_clickable = |ui: &UiWindow, x, y| {
            ui.over_clickable.set(false);
            let position = LogicalPosition::new(x, y);
            ui.window
                .dispatch_event(WindowEvent::PointerMoved { position });
            ui.over_clickable.get()
        };
        for x in [800.0, tray_x, 1300.0, 1420.0, 1580.0] {
            assert!(over_clickable(&ui.bar_window, x, 17.0), "x={x}");
            // Moving on within the same area must not lose the cursor.
            assert!(over_clickable(&ui.bar_window, x + 1.0, 17.0), "x={x}");
        }
        for x in [300.0, 1000.0] {
            assert!(!over_clickable(&ui.bar_window, x, 17.0), "x={x}");
        }
        render(&ui.overlay_window.window, OVERLAY_SIZE.0, OVERLAY_SIZE.1);
        assert!(!over_clickable(&ui.overlay_window, 50.0, 10.0));
        Ok(())
    }

    #[test]
    fn every_graphics_card_gets_a_meter_while_there_is_room() -> Result<(), Box<dyn Error>> {
        use crate::gpu::Usage;

        let ui = Ui::new()?;
        let left_edge = |gpus: Vec<Usage>, width: u32| {
            let snapshot = Snapshot {
                gpus,
                ..Snapshot::default()
            };
            controls::show(&ui.bar, &snapshot);
            render(&ui.bar_window.window, width, BAR_HEIGHT);
            ui.bar.get_interactive_x()
        };
        let none = left_edge(Vec::new(), 3840);
        let two = left_edge(vec![Usage::Percent(11), Usage::Asleep], 3840);
        assert_eq!(none - two, 2.0 * 88.0);
        let clock_right = 1600.0 / 2.0 + 248.0 / 2.0;
        assert!(left_edge(vec![Usage::Unknown; 8], 1600) >= clock_right);
        Ok(())
    }
}
