use std::{
    cell::{Cell, RefCell},
    error::Error,
    num::NonZeroU32,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use calloop::{
    EventLoop, LoopHandle,
    channel::{self, Event as ChannelEvent},
};
use calloop_wayland_source::WaylandSource;
use chrono::Local;
use slint::{
    ComponentHandle, Image, LogicalPosition, Model, ModelRc, PhysicalSize, Rgba8Pixel,
    SharedPixelBuffer, VecModel,
    platform::{
        Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
        duration_until_next_timer_update, set_platform,
        software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType},
        update_timers_and_animations,
    },
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::protocols::{
        wp::{
            cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
            idle_inhibit::zv1::client::{
                zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
                zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
            },
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
        xdg::foreign::zv2::client::{
            zxdg_exported_v2::{self, ZxdgExportedV2},
            zxdg_exporter_v2::ZxdgExporterV2,
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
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
        xdg::{
            XdgShell,
            window::{Window as XdgWindow, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_callback, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};

use crate::{
    ActivityWindow, AppLauncher, CalendarWindow, ColorPickerWindow, ControlCenter, Cursor,
    DashboardWindow, DesktopOverview, DesktopPreview, EmojiPicker, GameCenter, KdeConnectWindow,
    NotificationCenter, RadioWindow, RegionWindow, SettingsWindow, ShareWindow, SystemState,
    SystemWindow, Theme, ToastWindow, TopBar, TrayMenu, TrayWindow, WallpaperPicker, activity,
    activity_ui::{self, ActivityView},
    agenda::{self, Request as AgendaRequest},
    auth::User,
    avatar,
    bar_layout::{Arrangement, Layout as BarLayout, Side},
    calendar_ui::{self, CalendarEvent, CalendarView},
    capture::{
        Capture, Progress,
        protocol::{
            hyprland_toplevel_export_frame_v1::{self, HyprlandToplevelExportFrameV1},
            hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
        },
    },
    center::{self, Direction, PowerAction},
    center_ui::{self, CenterView, Event as CenterEvent},
    clipboard::{self, ClipboardEvent, Content, Copies},
    color_picker::{self, ColorEvent, Picture as ScreenPicture},
    config::{self, Colors, Config, Element, Settings},
    controls, dashboard,
    displays::{self, DisplayEditor, DisplayEvent},
    displays_ui,
    emojis::{self, EmojiEvent, EmojiKey, Emojis},
    file_dialog,
    focus::FocusView,
    fonts::{self, Fonts},
    games::{self, Game},
    games_ui::{self, GameEvent, GameKey, GameLibrary},
    grid::GridKey,
    guard,
    hyprland::{self, State},
    ipc::{self, Call, MediaKey, PanelCommand},
    kde_connect,
    launcher::{self, Key as LauncherKey, Launcher},
    look::Look,
    media::{self, Artwork, Players},
    monitor::{self, Report},
    monitor_ui,
    notifications::{self, Entry, History, Invocation, Key, Reply},
    preview::{OverviewView, Picture, PreviewView, Tile},
    radio,
    settings_ui::{self, SettingsEvent, SettingsView},
    share_picker::{self, Page, ScreenRegion, ShareEvent, ShareKey, SharePicker},
    sounds,
    status::Status,
    system::{self, Action, Snapshot},
    theme::{self, Request as ThemeRequest, Scheme},
    thumbnails,
    toasts::{self, Toasts},
    tray::{self, Request, Update},
    tray_ui::{self, MENU_WIDTH, MenuView},
    updates, visualizer,
    wallpaper::{self, Wallpapers},
    wallpaper_ui::{self, Picker, PickerEvent},
};

pub(crate) const BAR_HEIGHT: u32 = 34;
/// How long a compositor usually needs to fade out a window that was closed.
const POPUP_FADE: Duration = Duration::from_millis(250);
pub(crate) const APPS: &str = "APPS";
pub(crate) const CONTROL_CENTER: &str = "CONTROL CENTER";
pub(crate) const SYSTEM: &str = "SYSTEM";
pub(crate) const CALENDAR: &str = "CALENDAR";
const ACTIVITY: &str = "ACTIVITY";
const KDE_CONNECT: &str = "KDE CONNECT";
const DESKTOPS: &str = "DESKTOPS";
const NOTIFICATIONS: &str = "NOTIFICATIONS";
const RADIO: &str = "RADIO";
const WALLPAPERS: &str = "WALLPAPERS";
const GAMES: &str = "GAMES";
const CLIPBOARD: &str = "CLIPBOARD";
const EMOJIS: &str = "EMOJIS";
const SHARE: &str = "SHARE";
const TRAY: &str = "TRAY";
const SETTINGS: &str = "SETTINGS";
const NOTIFICATIONS_SIZE: (u32, u32) = (460, 600);
/// The part of an output that popups leave free, for bars and the gap below them.
const RESERVED_HEIGHT: u32 = 100;
const POPUP_GAP: i32 = 6;
/// Keeps windows from opening right under the pointer.
const POINTER_GAP: i32 = 10;
/// The distance of notifications to the edge of the screen, or to a window there.
const TOAST_MARGIN: i32 = 8;
const OPEN_TIME: Duration = Duration::from_millis(220);
const CLOSE_TIME: Duration = Duration::from_millis(140);
/// How long the pointer rests on a desktop before its preview opens.
const PREVIEW_DELAY: Duration = Duration::from_millis(150);
/// How long to wait for the next step of an animation that no frame callback drives.
pub(crate) const ANIMATION_STEP: Duration = Duration::from_millis(16);

/// Identifies the bar of one output.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BarId(u32);

/// Requests that need the panel, which is not reachable from within a Slint callback.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TrayClick {
    Activate,
    ActivateSecondary,
    OpenMenu,
}

#[derive(Clone, Debug, PartialEq)]
enum UiEvent {
    Display(DisplayEvent),
    /// Contains the bar that was clicked and the title.
    ToggleOverlay(BarId, &'static str),
    SelectMenuRow(usize),
    /// From the window of the tray, with the position in the list.
    ClickTrayItem(usize, TrayClick),
    /// Hides the icon of the open menu, or puts it back into the bar.
    ToggleTrayIcon,
    /// Contains the bar, the workspace and the middle of its cell.
    EnterDesktop(BarId, i32, f32),
    LeaveDesktop(BarId, i32),
    /// Contains the workspace that was chosen in the overview.
    SelectDesktop(i32),
    /// Contains the position in the list.
    DismissNotification(usize),
    /// The notification and its action, or `None` for the default action.
    InvokeNotification(usize, Option<usize>),
    ClearNotifications,
    /// The same for the notifications on the screen.
    DismissToast(usize),
    InvokeToast(usize, Option<usize>),
    SendReply,
    ToggleDoNotDisturb,
    MenuBack,
    /// Contain the position among the visible rows of the launcher.
    LaunchRow(usize),
    PointAtRow(usize),
    ScrollLauncher(i32),
    Center(CenterEvent),
    ToggleIdleInhibitor,
    Color(ColorEvent),
    Calendar(CalendarEvent),
    Picker(PickerEvent),
    Game(GameEvent),
    Share(ShareEvent),
    Clipboard(ClipboardEvent),
    Emoji(EmojiEvent),
    Settings(SettingsEvent),
    MoveSettings,
    PlayLockSounds,
    RandomWallpaper,
    /// Opens the dialog of the system.
    Choose(file_dialog::Kind),
    ShareKdeFile(String),
    CloseSettings,
    /// Replaces the open window.
    SwitchTo(&'static str),
    ClosePopup,
}

#[derive(Clone, Copy)]
enum Placement {
    /// Contains the margin.
    Left(i32),
    Center,
    /// Contains the distance to the right edge.
    Right(i32),
    /// Contains the distances to the left and the top edge of the screen.
    At(i32, i32),
}

impl Placement {
    /// Windows on the left have their cut corner on the other side.
    fn is_left(&self) -> bool {
        matches!(self, Self::Left(_) | Self::At(..))
    }

    /// Below and to the right of the pointer, or as close to that as the screen allows.
    fn next_to(pointer: (f32, f32), size: (u32, u32), screen: (f32, f32)) -> Self {
        let place = |pointer: f32, size: u32, screen: f32, first: i32| {
            let last = screen as i32 - size as i32 - POPUP_GAP;
            (pointer as i32 + POINTER_GAP).min(last).max(first)
        };
        Self::At(
            place(pointer.0, size.0, screen.0, POPUP_GAP),
            place(pointer.1, size.1, screen.1, BAR_HEIGHT as i32 + POPUP_GAP),
        )
    }
}

/// Where to open a window next to the pointer.
struct PointerSpot {
    bar: BarId,
    /// In logical pixels on the monitor of the bar.
    pointer: (f32, f32),
    screen: (f32, f32),
}

/// How far the popup has unfolded.
#[derive(Default)]
pub(crate) struct Reveal {
    /// From 0 (closed) to 1 (open).
    progress: f32,
    opening: bool,
    /// The previous step, or `None` before the first one.
    updated: Option<Instant>,
}

impl Reveal {
    pub(crate) fn open() -> Self {
        Self {
            opening: true,
            ..Self::default()
        }
    }

    /// Unfolds again from wherever it is now.
    pub(crate) fn reopen(&mut self) {
        self.opening = true;
        self.updated = None;
    }

    /// Folds up from wherever it is now.
    pub(crate) fn close(&mut self) {
        self.opening = false;
        self.updated = None;
    }

    /// Whether it is unfolding or completely visible.
    pub(crate) fn is_open(&self) -> bool {
        self.opening
    }

    pub(crate) fn is_moving(&self) -> bool {
        self.progress != if self.opening { 1.0 } else { 0.0 }
    }

    pub(crate) fn advance(&mut self, now: Instant) {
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
    pub(crate) fn visible(&self) -> f32 {
        1.0 - (1.0 - self.progress).powi(3)
    }
}

pub(crate) type Windows = Rc<RefCell<Vec<Rc<MinimalSoftwareWindow>>>>;

/// Hands each new component its own window and records it for the panel to draw.
#[derive(Default)]
pub(crate) struct SlintPlatform(pub(crate) Windows);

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

/// The contents of one bar.
struct BarUi {
    bar: TopBar,
    arrangement: Arrangement,
    window: UiWindow,
}

impl BarUi {
    fn connect(&self, id: BarId, events: &Sender<UiEvent>) {
        let toggle = |title| {
            let events = events.clone();
            move || emit(&events, UiEvent::ToggleOverlay(id, title))
        };
        self.bar.on_toggle_apps(toggle(APPS));
        self.bar.on_toggle_tray(toggle(TRAY));
        self.bar.on_toggle_control_center(toggle(CONTROL_CENTER));
        self.bar.on_toggle_activity(toggle(ACTIVITY));
        self.bar.on_toggle_kde_connect(toggle(KDE_CONNECT));
        self.bar.on_toggle_system(toggle(SYSTEM));
        self.bar.on_toggle_calendar(toggle(CALENDAR));
        self.bar.on_toggle_notifications(toggle(NOTIFICATIONS));
        self.bar.on_toggle_radio(toggle(RADIO));
        self.bar.on_toggle_overview(toggle(DESKTOPS));
        self.bar.on_hover_desktop({
            let events = events.clone();
            move |workspace, is_over, middle| {
                let event = if is_over {
                    UiEvent::EnterDesktop(id, workspace, middle)
                } else {
                    UiEvent::LeaveDesktop(id, workspace)
                };
                emit(&events, event);
            }
        });
    }
}

/// The popups, which all bars share.
struct Ui {
    windows: Windows,
    calendar: CalendarWindow,
    calendar_window: UiWindow,
    menu: TrayMenu,
    menu_window: UiWindow,
    tray: TrayWindow,
    tray_window: UiWindow,
    preview: DesktopPreview,
    preview_window: UiWindow,
    overview: DesktopOverview,
    overview_window: UiWindow,
    notifications: NotificationCenter,
    notifications_window: UiWindow,
    radio: RadioWindow,
    radio_window: UiWindow,
    launcher: AppLauncher,
    launcher_window: UiWindow,
    /// The same window with other contents.
    clipboard: AppLauncher,
    clipboard_window: UiWindow,
    center: ControlCenter,
    center_window: UiWindow,
    activity: ActivityWindow,
    activity_window: UiWindow,
    kde_connect: KdeConnectWindow,
    kde_connect_window: UiWindow,
    system: SystemWindow,
    system_window: UiWindow,
    toasts: ToastWindow,
    toasts_window: UiWindow,
    picker: WallpaperPicker,
    picker_window: UiWindow,
    emojis: EmojiPicker,
    emojis_window: UiWindow,
    games: GameCenter,
    games_window: UiWindow,
    share: ShareWindow,
    share_window: UiWindow,
    settings: SettingsWindow,
    settings_window: UiWindow,
}

impl Ui {
    fn new() -> Result<Self, Box<dyn Error>> {
        let windows = Windows::default();
        set_platform(Box::new(SlintPlatform(windows.clone())))?;
        fonts::prefer_colored_emojis();
        let calendar = CalendarWindow::new()?;
        let calendar_window = UiWindow::new(&calendar, &windows)?;
        let menu = TrayMenu::new()?;
        let menu_window = UiWindow::new(&menu, &windows)?;
        let tray = TrayWindow::new()?;
        let tray_window = UiWindow::new(&tray, &windows)?;
        let preview = DesktopPreview::new()?;
        let preview_window = UiWindow::new(&preview, &windows)?;
        let overview = DesktopOverview::new()?;
        overview.set_overview_title(DESKTOPS.into());
        let overview_window = UiWindow::new(&overview, &windows)?;
        let notifications = NotificationCenter::new()?;
        let notifications_window = UiWindow::new(&notifications, &windows)?;
        let radio = RadioWindow::new()?;
        let radio_window = UiWindow::new(&radio, &windows)?;
        let launcher = AppLauncher::new()?;
        let launcher_window = UiWindow::new(&launcher, &windows)?;
        let clipboard = AppLauncher::new()?;
        clipboard.set_clipboard(true);
        let clipboard_window = UiWindow::new(&clipboard, &windows)?;
        let center = ControlCenter::new()?;
        center.set_wifi_share_font(fonts::monospace_family());
        let center_window = UiWindow::new(&center, &windows)?;
        let activity = ActivityWindow::new()?;
        let activity_window = UiWindow::new(&activity, &windows)?;
        let kde_connect = KdeConnectWindow::new()?;
        let kde_connect_window = UiWindow::new(&kde_connect, &windows)?;
        let system = SystemWindow::new()?;
        let system_window = UiWindow::new(&system, &windows)?;
        let toasts = ToastWindow::new()?;
        let toasts_window = UiWindow::new(&toasts, &windows)?;
        let picker = WallpaperPicker::new()?;
        let picker_window = UiWindow::new(&picker, &windows)?;
        let emojis = EmojiPicker::new()?;
        let emojis_window = UiWindow::new(&emojis, &windows)?;
        let games = GameCenter::new()?;
        let games_window = UiWindow::new(&games, &windows)?;
        let share = ShareWindow::new()?;
        let share_window = UiWindow::new(&share, &windows)?;
        let settings = SettingsWindow::new()?;
        let settings_window = UiWindow::new(&settings, &windows)?;
        Ok(Self {
            windows,
            calendar,
            calendar_window,
            menu,
            menu_window,
            tray,
            tray_window,
            preview,
            preview_window,
            overview,
            overview_window,
            notifications,
            notifications_window,
            radio,
            radio_window,
            launcher,
            launcher_window,
            clipboard,
            clipboard_window,
            center,
            center_window,
            activity,
            activity_window,
            kde_connect,
            kde_connect_window,
            system,
            system_window,
            toasts,
            toasts_window,
            picker,
            picker_window,
            emojis,
            emojis_window,
            games,
            games_window,
            share,
            share_window,
            settings,
            settings_window,
        })
    }

    /// Changes the colors of all popups. Every window has its own copy of them.
    fn apply_look(&self, look: &Look) {
        look.apply(&self.calendar.global::<Theme>());
        look.apply(&self.menu.global::<Theme>());
        look.apply(&self.tray.global::<Theme>());
        look.apply(&self.preview.global::<Theme>());
        look.apply(&self.overview.global::<Theme>());
        look.apply(&self.notifications.global::<Theme>());
        look.apply(&self.radio.global::<Theme>());
        look.apply(&self.launcher.global::<Theme>());
        look.apply(&self.clipboard.global::<Theme>());
        look.apply(&self.center.global::<Theme>());
        look.apply(&self.activity.global::<Theme>());
        look.apply(&self.kde_connect.global::<Theme>());
        look.apply(&self.system.global::<Theme>());
        look.apply(&self.toasts.global::<Theme>());
        look.apply(&self.picker.global::<Theme>());
        look.apply(&self.emojis.global::<Theme>());
        look.apply(&self.games.global::<Theme>());
        look.apply(&self.share.global::<Theme>());
        look.apply(&self.settings.global::<Theme>());
    }

    fn new_bar(&self) -> Result<BarUi, Box<dyn Error>> {
        let bar = TopBar::new()?;
        let arrangement = Arrangement::connect(&bar);
        let window = UiWindow::new(&bar, &self.windows)?;
        Ok(BarUi {
            bar,
            arrangement,
            window,
        })
    }

    fn connect(&self, events: &Sender<UiEvent>) {
        self.menu.on_back({
            let events = events.clone();
            move || emit(&events, UiEvent::MenuBack)
        });
        self.notifications.on_dismissed({
            let events = events.clone();
            move |index| {
                if let Ok(index) = usize::try_from(index) {
                    emit(&events, UiEvent::DismissNotification(index));
                }
            }
        });
        self.notifications.on_opened({
            let events = events.clone();
            move |index| {
                if let Ok(index) = usize::try_from(index) {
                    emit(&events, UiEvent::InvokeNotification(index, None));
                }
            }
        });
        self.notifications.on_invoked({
            let events = events.clone();
            move |index, action| {
                if let (Ok(index), Ok(action)) = (usize::try_from(index), usize::try_from(action)) {
                    emit(&events, UiEvent::InvokeNotification(index, Some(action)));
                }
            }
        });
        self.notifications.on_replied({
            let events = events.clone();
            move || emit(&events, UiEvent::SendReply)
        });
        self.toasts.on_replied({
            let events = events.clone();
            move || emit(&events, UiEvent::SendReply)
        });
        self.toasts.on_dismissed({
            let events = events.clone();
            move |index| {
                if let Ok(index) = usize::try_from(index) {
                    emit(&events, UiEvent::DismissToast(index));
                }
            }
        });
        self.toasts.on_opened({
            let events = events.clone();
            move |index| {
                if let Ok(index) = usize::try_from(index) {
                    emit(&events, UiEvent::InvokeToast(index, None));
                }
            }
        });
        self.toasts.on_invoked({
            let events = events.clone();
            move |index, action| {
                if let (Ok(index), Ok(action)) = (usize::try_from(index), usize::try_from(action)) {
                    emit(&events, UiEvent::InvokeToast(index, Some(action)));
                }
            }
        });
        self.notifications.on_cleared({
            let events = events.clone();
            move || emit(&events, UiEvent::ClearNotifications)
        });
        self.notifications.on_toggle_do_not_disturb({
            let events = events.clone();
            move || emit(&events, UiEvent::ToggleDoNotDisturb)
        });
        self.connect_center(events);
        self.connect_picker(events);
        emojis::connect(&self.emojis, {
            let events = events.clone();
            move |event| emit(&events, UiEvent::Emoji(event))
        });
        games_ui::connect(&self.games, {
            let events = events.clone();
            move |event| emit(&events, UiEvent::Game(event))
        });
        self.connect_share(events);
        self.connect_tray(events);
        self.connect_settings(events);
        let on_row = |event: fn(usize) -> UiEvent| {
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, event(row));
                }
            }
        };
        self.launcher.on_launched(on_row(UiEvent::LaunchRow));
        self.launcher.on_pointed(on_row(UiEvent::PointAtRow));
        self.launcher.on_scrolled({
            let events = events.clone();
            move |rows| emit(&events, UiEvent::ScrollLauncher(rows))
        });
        self.clipboard
            .on_launched(on_row(|row| UiEvent::Clipboard(ClipboardEvent::Copy(row))));
        self.clipboard
            .on_pointed(on_row(|row| UiEvent::Clipboard(ClipboardEvent::Point(row))));
        self.clipboard.on_removed(on_row(|row| {
            UiEvent::Clipboard(ClipboardEvent::Remove(row))
        }));
        self.clipboard.on_scrolled({
            let events = events.clone();
            move |rows| emit(&events, UiEvent::Clipboard(ClipboardEvent::Scroll(rows)))
        });
        self.clipboard.on_cleared({
            let events = events.clone();
            move || emit(&events, UiEvent::Clipboard(ClipboardEvent::Clear))
        });
        self.overview.on_select_desktop({
            let events = events.clone();
            move |workspace| emit(&events, UiEvent::SelectDesktop(workspace))
        });
        self.menu.on_selected({
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, UiEvent::SelectMenuRow(row));
                }
            }
        });
    }

    fn connect_tray(&self, events: &Sender<UiEvent>) {
        let on = |click: TrayClick| {
            let events = events.clone();
            move |index| {
                if let Ok(index) = usize::try_from(index) {
                    emit(&events, UiEvent::ClickTrayItem(index, click));
                }
            }
        };
        self.tray.on_activate(on(TrayClick::Activate));
        self.tray.on_open_menu(on(TrayClick::OpenMenu));
        self.tray
            .on_activate_secondary(on(TrayClick::ActivateSecondary));
        self.menu.on_toggle_icon({
            let events = events.clone();
            move || emit(&events, UiEvent::ToggleTrayIcon)
        });
    }

    fn connect_share(&self, events: &Sender<UiEvent>) {
        let on_tile = |event: fn(usize) -> ShareEvent| {
            let events = events.clone();
            move |tile| {
                if let Ok(tile) = usize::try_from(tile) {
                    emit(&events, UiEvent::Share(event(tile)));
                }
            }
        };
        self.share.on_picked(on_tile(ShareEvent::Pick));
        self.share.on_pointed(on_tile(ShareEvent::Point));
        self.share.on_scrolled({
            let events = events.clone();
            move |rows| emit(&events, UiEvent::Share(ShareEvent::Scroll(rows)))
        });
        self.share.on_show_screens({
            let events = events.clone();
            move |screens| {
                let page = if screens {
                    Page::Screens
                } else {
                    Page::Windows
                };
                emit(&events, UiEvent::Share(ShareEvent::Open(page)));
            }
        });
        self.share.on_select_region({
            let events = events.clone();
            move || emit(&events, UiEvent::Share(ShareEvent::SelectRegion))
        });
        self.share.on_toggle_restoring({
            let events = events.clone();
            move || emit(&events, UiEvent::Share(ShareEvent::ToggleRestoring))
        });
        self.share.on_canceled({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
    }

    /// Creates the window that covers a monitor while a part of it is selected. `index` is its
    /// position among them.
    fn new_color_picker(
        &self,
        picture: ScreenPicture,
        look: &Look,
        events: &Sender<UiEvent>,
    ) -> Result<(ColorPickerWindow, UiWindow), Box<dyn Error>> {
        let picker = ColorPickerWindow::new()?;
        let window = UiWindow::new(&picker, &self.windows)?;
        look.apply(&picker.global::<Theme>());
        let events = events.clone();
        color_picker::connect(&picker, picture, move |event| {
            emit(&events, UiEvent::Color(event));
        });
        Ok((picker, window))
    }

    fn new_dashboard(&self, look: &Look) -> Result<(DashboardWindow, UiWindow), Box<dyn Error>> {
        let dashboard = DashboardWindow::new()?;
        let window = UiWindow::new(&dashboard, &self.windows)?;
        look.apply(&dashboard.global::<Theme>());
        Ok((dashboard, window))
    }

    fn new_region(
        &self,
        index: usize,
        monitor: &str,
        look: &Look,
        events: &Sender<UiEvent>,
    ) -> Result<(RegionWindow, UiWindow), Box<dyn Error>> {
        let region = RegionWindow::new()?;
        let window = UiWindow::new(&region, &self.windows)?;
        look.apply(&region.global::<Theme>());
        region.set_monitor(monitor.into());
        region.on_selected({
            let events = events.clone();
            move |x, y, width, height| {
                let region = ScreenRegion {
                    x,
                    y,
                    width,
                    height,
                };
                emit(
                    &events,
                    UiEvent::Share(ShareEvent::PickRegion(index, region)),
                );
            }
        });
        region.on_canceled({
            let events = events.clone();
            move || emit(&events, UiEvent::Share(ShareEvent::CancelRegion))
        });
        Ok((region, window))
    }

    fn connect_picker(&self, events: &Sender<UiEvent>) {
        let on_tile = |event: fn(usize) -> PickerEvent| {
            let events = events.clone();
            move |tile| {
                if let Ok(tile) = usize::try_from(tile) {
                    emit(&events, UiEvent::Picker(event(tile)));
                }
            }
        };
        self.picker.on_picked(on_tile(PickerEvent::Pick));
        self.picker.on_pointed(on_tile(PickerEvent::Point));
        self.picker.on_scrolled({
            let events = events.clone();
            move |rows| emit(&events, UiEvent::Picker(PickerEvent::Scroll(rows)))
        });
        self.picker.on_random({
            let events = events.clone();
            move || emit(&events, UiEvent::Picker(PickerEvent::Random))
        });
        self.picker.on_restrict({
            let events = events.clone();
            move |restricted| emit(&events, UiEvent::Picker(PickerEvent::Restrict(restricted)))
        });
        self.picker.on_use_wallpaper_colors({
            let events = events.clone();
            move |is_used| {
                let colors = if is_used {
                    Colors::Wallpaper
                } else {
                    Colors::Cyberpunk
                };
                emit(&events, UiEvent::Picker(PickerEvent::UseColors(colors)));
            }
        });
        for window in [WALLPAPERS, SETTINGS] {
            let events = events.clone();
            let open = move || emit(&events, UiEvent::SwitchTo(window));
            if window == SETTINGS {
                self.center.on_settings(open);
            } else {
                self.center.on_wallpapers(open.clone());
                self.settings.on_wallpapers(open);
            }
        }
    }

    fn connect_settings(&self, events: &Sender<UiEvent>) {
        fn on<T: 'static>(
            events: &Sender<UiEvent>,
            event: impl Fn(T) -> SettingsEvent + 'static,
        ) -> impl Fn(T) + 'static {
            let events = events.clone();
            move |value| emit(&events, UiEvent::Settings(event(value)))
        }
        // An index that does not exist is ignored later.
        let index = |index: i32| usize::try_from(index).unwrap_or(usize::MAX);
        let settings = &self.settings;
        displays_ui::connect(settings, {
            let events = events.clone();
            move |event| emit(&events, UiEvent::Display(event))
        });
        settings.on_set_matugen(on(events, SettingsEvent::Matugen));
        settings.on_set_light(on(events, SettingsEvent::Light));
        settings.on_set_wallpaper_colors(on(events, SettingsEvent::WallpaperColors));
        settings.on_set_contrast(on(events, SettingsEvent::Contrast));
        settings.on_set_scheme(on(events, move |i| SettingsEvent::Scheme(index(i))));
        settings.on_toggle_template(on(events, move |i| SettingsEvent::Template(index(i))));
        settings.on_set_font(on(events, move |i| SettingsEvent::Font(index(i))));
        settings.on_set_font_kind(on(events, move |i| SettingsEvent::ClockFont(i == 1)));
        settings.on_set_glitch(on(events, SettingsEvent::Glitch));
        settings.on_set_duration(on(events, SettingsEvent::Duration));
        settings.on_select_screen(on(events, move |i| SettingsEvent::Screen(index(i))));
        let toggle_bars = on(events, |()| SettingsEvent::ToggleBars);
        settings.on_toggle_bars(move || toggle_bars(()));
        settings.on_set_bar_opacity(on(events, SettingsEvent::BarOpacity));
        settings.on_toggle_dashboard(on(events, move |i| {
            SettingsEvent::ToggleDashboard(index(i))
        }));
        settings.on_toggle_element(on(events, move |i| SettingsEvent::ToggleElement(index(i))));
        settings.on_move_element({
            let events = events.clone();
            move |element, forward| {
                let event = SettingsEvent::MoveElement(index(element), forward);
                emit(&events, UiEvent::Settings(event));
            }
        });
        let choose = |kind| {
            let events = events.clone();
            move || emit(&events, UiEvent::Choose(kind))
        };
        settings.on_choose_folder(choose(file_dialog::Kind::Folder));
        settings.on_choose_image(choose(file_dialog::Kind::Image));
        settings.on_choose_lock_picture(choose(file_dialog::Kind::LockPicture));
        let remove = on(events, |()| SettingsEvent::RemoveLockPicture);
        settings.on_remove_lock_picture(move || remove(()));
        settings.on_set_window_pictures(on(events, SettingsEvent::WindowPictures));
        settings.on_set_fingerprint(on(events, SettingsEvent::Fingerprint));
        settings.on_set_lock_music(on(events, SettingsEvent::LockMusic));
        settings.on_set_lock_sounds(on(events, SettingsEvent::LockSounds));
        settings.on_set_sound_style(on(events, move |i| SettingsEvent::SoundStyle(index(i))));
        settings.on_set_lock_volume(on(events, SettingsEvent::LockVolume));
        settings.on_play_lock_sounds({
            let events = events.clone();
            move || emit(&events, UiEvent::PlayLockSounds)
        });
        settings.on_set_lock_before_sleep(on(events, SettingsEvent::LockBeforeSleep));
        let reset = on(events, |()| SettingsEvent::Reset);
        settings.on_reset(move || reset(()));
        settings.on_select_page(on(events, move |i| SettingsEvent::Page(index(i))));
        settings.on_random_wallpaper({
            let events = events.clone();
            move || emit(&events, UiEvent::RandomWallpaper)
        });
        settings.on_drag({
            let events = events.clone();
            move || emit(&events, UiEvent::MoveSettings)
        });
        settings.on_closed({
            let events = events.clone();
            move || emit(&events, UiEvent::CloseSettings)
        });
    }

    fn connect_center(&self, events: &Sender<UiEvent>) {
        let on_click = |event: CenterEvent| {
            let events = events.clone();
            move || emit(&events, UiEvent::Center(event))
        };
        let on_volume = |direction: Direction| {
            let events = events.clone();
            move |share: f32| {
                let percent = (share * 100.0).round() as i32;
                let event = CenterEvent::SetVolume(direction, percent);
                emit(&events, UiEvent::Center(event));
            }
        };
        self.calendar.on_dismissed({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
        self.calendar.on_today({
            let events = events.clone();
            move || emit(&events, UiEvent::Calendar(CalendarEvent::Today))
        });
        self.calendar.on_turned({
            let events = events.clone();
            move |months| emit(&events, UiEvent::Calendar(CalendarEvent::Turn(months)))
        });
        self.calendar.on_selected({
            let events = events.clone();
            move |index| {
                if let Ok(index) = u32::try_from(index) {
                    emit(&events, UiEvent::Calendar(CalendarEvent::Select(index)));
                }
            }
        });
        self.system.on_dismissed({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
        self.activity.on_dismissed({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
        self.kde_connect.on_dismissed({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
        let center = &self.center;
        center.on_toggle_menu({
            let events = events.clone();
            move |menu| emit(&events, UiEvent::Center(CenterEvent::ToggleMenu(menu)))
        });
        center.on_dismissed({
            let events = events.clone();
            move || emit(&events, UiEvent::ClosePopup)
        });
        center.on_row_clicked({
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, UiEvent::Center(CenterEvent::ClickRow(row)));
                }
            }
        });
        center.on_forget_row({
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, UiEvent::Center(CenterEvent::ForgetRow(row)));
                }
            }
        });
        center.on_share_row({
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, UiEvent::Center(CenterEvent::ShareRow(row)));
                }
            }
        });
        center.on_close_wifi_share(on_click(CenterEvent::CloseWifiShare));
        center.on_copy_wifi({
            let events = events.clone();
            move |field| emit(&events, UiEvent::Center(CenterEvent::CopyWifi(field)))
        });
        center.on_set_row_volume({
            let events = events.clone();
            move |row, share| {
                if let Ok(row) = usize::try_from(row) {
                    let percent = (share * 100.0).round() as i32;
                    let event = CenterEvent::SetRowVolume(row, percent);
                    emit(&events, UiEvent::Center(event));
                }
            }
        });
        center.on_toggle_row_mute({
            let events = events.clone();
            move |row| {
                if let Ok(row) = usize::try_from(row) {
                    emit(&events, UiEvent::Center(CenterEvent::ToggleRowMute(row)));
                }
            }
        });
        center.on_toggle_wifi(on_click(CenterEvent::ToggleWifi));
        center.on_toggle_bluetooth(on_click(CenterEvent::ToggleBluetooth));
        center.on_toggle_vpn(on_click(CenterEvent::ToggleVpn));
        center.on_toggle_night(on_click(CenterEvent::ToggleNight));
        center.on_set_output(on_volume(Direction::Output));
        center.on_set_input(on_volume(Direction::Input));
        center.on_toggle_output(on_click(CenterEvent::ToggleMute(Direction::Output)));
        center.on_toggle_input(on_click(CenterEvent::ToggleMute(Direction::Input)));
        center.on_toggle_awake({
            let events = events.clone();
            move || emit(&events, UiEvent::ToggleIdleInhibitor)
        });
        center.on_pick_color({
            let events = events.clone();
            move || emit(&events, UiEvent::Color(ColorEvent::Start))
        });
        center.on_join(on_click(CenterEvent::Join));
        center.on_cancel_prompt(on_click(CenterEvent::CancelPrompt));
        center.on_lock(on_click(CenterEvent::Power(PowerAction::Lock)));
        center.on_log_out(on_click(CenterEvent::Power(PowerAction::LogOut)));
        center.on_suspend(on_click(CenterEvent::Power(PowerAction::Suspend)));
        center.on_restart(on_click(CenterEvent::Power(PowerAction::Restart)));
        center.on_shut_down(on_click(CenterEvent::Power(PowerAction::ShutDown)));
    }
}

fn show_levels(model: &VecModel<i32>, levels: &[i32]) {
    for (index, level) in levels.iter().enumerate() {
        if model.row_data(index) != Some(*level) {
            model.set_row_data(index, *level);
        }
    }
}

fn emit(events: &Sender<UiEvent>, event: UiEvent) {
    // The panel keeps the receiver for as long as the callbacks exist.
    let _ = events.send(event);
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

    let ui = Ui::new()?;
    let mut status = Status::default();
    status.read();

    let mut event_loop = EventLoop::try_new()?;
    let (snapshots, snapshot_source) = channel::channel();
    let actions = system::start(move |snapshot| snapshots.send(snapshot).is_ok())?;
    center_ui::connect_display_effects(&ui.center, &actions);
    let (ui_event_sender, ui_events) = mpsc::channel();
    kde_connect::connect(&ui.kde_connect, &actions, {
        let sender = ui_event_sender.clone();
        move |device| emit(&sender, UiEvent::ShareKdeFile(device))
    });
    ui.connect(&ui_event_sender);
    let (tray_updates, tray_source) = channel::channel();
    let tray = tray::start(move |update| tray_updates.send(update).is_ok())?;

    let (notification_updates, notification_source) = channel::channel();
    let notification_requests =
        notifications::start(move |update| notification_updates.send(update).is_ok())?;

    let (media_updates, media_source) = channel::channel();
    let media_requests = media::start(move |update| media_updates.send(update).is_ok())?;
    radio::connect(&ui.radio, &media_requests);

    let (level_updates, level_source) = channel::channel();
    let visualizer = visualizer::start(move |update| level_updates.send(update).is_ok())?;
    let (output_levels, output_level_source) = channel::channel();
    let output_visualizer = visualizer::start(move |update| output_levels.send(update).is_ok())?;

    let (desktop_updates, desktop_source) = channel::channel();
    let switcher = hyprland::start(move |state| desktop_updates.send(state).is_ok())?;

    let (catalogs, catalog_source) = channel::channel();
    let catalog_requests = launcher::start(move |catalog| catalogs.send(catalog).is_ok())?;

    let (copies, copy_source) = channel::channel();
    let copy_requests = clipboard::start(move |entry| copies.send(entry).is_ok())?;

    let (color_pictures, color_source) = channel::channel();
    let (center_updates, center_source) = channel::channel();
    let center_requests = center::start(move |state| center_updates.send(state).is_ok())?;

    let (usages, usage_source) = channel::channel();
    activity::start(move |current| usages.send(current).is_ok())?;
    let (found_updates, update_source) = channel::channel();
    let update_requests = updates::start(move |updates| found_updates.send(updates).is_ok())?;
    activity_ui::connect(&ui.activity, &update_requests);

    let (agendas, agenda_source) = channel::channel();
    let agenda_requests = agenda::start(move |events| agendas.send(events).is_ok())?;

    let directory = config::config_home().ok_or("there is no home directory")?;
    let config = Config::load(directory.join("rillway"));
    let wallpapers = wallpaper::start()?;
    let (schemes, scheme_source) = channel::channel();
    let theme_requests = theme::start(move |scheme| schemes.send(scheme).is_ok())?;
    let (previews, preview_source) = channel::channel();
    let preview_requests =
        theme::start_previews(move |scheme, colors| previews.send((scheme, colors)).is_ok())?;
    let (display_updates, display_source) = channel::channel();
    let display_requests = displays::start(move |update| display_updates.send(update).is_ok())?;
    let (thumbnails, thumbnail_source) = channel::channel();
    let thumbnail_requests = thumbnails::start(move |update| thumbnails.send(update).is_ok())?;
    let (game_updates, game_source) = channel::channel();
    let game_requests = games::start(move |update| game_updates.send(update).is_ok())?;
    let (banners, banner_source) = channel::channel();
    let banner_requests =
        games::start_banners(move |id, pixels, size| banners.send((id, pixels, size)).is_ok())?;
    let (file_results, file_source) = channel::channel::<FileResult>();
    let (pictures, picture_source) = channel::channel();
    let picture_requests =
        thumbnails::start_previews(move |path, pixels| pictures.send((path, pixels)).is_ok())?;
    let (avatars, avatar_source) = channel::channel();
    // Only the picture in the settings needs to know who it is.
    let user = User::current()
        .inspect_err(|error| eprintln!("rillway: could not find the user: {error}"))
        .unwrap_or_default();
    ui.settings.set_initial(user.initial().into());
    let avatar_requests = avatar::start(user, move |chosen, avatar| {
        avatars.send((chosen, avatar)).is_ok()
    })?;
    let default_look = Look::read(&ui.calendar.global::<Theme>());

    let (reports, report_source) = channel::channel();
    let monitor = monitor::start(move |report| reports.send(report).is_ok())?;
    monitor_ui::connect(&ui.system, &monitor);

    guard::start()?;
    let (calls, call_source) = channel::channel();
    if let Err(error) = ipc::start(move |call| calls.send(call).is_ok(), actions.clone()) {
        eprintln!("rillway: commands are unavailable: {error}");
    }

    let levels = Rc::new(VecModel::from(vec![0; visualizer::BARS]));
    ui.radio.set_levels(ModelRc::from(levels.clone()));
    let small_levels = Rc::new(VecModel::from(vec![0; visualizer::SMALL_BARS]));

    let (share_updates, share_source) = channel::channel();

    let mut panel = Panel {
        connection: connection.clone(),
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        pool: SlotPool::new(1, &shm)?,
        shm,
        compositor,
        layer_shell,
        xdg_shell: XdgShell::bind(&globals, &qh)?,
        exporter: globals.bind(&qh, 1..=1, ()).ok(),
        qh: qh.clone(),
        // These protocols are optional; the panel works without the features they enable.
        viewporter: globals.bind(&qh, 1..=1, ()).ok(),
        window_capture: globals.bind(&qh, 1..=1, ()).ok(),
        cursor_shapes: CursorShapeManager::bind(&globals, &qh).ok(),
        pointer: None,
        keyboard: None,
        loop_handle: event_loop.handle(),
        is_ctrl_pressed: false,
        launcher: Launcher::default(),
        catalog_requests,
        copied: Copies::default(),
        copy_requests,
        center: CenterView::default(),
        center_requests,
        activity: ActivityView::default(),
        monitor,
        report: Report::default(),
        calendar: CalendarView::default(),
        agenda_requests,
        config,
        wallpapers,
        shown_wallpapers: Wallpapers::default(),
        theme_requests,
        shown_theme: None,
        scheme: None,
        look: default_look.clone(),
        default_look,
        picker: Picker::default(),
        emojis: Emojis::load(),
        games: GameLibrary::default(),
        game_requests,
        banner_requests,
        share: None,
        share_number: 0,
        share_updates,
        regions: None,
        color_picker: None,
        color_number: 0,
        color_pictures,
        idle_inhibit_manager: globals.bind(&qh, 1..=1, ()).ok(),
        idle_inhibitor: None,
        stays_awake: false,
        dashboards: Vec::new(),
        thumbnail_requests,
        settings: SettingsView::default(),
        displays: DisplayEditor::default(),
        display_requests,
        settings_surface: None,
        is_settings_focused: false,
        is_file_dialog_open: false,
        kde_share_device: None,
        file_results,
        last_press: None,
        preview_requests,
        shown_previews: None,
        picture_requests,
        shown_picture: None,
        avatar_requests,
        shown_avatar: None,
        // Filled as soon as the event loop reports the outputs.
        bars: Vec::new(),
        next_bar_id: 0,
        popup: None,
        popup_bar: None,
        closing: None,
        reveal: Reveal::default(),
        hovered: None,
        preview: None,
        overview: None,
        click_catchers: Vec::new(),
        ui,
        ui_event_sender,
        ui_events,
        actions,
        status,
        snapshot: Snapshot::default(),
        switcher,
        desktops: State::default(),
        tray,
        tray_items: Vec::new(),
        hidden_tray: Vec::new(),
        history: History::default(),
        notification_requests,
        do_not_disturb: false,
        toasts: Toasts::default(),
        toast_surface: None,
        toast_bar: None,
        toasts_hovered: false,
        reply: None,
        reply_on_toast: false,
        occupied: (0, 0),
        players: Players::default(),
        artwork: None,
        media_requests,
        visualizer,
        output_visualizer,
        output_levels: Rc::new(VecModel::default()),
        levels,
        small_levels,
        menu: None,
        overlay: None,
        menu_anchor: Rc::default(),
    };

    event_loop
        .handle()
        .insert_source(snapshot_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(snapshot) = event {
                center_ui::show_display_effects(&panel.ui.center, snapshot.display_effects);
                for bar in &panel.bars {
                    controls::show(&bar.ui, &snapshot);
                    snapshot.kde_connect.show_on_bar(&bar.ui);
                    // The readings can change the layout.
                    bar.update_input_region(&panel.compositor);
                }
                if panel.overlay == Some(KDE_CONNECT)
                    && panel.snapshot.kde_connect != snapshot.kde_connect
                {
                    snapshot.kde_connect.show(&panel.ui.kde_connect);
                }
                if panel.snapshot.kde_connect_completed != snapshot.kde_connect_completed {
                    panel.ui.kde_connect.set_request_complete(true);
                }
                panel.snapshot = snapshot;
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
    event_loop
        .handle()
        .insert_source(notification_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(update) = event {
                panel.update_notifications(update);
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(media_source, |event, _, panel: &mut Panel| match event {
            ChannelEvent::Msg(media::Update::Players(players)) => panel.show_players(players),
            ChannelEvent::Msg(media::Update::Artwork(artwork)) => {
                panel.artwork = artwork;
                panel.show_artwork();
            }
            ChannelEvent::Closed => {}
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(catalog_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(catalog) = event {
                panel.launcher.update(catalog);
                panel.show_launcher();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(copy_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(entry) = event {
                panel.copied.add(entry);
                panel.show_clipboard();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(color_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((number, pictures)) = event {
                panel.show_color_picker(number, pictures);
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(center_source, |event, _, panel: &mut Panel| {
            match event {
                ChannelEvent::Msg(center::Update::State(state)) => panel.center.update(*state),
                ChannelEvent::Msg(center::Update::WifiShare(id, result)) => {
                    panel.center.update_wifi_share(id, result);
                }
                ChannelEvent::Closed => return,
            }
            panel.show_center();
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(display_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(update) = event {
                panel.displays.update(update, Instant::now());
                panel.show_displays();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(scheme_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(result) = event {
                panel
                    .settings
                    .set_problem(result.as_ref().err().cloned().unwrap_or_default());
                if let Ok(scheme) = result {
                    panel.scheme = Some(scheme);
                    panel.apply_look();
                }
                panel.show_settings();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(file_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((kind, result)) = event {
                panel.use_file(kind, result);
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(picture_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((path, pixels)) = event
                && panel.shown_picture == Some(path)
            {
                let (width, height) = thumbnails::PREVIEW_SIZE;
                let pixels =
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&pixels, width, height);
                panel.ui.settings.set_picture(Image::from_rgba8(pixels));
                panel.ui.settings.set_has_picture(true);
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(avatar_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((chosen, avatar)) = event
                && panel.shown_avatar == Some(chosen)
            {
                let settings = &panel.ui.settings;
                settings.set_has_lock_picture(avatar.is_some());
                if let Some(avatar) = &avatar {
                    settings.set_lock_picture(Image::from_rgba8(avatar.pixels.clone()));
                }
                panel.settings.set_avatar(avatar);
                panel.show_settings();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(preview_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((scheme, preview)) = event {
                panel.settings.update_preview(scheme, preview);
                panel.show_settings();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(game_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(update) = event {
                let has_new_games = matches!(update, games::Update::Games(_));
                panel.games.update(update);
                panel.show_games();
                if has_new_games {
                    panel.request_banner();
                }
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(banner_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((id, pixels, size)) = event {
                panel.games.set_banner(id, &pixels, size);
                panel.show_games();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(thumbnail_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(update) = event {
                panel.picker.update(update);
                panel.show_picker();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(share_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg((number, update)) = event {
                panel.update_share(number, update);
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(agenda_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(events) = event {
                panel.calendar.update_events(events);
                panel.show_calendar();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(report_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(report) = event {
                panel.report = report;
                panel.show_system();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(usage_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(usages) = event {
                panel.activity.usages = usages;
                panel.show_activity();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(update_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(updates) = event {
                panel.activity.updates = Some(updates);
                panel.show_activity();
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(call_source, |event, _, panel: &mut Panel| {
            match event {
                ChannelEvent::Msg(Call::Command(command, reply)) => {
                    // The caller may have given up.
                    let _ = reply.send(panel.perform(command));
                }
                ChannelEvent::Msg(Call::Share(request, reply)) => {
                    panel.ask_what_to_share(SharePicker::new(request, reply));
                }
                ChannelEvent::Closed => {}
            }
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(level_source, |event, _, panel: &mut Panel| match event {
            ChannelEvent::Msg(visualizer::Update::Levels(levels)) => {
                show_levels(&panel.small_levels, &visualizer::shrink(&levels));
                show_levels(&panel.levels, levels.as_slice());
            }
            ChannelEvent::Msg(visualizer::Update::Unavailable) => {
                panel.levels.clear();
                panel.small_levels.clear();
            }
            ChannelEvent::Closed => {}
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(
            output_level_source,
            |event, _, panel: &mut Panel| match event {
                ChannelEvent::Msg(visualizer::Update::Levels(levels)) => {
                    if panel.output_levels.row_count() == 0 {
                        panel.output_levels.set_vec(levels.to_vec());
                    } else {
                        show_levels(&panel.output_levels, levels.as_slice());
                    }
                }
                ChannelEvent::Msg(visualizer::Update::Unavailable) => panel.output_levels.clear(),
                ChannelEvent::Closed => {}
            },
        )
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(desktop_source, |event, _, panel: &mut Panel| {
            if let ChannelEvent::Msg(state) = event {
                panel.desktops = state;
                for bar in &mut panel.bars {
                    let is_hover_lost = bar.show_desktops(&panel.desktops, &panel.compositor);
                    if is_hover_lost && panel.hovered.is_some_and(|hovered| hovered.bar == bar.id) {
                        panel.hovered = None;
                    }
                }
                panel.update_overview();
            }
        })
        .map_err(|error| error.error)?;
    WaylandSource::new(connection, queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;

    panel.apply_settings();

    let mut next_update = Instant::now() + Duration::from_secs(1);
    loop {
        let mut timeout = next_update.saturating_duration_since(Instant::now());
        if let Some(timer) = duration_until_next_timer_update() {
            timeout = timeout.min(timer);
        }
        if let Some(delay) = panel.preview_delay(Instant::now()) {
            timeout = timeout.min(delay);
        }
        if panel.needs_animation_step() {
            timeout = timeout.min(ANIMATION_STEP);
        }
        if let Some(delay) = panel.toasts.next_step(panel.are_toasts_paused()) {
            timeout = timeout.min(delay);
        }
        event_loop.dispatch(timeout, &mut panel)?;
        update_timers_and_animations();
        panel.handle_ui_events();
        let now = Instant::now();
        if now >= next_update {
            panel.status.read();
            let kde_connect_available = kde_connect::available();
            for bar in &panel.bars {
                bar.ui.set_kde_connect_available(kde_connect_available);
                panel.status.show(&bar.ui);
                // The widths and availability of elements can change.
                bar.update_input_region(&panel.compositor);
            }
            if panel
                .settings
                .set_kde_connect_available(kde_connect_available)
            {
                panel.show_settings();
            }
            panel.show_system();
            for dashboard in &panel.dashboards {
                dashboard::show_time(&dashboard.ui, &panel.status);
            }
            if panel.config.reload() {
                panel.apply_settings();
            }
            panel.calendar.update_today(Local::now().date_naive());
            panel.show_calendar();
            let request = panel.displays.tick(now);
            panel.request_displays(request);
            next_update = now + Duration::from_secs(1);
        }
        panel.advance_popup(now);
        panel.update_preview(now);
        panel.advance_toasts(now);
        panel.draw()?;
    }
}

impl Drop for SettingsSurface {
    fn drop(&mut self) {
        if let Some(exported) = &self.exported {
            exported.destroy();
        }
    }
}

/// The window with the settings.
struct SettingsSurface {
    surface: SlintSurface<XdgWindow>,
    /// Lets dialogs of other programs belong to the window. Known once the compositor sent it.
    exported: Option<ZxdgExportedV2>,
    handle: Option<String>,
    /// How large it begins.
    size: (u32, u32),
    /// Whether it still pretends that its size cannot change.
    is_fixed: bool,
}

/// A surface showing the contents of one Slint window.
struct SlintSurface<S = LayerSurface> {
    layer: S,
    ui: UiWindow,
    /// How much to enlarge the contents at a size.
    zoom: fn((u32, u32)) -> f32,
    format: wl_shm::Format,
    buffer: Option<Buffer>,
    pixels: Vec<PremultipliedRgbaColor>,
    logical_size: Option<(u32, u32)>,
    scale: u32,
    /// Whether the compositor has yet to ask for the next frame.
    frame_pending: bool,
}

impl<S: WaylandSurface> SlintSurface<S> {
    fn new(layer: S, ui: UiWindow) -> Self {
        Self {
            layer,
            ui,
            zoom: |_| 1.0,
            format: wl_shm::Format::Argb8888,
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
                scale_factor: self.scale as f32 * (self.zoom)((width, height)),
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
            None => pool.create_buffer(width, height, width * 4, self.format)?.0,
        };
        let bytes = pool.canvas(&buffer).ok_or("the new buffer is in use")?;
        for (pixel, bytes) in self.pixels.iter().zip(bytes.as_chunks_mut::<4>().0) {
            *bytes = argb8888(*pixel);
        }

        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(self.scale as i32);
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, width, height);
        surface.frame(qh, FrameCallbackData(surface.clone()));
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

/// A desktop under the pointer.
#[derive(Clone, Copy)]
struct Hovered {
    bar: BarId,
    workspace: i32,
    /// The middle of its cell.
    middle: f32,
    since: Instant,
}

/// The window below a hovered desktop. It takes no input.
struct Preview {
    surface: SlintSurface,
    reveal: Reveal,
    bar: BarId,
    view: PreviewView,
    left: i32,
    pictures: Vec<PendingPicture>,
}

/// The contents of the popup that shows all desktops.
struct Overview {
    view: OverviewView,
    pictures: Vec<PendingPicture>,
}

/// The workspace to switch to as soon as the compositor has handled all previous requests.
struct SwitchAfterSync(i32);

/// A picture that is being taken, and where to show it.
struct PendingPicture {
    capture: Capture,
    tile: Tile,
}

/// The bar of one output.
struct Bar {
    id: BarId,
    output: wl_output::WlOutput,
    /// The name of the output, such as `DP-1`.
    output_name: String,
    ui: TopBar,
    arrangement: Arrangement,
    surface: SlintSurface,
    focus: FocusView,
}

impl Bar {
    /// Returns whether a hovered desktop has lost its hover state.
    fn show_desktops(&mut self, state: &State, compositor: &CompositorState) -> bool {
        let is_replaced = controls::show_desktops(&self.ui, state, &self.output_name);
        // The number of desktops can change.
        self.update_input_region(compositor);

        let window = state.focused_window(&self.output_name);
        self.focus.show(&self.ui, window, self.surface.scale);
        is_replaced
    }

    fn show_tray(&self, items: &[tray::Item], hidden: &[String], compositor: &CompositorState) {
        tray_ui::show_items(&self.ui, items, hidden, self.surface.scale);
        // The plate grows and shrinks with the number of icons.
        self.update_input_region(compositor);
    }

    /// Windows can use the space of an empty bar. Applied by the next commit.
    fn reserve_space(&self) {
        self.surface
            .layer
            .set_exclusive_zone(self.reserved_height() as i32);
    }

    fn reserved_height(&self) -> u32 {
        if self.arrangement.is_empty() {
            0
        } else {
            BAR_HEIGHT
        }
    }

    /// Below an element if possible, or else where it would usually be.
    fn placement(&self, element: Element, width: u32) -> Placement {
        let section = Arrangement::section(&self.ui, element);
        let middle = section
            .shown
            .then_some((section.touch_left + section.touch_right) / 2.0);
        self.placement_at(element, middle, width)
    }

    /// The tray icons that are not in the bar.
    fn collapsed_tray<'a>(
        &self,
        items: &'a [tray::Item],
        hidden: &[String],
    ) -> Vec<&'a tray::Item> {
        let room = usize::try_from(self.ui.get_tray_icons()).unwrap_or(0);
        tray_ui::outside_bar(items, hidden, room)
    }

    /// The middle of the arrow after the tray icons, if it is shown.
    fn tray_arrow(&self) -> Option<f32> {
        self.ui
            .get_has_tray_arrow()
            .then(|| self.ui.get_tray_arrow_middle())
    }

    /// Below a position within the element.
    fn placement_at(&self, element: Element, middle: Option<f32>, width: u32) -> Placement {
        let available = self.surface.logical_size.map_or(0, |(width, _)| width) as i32;
        let width = width as i32;
        let Some((side, middle)) = self.arrangement.side(element).zip(middle) else {
            return match BarLayout::default().side(element) {
                Some(Side::Left) => Placement::Left(0),
                Some(Side::Right) => Placement::Right(0),
                Some(Side::Center) | None => Placement::Center,
            };
        };
        let left = (middle as i32 - width / 2).clamp(0, (available - width).max(0));
        match side {
            Side::Left => Placement::Left(left),
            Side::Center if (middle * 2.0 - available as f32).abs() < 2.0 => Placement::Center,
            Side::Center | Side::Right => Placement::Right((available - width - left).max(0)),
        }
    }

    fn update_input_region(&self, compositor: &CompositorState) {
        let Some((width, height)) = self.surface.logical_size else {
            return;
        };
        match Region::new(compositor) {
            Ok(region) => {
                for element in Element::ALL {
                    // The title of the window is only there to be read.
                    let section = Arrangement::section(&self.ui, element);
                    if section.shown && element != Element::Window {
                        let left = section.touch_left as i32;
                        let right = (section.touch_right.ceil() as i32).min(width as i32);
                        region.add(left, 0, right - left, height as i32);
                    }
                }
                // Applied by the commit of the redraw that follows any layout change.
                self.surface
                    .layer
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
            Err(error) => eprintln!("rillway: could not set the input region: {error}"),
        }
    }
}

/// An invisible surface over the free part of an output that notices clicks outside the popup.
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

/// Surfaces that cover whole monitors until the user has selected something.
struct Covers<W: ComponentHandle> {
    screens: Vec<Cover<W>>,
    /// The memory of a pool is only released with it.
    pool: SlotPool,
}

struct Cover<W: ComponentHandle> {
    monitor: String,
    ui: W,
    surface: SlintSurface,
}

impl<W: ComponentHandle> Covers<W> {
    fn surfaces(&mut self) -> impl Iterator<Item = &mut SlintSurface> {
        self.screens.iter_mut().map(|cover| &mut cover.surface)
    }

    fn has(&self, surface: &wl_surface::WlSurface) -> bool {
        let mut surfaces = self.screens.iter().map(|cover| &cover.surface);
        surfaces.any(|known| known.layer.wl_surface() == surface)
    }

    fn draw(&mut self, qh: &QueueHandle<Panel>) -> Result<(), Box<dyn Error>> {
        for cover in &mut self.screens {
            cover.surface.draw(&mut self.pool, qh)?;
        }
        Ok(())
    }
}

impl<W: ComponentHandle> Drop for Cover<W> {
    fn drop(&mut self) {
        // Slint keeps shown components alive.
        if let Err(error) = self.ui.hide() {
            eprintln!("rillway: could not release the cover of a monitor: {error}");
        }
    }
}

/// Covers one output behind the windows. It takes no input.
struct Dashboard {
    /// The name of the output.
    monitor: String,
    ui: DashboardWindow,
    surface: SlintSurface,
    /// It covers a whole monitor, and the memory of a pool is only released with it.
    pool: SlotPool,
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        // Slint keeps shown components alive.
        if let Err(error) = self.ui.hide() {
            eprintln!("rillway: could not release a dashboard: {error}");
        }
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
            .data::<PointerData<()>>()
            .and_then(PointerData::latest_enter_serial);
        if let (Some(shapes), Some(serial)) = (&self.shapes, serial) {
            shapes.set_shape(serial, shape);
            self.shape = Some(shape);
        }
    }
}

/// What was chosen in a file dialog.
type FileResult = (file_dialog::Kind, Result<Option<PathBuf>, String>);

struct Panel {
    connection: Connection,
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    pool: SlotPool,
    compositor: CompositorState,
    layer_shell: LayerShell,
    /// Creates normal windows.
    xdg_shell: XdgShell,
    exporter: Option<ZxdgExporterV2>,
    qh: QueueHandle<Self>,
    viewporter: Option<WpViewporter>,
    window_capture: Option<HyprlandToplevelExportManagerV1>,
    cursor_shapes: Option<CursorShapeManager>,
    pointer: Option<Pointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Repeats keys that are held down.
    loop_handle: LoopHandle<'static, Self>,
    is_ctrl_pressed: bool,
    launcher: Launcher,
    /// Asks for the applications again.
    catalog_requests: Sender<()>,
    copied: Copies,
    /// Copies something again.
    copy_requests: channel::Sender<Arc<Content>>,
    center: CenterView,
    center_requests: Sender<center::Request>,
    activity: ActivityView,
    /// Starts and stops the measurements for the system window.
    monitor: Sender<monitor::Request>,
    /// The latest one.
    report: Report,
    calendar: CalendarView,
    /// Reads the events for the calendar.
    agenda_requests: Sender<AgendaRequest>,
    config: Config,
    wallpapers: channel::Sender<Wallpapers>,
    /// What was sent last.
    shown_wallpapers: Wallpapers,
    theme_requests: Sender<ThemeRequest>,
    shown_theme: Option<ThemeRequest>,
    /// The colors of the wallpaper.
    scheme: Option<Scheme>,
    look: Look,
    default_look: Look,
    picker: Picker,
    emojis: Emojis,
    games: GameLibrary,
    game_requests: Sender<(u32, u32)>,
    banner_requests: Sender<games::Banner>,
    /// The question what to share while it is open.
    share: Option<SharePicker>,
    /// Counts the questions, because pictures for a previous one can still arrive.
    share_number: u32,
    share_updates: channel::Sender<(u32, share_picker::Update)>,
    /// Set instead of `popup` while a part of a monitor is selected.
    regions: Option<Covers<RegionWindow>>,
    /// While a color is being picked.
    color_picker: Option<Covers<ColorPickerWindow>>,
    /// Tells the pictures from those that are no longer wanted.
    color_number: u32,
    color_pictures: channel::Sender<(u32, Vec<(String, ScreenPicture)>)>,
    idle_inhibit_manager: Option<ZwpIdleInhibitManagerV1>,
    /// Belongs to the surface of a bar.
    idle_inhibitor: Option<(BarId, ZwpIdleInhibitorV1)>,
    stays_awake: bool,
    dashboards: Vec<Dashboard>,
    thumbnail_requests: Sender<PathBuf>,
    settings: SettingsView,
    settings_surface: Option<SettingsSurface>,
    is_settings_focused: bool,
    is_file_dialog_open: bool,
    kde_share_device: Option<String>,
    file_results: channel::Sender<FileResult>,
    /// The last time a button was pressed, which allows to move a window.
    last_press: Option<(wl_seat::WlSeat, u32)>,
    displays: DisplayEditor,
    display_requests: Sender<displays::Request>,
    preview_requests: Sender<ThemeRequest>,
    shown_previews: Option<ThemeRequest>,
    /// Reads the wallpaper for the settings.
    picture_requests: Sender<PathBuf>,
    shown_picture: Option<PathBuf>,
    avatar_requests: Sender<String>,
    /// The setting that the picture on the page of the lock screen belongs to.
    shown_avatar: Option<String>,
    bars: Vec<Bar>,
    next_bar_id: u32,
    /// The control center or a tray menu; only one is open at a time.
    popup: Option<SlintSurface>,
    /// The bar that `popup` was opened from.
    popup_bar: Option<BarId>,
    /// The previous popup while it folds up.
    closing: Option<SlintSurface>,
    /// Belongs to `popup`, or else to `closing`.
    reveal: Reveal,
    hovered: Option<Hovered>,
    preview: Option<Preview>,
    /// Set while `popup` shows the desktops.
    overview: Option<Overview>,
    /// One for each output while a popup is open.
    click_catchers: Vec<ClickCatcher>,
    ui: Ui,
    ui_event_sender: Sender<UiEvent>,
    ui_events: Receiver<UiEvent>,
    actions: Sender<Action>,
    status: Status,
    snapshot: Snapshot,
    /// Switches to a workspace; `None` outside of Hyprland.
    switcher: Option<Sender<i32>>,
    desktops: State,
    tray: Sender<Request>,
    tray_items: Vec<tray::Item>,
    /// The IDs of those that are only in the window behind the arrow.
    hidden_tray: Vec<String>,
    history: History,
    notification_requests: Sender<notifications::Request>,
    do_not_disturb: bool,
    /// The notifications on the screen, and the surface for all of them.
    toasts: Toasts,
    toast_surface: Option<SlintSurface>,
    /// The bar whose output shows them.
    toast_bar: Option<BarId>,
    toasts_hovered: bool,
    /// The answer that is being written.
    reply: Option<Reply>,
    /// Whether that happens on the screen instead of in the notification center.
    reply_on_toast: bool,
    /// How much is covered by the open popup, from the left and from the right edge.
    occupied: (i32, i32),

    players: Players,
    /// The picture of the current title.
    artwork: Option<Artwork>,
    media_requests: Sender<media::Request>,
    /// Receives whose sound to visualize, or `None` to stop.
    visualizer: Sender<Option<visualizer::Source>>,
    output_visualizer: Sender<Option<visualizer::Source>>,
    output_levels: Rc<VecModel<i32>>,
    /// The heights of its bars in the radio.
    levels: Rc<VecModel<i32>>,
    /// The same for the small one, which all outputs share.
    small_levels: Rc<VecModel<i32>>,
    menu: Option<MenuView>,
    /// The title of the open overlay.
    overlay: Option<&'static str>,
    /// The bar and position of the tray icon that was used last.
    menu_anchor: Rc<Cell<Option<(BarId, f32)>>>,
}

impl Panel {
    fn add_bar(&mut self, output: wl_output::WlOutput) -> Result<(), Box<dyn Error>> {
        let id = BarId(self.next_bar_id);
        self.next_bar_id += 1;
        let output_name = self
            .outputs
            .info(&output)
            .and_then(|info| info.name)
            .unwrap_or_default();
        let contents = self.ui.new_bar()?;
        contents
            .bar
            .set_kde_connect_available(kde_connect::available());
        self.snapshot.kde_connect.show_on_bar(&contents.bar);
        let settings = &self.config.settings().bar;
        let layout = BarLayout::new(settings, &output_name);
        contents.arrangement.set(&contents.bar, layout);
        contents.bar.set_plate_solidity(settings.opacity);
        contents.connect(id, &self.ui_event_sender);
        controls::connect(&contents.bar, self.actions.clone());
        let anchor = self.menu_anchor.clone();
        tray_ui::connect(&contents.bar, &self.tray, move |middle| {
            anchor.set(Some((id, middle)));
        });
        if let Some(switcher) = self.switcher.clone() {
            contents.bar.on_select_desktop(move |workspace| {
                if switcher.send(workspace).is_err() {
                    eprintln!("rillway: the desktop switcher has stopped");
                }
            });
        }
        self.look.apply(&contents.bar.global::<Theme>());
        self.status.show(&contents.bar);
        media::connect(&contents.bar, &self.media_requests);
        media::show(&contents.bar, self.players.current());
        contents
            .bar
            .set_media_levels(ModelRc::from(self.small_levels.clone()));
        self.show_notification_count(&contents.bar);
        self.activity.show_on_bar(&contents.bar);
        controls::show(&contents.bar, &self.snapshot);

        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some("rillway"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, BAR_HEIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let mut bar = Bar {
            id,
            output_name,
            output,
            ui: contents.bar,
            arrangement: contents.arrangement,
            surface: SlintSurface::new(layer, contents.window),
            focus: FocusView::default(),
        };
        bar.reserve_space();
        bar.surface.layer.commit();
        bar.show_desktops(&self.desktops, &self.compositor);
        bar.show_tray(&self.tray_items, &self.hidden_tray, &self.compositor);
        self.bars.push(bar);
        self.update_dashboards();
        self.update_idle_inhibitor();
        Ok(())
    }

    /// Removes the bar of an output that is gone, together with its popup.
    fn remove_bar(&mut self, is_gone: impl Fn(&Bar) -> bool) {
        let Some(index) = self.bars.iter().position(is_gone) else {
            return;
        };
        let bar = self.bars.remove(index);
        if self.popup_bar == Some(bar.id) {
            self.close_popup();
            self.closing = None;
        }
        if self.toast_bar == Some(bar.id) {
            // Continues on another output.
            self.close_toasts();
        }
        if self.hovered.is_some_and(|hovered| hovered.bar == bar.id) {
            self.hovered = None;
        }
        self.preview.take_if(|preview| preview.bar == bar.id);
        // Slint keeps shown components alive.
        if let Err(error) = bar.ui.hide() {
            eprintln!("rillway: could not release a bar: {error}");
        }
        self.update_dashboards();
        self.update_idle_inhibitor();
    }

    fn bar(&self, id: BarId) -> Option<&Bar> {
        self.bars.iter().find(|bar| bar.id == id)
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let bars = self.bars.iter_mut().map(|bar| &mut bar.surface);
        let preview = self.preview.iter_mut().map(|preview| &mut preview.surface);
        for surface in bars
            .chain(&mut self.popup)
            .chain(&mut self.closing)
            .chain(&mut self.toast_surface)
            .chain(preview)
        {
            surface.draw(&mut self.pool, &self.qh)?;
        }
        if let Some(settings) = &mut self.settings_surface {
            settings.surface.draw(&mut self.pool, &self.qh)?;
        }
        if let Some(regions) = &mut self.regions {
            regions.draw(&self.qh)?;
        }
        if let Some(picker) = &mut self.color_picker {
            picker.draw(&self.qh)?;
        }
        for dashboard in &mut self.dashboards {
            if let Some(size) = dashboard.surface.logical_size {
                let reserved = self
                    .bars
                    .iter()
                    .find(|bar| bar.output_name == dashboard.monitor)
                    .map_or(0, Bar::reserved_height);
                dashboard
                    .ui
                    .set_top_inset(reserved as f32 / dashboard::zoom(size));
            }
            dashboard.surface.draw(&mut dashboard.pool, &self.qh)?;
        }
        Ok(())
    }

    /// Whether an animation is running that no frame callback will continue.
    fn needs_animation_step(&self) -> bool {
        let popup = self.popup.iter().chain(&self.closing);
        let is_waiting =
            |surface: &SlintSurface| surface.logical_size.is_some() && !surface.frame_pending;
        let are_settings_moving = self.settings_surface.as_ref().is_some_and(|settings| {
            let surface = &settings.surface;
            surface.logical_size.is_some()
                && !surface.frame_pending
                && surface.ui.window.has_active_animations()
        });
        are_settings_moving
            || popup
                .clone()
                .any(|popup| is_waiting(popup) && self.reveal.is_moving())
            || self
                .preview
                .as_ref()
                .is_some_and(|preview| is_waiting(&preview.surface) && preview.reveal.is_moving())
            || self
                .bars
                .iter()
                .map(|bar| &bar.surface)
                .chain(popup)
                .chain(&self.toast_surface)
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
        let is_overview_gone = self.overview.is_none() && self.closing.is_none();
        if is_overview_gone && self.ui.overview.get_desktops().row_count() > 0 {
            // Stops the animation of locked windows and frees the pictures.
            self.ui.overview.set_desktops(ModelRc::default());
        }
        let is_share_gone = self.overlay != Some(SHARE) && self.closing.is_none();
        if is_share_gone && self.ui.share.get_tiles().row_count() > 0 {
            self.ui.share.set_tiles(ModelRc::default());
        }
    }

    /// How long to wait until the hovered desktop may get a preview.
    fn preview_delay(&self, now: Instant) -> Option<Duration> {
        let due = self.hovered?.since + PREVIEW_DELAY;
        due.checked_duration_since(now)
            .filter(|delay| !delay.is_zero())
    }

    /// Opens, changes or closes the preview to match the hovered desktop.
    fn update_preview(&mut self, now: Instant) {
        let wanted = self
            .hovered
            .filter(|hovered| {
                let is_open = self
                    .preview
                    .as_ref()
                    .is_some_and(|preview| preview.bar == hovered.bar);
                // Moving on to another desktop does not have to wait again.
                self.popup.is_none() && (is_open || now >= hovered.since + PREVIEW_DELAY)
            })
            .and_then(|hovered| {
                let monitor = &self.bar(hovered.bar)?.output_name;
                let view = PreviewView::new(&self.desktops, monitor, hovered.workspace)?;
                Some((hovered, view))
            });
        if let Some((hovered, view)) = wanted {
            self.show_preview(hovered, view);
        } else if let Some(preview) = &mut self.preview
            && preview.reveal.opening
        {
            preview.reveal.close();
        }

        let Some(preview) = &mut self.preview else {
            // Stops the clock of the locked windows.
            self.ui.preview.set_reveal(0.0);
            return;
        };
        if preview.surface.logical_size.is_some() && preview.reveal.is_moving() {
            preview.reveal.advance(now);
            self.ui.preview.set_reveal(preview.reveal.visible());
        }
        if !preview.reveal.is_moving() && !preview.reveal.opening {
            self.preview = None;
        }
    }

    fn show_preview(&mut self, hovered: Hovered, view: PreviewView) {
        let Some(bar) = self.bar(hovered.bar) else {
            return;
        };
        let (output, scale) = (bar.output.clone(), bar.surface.scale);
        let bar_width = bar.surface.logical_size.map_or(0, |size| size.0) as i32;
        let size = view.window_size();
        let width = size.0 as i32;
        let left = (hovered.middle as i32 - width / 2).clamp(0, (bar_width - width).max(0));
        let is_left = bar.arrangement.side(Element::Desktops) == Some(Side::Left);
        self.ui.preview.set_mirrored(is_left);

        if let Some(preview) = &mut self.preview
            && preview.bar == hovered.bar
        {
            if !preview.reveal.opening {
                preview.reveal.reopen();
            }
            if preview.view != view || preview.left != left {
                let pictures = view.show(&self.ui.preview);
                preview.pictures =
                    take_pictures(self.window_capture.as_ref(), &self.qh, pictures, scale);
                let layer = &preview.surface.layer;
                layer.set_size(size.0, size.1);
                layer.set_margin(POPUP_GAP, 0, 0, left);
                layer.commit();
                preview.view = view;
                preview.left = left;
            }
            return;
        }

        // Released first because the window can only be shown once.
        self.preview = None;
        let pictures = view.show(&self.ui.preview);
        self.ui.preview.set_reveal(0.0);
        let surface = self.compositor.create_surface(&self.qh);
        match Region::new(&self.compositor) {
            // Empty, so that the pointer never enters the preview.
            Ok(region) => surface.set_input_region(Some(region.wl_region())),
            Err(error) => eprintln!("rillway: could not set the input region: {error}"),
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("rillway-desktop-preview"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(size.0, size.1);
        layer.set_margin(POPUP_GAP, 0, 0, left);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let mut surface = SlintSurface::new(layer, self.ui.preview_window.clone());
        surface.scale = scale;
        let pictures = take_pictures(self.window_capture.as_ref(), &self.qh, pictures, scale);
        self.preview = Some(Preview {
            pictures,
            surface,
            reveal: Reveal::open(),
            bar: hovered.bar,
            view,
            left,
        });
    }

    fn show_reveal(&self) {
        // Only one popup is visible at a time.
        let visible = self.reveal.visible();
        self.ui.calendar.set_reveal(visible);
        self.ui.menu.set_reveal(visible);
        self.ui.tray.set_reveal(visible);
        self.ui.overview.set_reveal(visible);
        self.ui.notifications.set_reveal(visible);
        self.ui.radio.set_reveal(visible);
        self.ui.launcher.set_reveal(visible);
        self.ui.clipboard.set_reveal(visible);
        self.ui.center.set_reveal(visible);
        self.ui.activity.set_reveal(visible);
        self.ui.kde_connect.set_reveal(visible);
        self.ui.system.set_reveal(visible);
        self.ui.picker.set_reveal(visible);
        self.ui.emojis.set_reveal(visible);
        self.ui.games.set_reveal(visible);
        self.ui.share.set_reveal(visible);
    }

    fn handle_ui_events(&mut self) {
        while let Ok(event) = self.ui_events.try_recv() {
            match event {
                UiEvent::ToggleOverlay(bar, title) => {
                    let was_open = self.popup_bar == Some(bar) && self.overlay == Some(title);
                    self.close_popup();
                    if !was_open {
                        self.open_window(bar, title);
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
                UiEvent::ClickTrayItem(index, click) => self.click_tray_item(index, click),
                UiEvent::ToggleTrayIcon => self.toggle_tray_icon(),
                UiEvent::EnterDesktop(bar, workspace, middle) => {
                    self.hovered = Some(Hovered {
                        bar,
                        workspace,
                        middle,
                        since: Instant::now(),
                    });
                }
                UiEvent::LeaveDesktop(bar, workspace) => {
                    // The next desktop may already have reported itself.
                    self.hovered
                        .take_if(|hovered| hovered.bar == bar && hovered.workspace == workspace);
                }
                UiEvent::SelectDesktop(workspace) => {
                    self.close_popup();
                    // Closing returns the keyboard to the last window, which shows its desktop
                    // again. The switch has to wait until the compositor is done with that.
                    self.connection
                        .display()
                        .sync(&self.qh, SwitchAfterSync(workspace));
                }
                UiEvent::DismissNotification(index) => {
                    let key = self.history.dismiss(index);
                    self.announce_dismissed(key);
                }
                UiEvent::DismissToast(index) => {
                    if let Some(entry) = self.toasts.get(index) {
                        self.history.remove(&entry.key);
                        self.announce_dismissed([entry.key.clone()]);
                    }
                }
                UiEvent::InvokeToast(index, action) => {
                    if let Some(entry) = self.toasts.get(index) {
                        self.invoke(entry, action, true);
                    }
                }
                UiEvent::SendReply => self.send_reply(),
                UiEvent::InvokeNotification(index, action) => {
                    if let Some(entry) = self.history.get(index) {
                        self.invoke(entry, action, false);
                    }
                }
                UiEvent::ClearNotifications => {
                    let keys = self.history.clear();
                    self.announce_dismissed(keys);
                }
                UiEvent::ToggleDoNotDisturb => {
                    self.set_do_not_disturb(!self.do_not_disturb);
                }
                UiEvent::LaunchRow(row) => {
                    self.launcher.select_row(row);
                    self.launch();
                }
                UiEvent::PointAtRow(row) => {
                    self.launcher.select_row(row);
                    self.show_launcher();
                }
                UiEvent::ClosePopup => self.close_popup(),
                UiEvent::Calendar(event) => self.change_calendar(event),
                UiEvent::Picker(event) => self.handle_picker(event),
                UiEvent::Game(event) => {
                    let game = self.games.handle(event).cloned();
                    self.play(game);
                }
                UiEvent::Share(event) => self.handle_share(event),
                UiEvent::Clipboard(event) => {
                    let content = self.copied.handle(event);
                    self.copy(content);
                }
                UiEvent::Emoji(event) => {
                    let text = self.emojis.handle(event);
                    self.paste_emojis(text);
                }
                UiEvent::Settings(event) => self.handle_settings(event),
                UiEvent::Display(event) => self.change_displays(event),
                UiEvent::MoveSettings => self.move_settings(),
                UiEvent::RandomWallpaper => {
                    let result = self
                        .random_wallpaper()
                        .and_then(|image| self.set_wallpaper(&image, None));
                    if let Err(error) = result {
                        eprintln!("rillway: could not change the wallpaper: {error}");
                    }
                }
                UiEvent::PlayLockSounds => {
                    sounds::preview(&self.config.settings().lock);
                }
                UiEvent::Choose(kind) => self.open_file_dialog(kind),
                UiEvent::ShareKdeFile(device) => {
                    if self.is_file_dialog_open {
                        self.ui.kde_connect.set_request_complete(true);
                    } else {
                        self.kde_share_device = Some(device);
                        self.open_file_dialog(file_dialog::Kind::ShareFile);
                    }
                }
                UiEvent::CloseSettings => self.close_settings(),
                UiEvent::SwitchTo(window) => {
                    // The settings can open another window, too.
                    let bar = self.popup_bar.or(self.focused_bar().map(|bar| bar.id));
                    if let Some(bar) = bar {
                        self.close_popup();
                        self.open_window(bar, window);
                    }
                }
                UiEvent::ToggleIdleInhibitor => self.set_stays_awake(!self.stays_awake),
                UiEvent::Color(event) => self.handle_color(event),
                UiEvent::Center(event) => {
                    let request = self.center.handle(event);
                    if let CenterEvent::CopyWifi(field) = event
                        && let Some(text) = self.center.wifi_copy_text(field)
                    {
                        let copied = self
                            .copy_requests
                            .send(Arc::new(Content::SecretText(text)))
                            .is_ok();
                        self.center.wifi_copy_status(copied);
                    }
                    if let CenterEvent::Power(_) = event {
                        // Would otherwise keep the keyboard from the lock screen.
                        self.close_popup();
                    }
                    self.show_center();
                    self.request_center(request);
                }
                UiEvent::ScrollLauncher(rows) => {
                    self.launcher.scroll(rows as isize);
                    self.show_launcher();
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

    /// Closes nothing, so another window has to be closed before.
    fn open_window(&mut self, bar: BarId, title: &'static str) {
        // It would cover the window.
        self.color_picker = None;
        match title {
            DESKTOPS => self.open_overview(bar),
            NOTIFICATIONS => self.open_notifications(bar),
            RADIO => self.open_radio(bar),
            APPS => self.open_launcher(bar),
            CONTROL_CENTER => self.open_center(bar),
            ACTIVITY => self.open_activity(bar),
            KDE_CONNECT => self.open_kde_connect(bar),
            SYSTEM => self.open_system(bar),
            CALENDAR => self.open_calendar(bar),
            TRAY => self.open_tray(bar),
            WALLPAPERS => self.open_picker(bar),
            GAMES => self.open_games(bar),
            CLIPBOARD => self.open_clipboard(bar),
            EMOJIS => self.open_emojis(bar, None),
            SETTINGS => self.open_settings(),
            _ => {}
        }
    }

    /// Carries out a command from the command line and returns what to print.
    fn perform(&mut self, command: PanelCommand) -> Result<String, String> {
        match command {
            PanelCommand::Window(ipc::Window::Settings, change) => {
                // Independent of the others, because it is a normal window.
                let is_open = self.settings_surface.is_some();
                if change.apply(is_open) == is_open {
                    return Ok(String::new());
                }
                if is_open {
                    self.close_settings();
                } else {
                    self.close_popup();
                    self.open_settings();
                }
            }
            PanelCommand::Window(window, change) => {
                let title = match window {
                    ipc::Window::Launcher => APPS,
                    ipc::Window::Notifications => NOTIFICATIONS,
                    ipc::Window::Radio => RADIO,
                    ipc::Window::Calendar => CALENDAR,
                    ipc::Window::System => SYSTEM,
                    ipc::Window::ControlCenter => CONTROL_CENTER,
                    ipc::Window::Desktops => DESKTOPS,
                    ipc::Window::Activity => ACTIVITY,
                    ipc::Window::Wallpapers => WALLPAPERS,
                    ipc::Window::Games => GAMES,
                    ipc::Window::Clipboard => CLIPBOARD,
                    ipc::Window::Emojis => EMOJIS,
                    ipc::Window::Tray => TRAY,
                    ipc::Window::Settings => SETTINGS,
                };
                let is_open = self.overlay == Some(title);
                if change.apply(is_open) == is_open {
                    return Ok(String::new());
                }
                self.close_popup();
                let at_pointer = match window {
                    ipc::Window::Launcher => Self::open_launcher_at_pointer,
                    ipc::Window::Games => Self::open_games_at_pointer,
                    ipc::Window::Emojis => Self::open_emojis_at_pointer,
                    _ => |_: &mut Self| false,
                };
                if !is_open && at_pointer(self) {
                    return Ok(String::new());
                }
                if !is_open {
                    let bar = self.focused_bar().ok_or("there is no bar")?.id;
                    self.open_window(bar, title);
                    if self.overlay != Some(title) {
                        return Err(match window {
                            ipc::Window::Radio => "no media player is running",
                            ipc::Window::Tray => "no tray icons are hidden",
                            _ => "the window is unavailable",
                        }
                        .into());
                    }
                }
            }
            PanelCommand::CloseWindow => self.close_popup(),
            PanelCommand::DoNotDisturb(change) => {
                if let Some(change) = change {
                    self.set_do_not_disturb(change.apply(self.do_not_disturb));
                }
                return Ok(if self.do_not_disturb { "on" } else { "off" }.into());
            }
            PanelCommand::Bars(change) => {
                let is_on = self.config.settings().bar.enabled;
                let new = change.map_or(is_on, |change| change.apply(is_on));
                if new != is_on {
                    self.save_settings(&[(&["bar", "enabled"], Some(toml_edit::value(new)))]);
                    if self.config.settings().bar.enabled != new {
                        return Err("could not save the settings".into());
                    }
                }
                return Ok(if new { "on" } else { "off" }.into());
            }
            PanelCommand::IdleInhibitor(change) => {
                if let Some(change) = change {
                    self.set_stays_awake(change.apply(self.stays_awake));
                    if self.stays_awake && self.idle_inhibitor.is_none() {
                        self.set_stays_awake(false);
                        return Err("the compositor does not support it".into());
                    }
                }
                return Ok(if self.stays_awake { "on" } else { "off" }.into());
            }
            PanelCommand::PickColor => self.start_color_picker(),
            PanelCommand::Wallpaper(image) => {
                let image = match image {
                    Some(image) if thumbnails::is_image(&image) => image,
                    Some(_) => return Err("only JPEG, PNG and WebP images are supported".into()),
                    None => self.random_wallpaper()?,
                };
                self.set_wallpaper(&image, None)?;
            }
            PanelCommand::Media(key) => {
                if self.players.current().is_none() {
                    return Err("no media player is running".into());
                }
                self.request_media(match key {
                    MediaKey::Toggle => media::Request::Toggle,
                    MediaKey::Next => media::Request::Next,
                    MediaKey::Previous => media::Request::Previous,
                });
            }
        }
        Ok(String::new())
    }

    /// Below the menu icon.
    fn open_launcher(&mut self, id: BarId) {
        let layout = launcher::Layout::FULL;
        let Some(bar) = self.bar(id) else {
            return;
        };
        let placement = bar.placement(Element::Apps, layout.size.0);
        bar.ui.set_open_overlay(APPS.into());
        self.show_launcher_window(id, layout, placement);
    }

    /// Returns `None` if the position of the pointer is unknown, as without Hyprland.
    fn pointer_spot(&self) -> Option<PointerSpot> {
        if !hyprland::is_running() {
            return None;
        }
        let position = hyprland::pointer_position()
            .inspect_err(|error| eprintln!("rillway: could not find the pointer: {error}"))
            .ok()?;
        let (monitor, pointer) = self.desktops.locate(position)?;
        let bar = self.bars.iter().find(|bar| bar.output_name == monitor)?;
        Some(PointerSpot {
            bar: bar.id,
            pointer,
            screen: self.desktops.monitor_size(monitor)?,
        })
    }

    /// Opens a larger launcher next to the pointer. Returns whether its position is known.
    fn open_launcher_at_pointer(&mut self) -> bool {
        let Some(spot) = self.pointer_spot() else {
            return false;
        };
        let Some(bar) = self.bar(spot.bar) else {
            return false;
        };
        let layout = launcher::Layout::AT_POINTER;
        let size = (layout.size.0, self.limit_height(bar, layout.size.1));
        let placement = Placement::next_to(spot.pointer, size, spot.screen);
        // It would cover the window.
        self.color_picker = None;
        self.show_launcher_window(spot.bar, layout, placement);
        true
    }

    fn show_launcher_window(&mut self, id: BarId, layout: launcher::Layout, placement: Placement) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let size = (layout.size.0, self.limit_height(bar, layout.size.1));
        self.overlay = Some(APPS);
        self.ui.launcher.set_mirrored(placement.is_left());
        self.launcher.open(layout);
        // Finds what was installed in the meantime. Until then, the known ones are shown.
        if self.catalog_requests.send(()).is_err() {
            eprintln!("rillway: the list of applications is no longer updated");
        }
        self.open_popup(
            id,
            self.ui.launcher_window.clone(),
            size,
            placement,
            "rillway-launcher",
        );
        self.show_launcher();
    }

    fn open_clipboard(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = launcher::Layout::FULL.size;
        let height = self.limit_height(bar, height);
        self.overlay = Some(CLIPBOARD);
        self.copied.reset();
        // No part of the bar belongs to it.
        self.open_popup(
            id,
            self.ui.clipboard_window.clone(),
            (width, height),
            Placement::Center,
            "rillway-clipboard",
        );
        self.show_clipboard();
    }

    fn show_clipboard(&self) {
        if self.overlay == Some(CLIPBOARD) {
            self.copied.show(&self.ui.clipboard);
        }
    }

    /// Copies what was chosen, if anything was, and updates the window.
    fn copy(&mut self, content: Option<Arc<Content>>) {
        self.show_clipboard();
        if let Some(content) = content {
            if self.copy_requests.send(content).is_err() {
                eprintln!("rillway: the clipboard history has stopped");
            }
            self.close_popup();
        }
    }

    /// Opens next to the pointer. Returns whether its position is known.
    fn open_emojis_at_pointer(&mut self) -> bool {
        let Some(spot) = self.pointer_spot() else {
            return false;
        };
        // It would cover the window.
        self.color_picker = None;
        self.open_emojis(spot.bar, Some(&spot));
        true
    }

    fn open_emojis(&mut self, id: BarId, spot: Option<&PointerSpot>) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let height = self.limit_height(bar, u32::MAX);
        let size = self.emojis.open(height);
        let placement = spot.map_or(Placement::Center, |spot| {
            Placement::next_to(spot.pointer, size, spot.screen)
        });
        self.overlay = Some(EMOJIS);
        self.open_popup(
            id,
            self.ui.emojis_window.clone(),
            size,
            placement,
            "rillway-emojis",
        );
        self.emojis.show(&self.ui.emojis);
    }

    /// Copies and pastes what was chosen, if anything was, and updates the window.
    fn paste_emojis(&mut self, text: Option<String>) {
        self.emojis.show(&self.ui.emojis);
        if let Some(text) = text {
            // Has to be closed first, because it has the keyboard.
            self.close_popup();
            if self
                .copy_requests
                .send(Arc::new(Content::Text(text)))
                .is_err()
            {
                eprintln!("rillway: the clipboard history has stopped");
            } else {
                emojis::paste();
            }
        }
    }

    fn open_center(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = center_ui::SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::ControlCenter, width);
        bar.ui.set_open_overlay(CONTROL_CENTER.into());
        self.overlay = Some(CONTROL_CENTER);
        self.ui.center.set_mirrored(placement.is_left());
        self.open_popup(
            id,
            self.ui.center_window.clone(),
            (width, height),
            placement,
            "rillway-control-center",
        );
        // The previous state until the new one arrives.
        self.show_center();
        self.request_center(Some(center::Request::Watch(true)));
    }

    fn open_activity(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = activity_ui::SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::Activity, width);
        bar.ui.set_open_overlay(ACTIVITY.into());
        self.overlay = Some(ACTIVITY);
        self.ui.activity.set_mirrored(placement.is_left());
        self.open_popup(
            id,
            self.ui.activity_window.clone(),
            (width, height),
            placement,
            "rillway-activity",
        );
    }

    fn open_kde_connect(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = kde_connect::SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::KdeConnect, width);
        bar.ui.set_open_overlay(KDE_CONNECT.into());
        self.overlay = Some(KDE_CONNECT);
        self.ui.kde_connect.set_mirrored(placement.is_left());
        self.ui.kde_connect.set_adding(false);
        self.snapshot.kde_connect.show(&self.ui.kde_connect);
        self.open_popup(
            id,
            self.ui.kde_connect_window.clone(),
            (width, height),
            placement,
            "rillway-kde-connect",
        );
    }

    fn open_system(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = monitor_ui::SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::System, width);
        bar.ui.set_open_overlay(SYSTEM.into());
        self.overlay = Some(SYSTEM);
        self.ui.system.set_mirrored(placement.is_left());
        self.open_popup(
            id,
            self.ui.system_window.clone(),
            (width, height),
            placement,
            "rillway-system",
        );
        // The previous measurements until the new ones arrive.
        self.show_system();
        self.watch_system();
    }

    fn show_system(&self) {
        if self.overlay == Some(SYSTEM) {
            self.show_measurements(&self.ui.system.global::<SystemState>());
        }
        for dashboard in &self.dashboards {
            self.show_measurements(&dashboard.ui.global::<SystemState>());
        }
    }

    fn show_measurements(&self, state: &SystemState) {
        monitor_ui::show_status(state, &self.status);
        monitor_ui::show(state, &self.report, &self.snapshot);
    }

    /// Adds and removes dashboards until those in the settings are shown.
    fn update_dashboards(&mut self) {
        let wanted = &self.config.settings().dashboard.monitors;
        self.dashboards.retain(|dashboard| {
            let has_output = self
                .bars
                .iter()
                .any(|bar| bar.output_name == dashboard.monitor);
            has_output && wanted.contains(&dashboard.monitor)
        });
        for bar in &self.bars {
            let is_shown = self
                .dashboards
                .iter()
                .any(|dashboard| dashboard.monitor == bar.output_name);
            if is_shown || !wanted.contains(&bar.output_name) {
                continue;
            }
            match self.new_dashboard(bar) {
                Ok(dashboard) => self.dashboards.push(dashboard),
                Err(error) => eprintln!("rillway: could not add a dashboard: {error}"),
            }
        }
        self.watch_system();
        self.watch_output_audio();
    }

    fn watch_output_audio(&self) {
        let source = (!self.dashboards.is_empty()).then_some(visualizer::Source::DefaultOutput);
        let _ = self.output_visualizer.send(source);
    }

    fn new_dashboard(&self, bar: &Bar) -> Result<Dashboard, Box<dyn Error>> {
        let (ui, window) = self.ui.new_dashboard(&self.look)?;
        dashboard::show_platform(&ui);
        dashboard::show_time(&ui, &self.status);
        dashboard::show_media(&ui, self.players.current());
        ui.set_spectrum_maximum(visualizer::MAX_LEVEL);
        ui.set_spectrum(ModelRc::from(self.output_levels.clone()));
        self.show_measurements(&ui.global::<SystemState>());
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Background,
            Some("rillway-dashboard"),
            Some(&bar.output),
        );
        layer.set_anchor(Anchor::all());
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // Clicks reach what is behind it.
        let nothing = Region::new(&self.compositor)?;
        layer
            .wl_surface()
            .set_input_region(Some(nothing.wl_region()));
        layer.commit();
        let mut surface = SlintSurface::new(layer, window);
        surface.zoom = dashboard::zoom;
        // A rounded fractional scale can leave the last row or column untouched by Slint.
        // Publish the dashboard as opaque across the whole Wayland buffer.
        surface.format = wl_shm::Format::Xrgb8888;
        surface.scale = bar.surface.scale;
        Ok(Dashboard {
            monitor: bar.output_name.clone(),
            ui,
            surface,
            // Grows as soon as the size is known.
            pool: SlotPool::new(1, &self.shm)?,
        })
    }

    /// Measures only while something shows it.
    fn watch_system(&self) {
        let is_watched = self.overlay == Some(SYSTEM) || !self.dashboards.is_empty();
        if self
            .monitor
            .send(monitor::Request::Watch(is_watched))
            .is_err()
        {
            eprintln!("rillway: the system monitor has stopped");
        }
    }

    fn show_activity(&self) {
        self.activity.show(&self.ui.activity);
        for bar in &self.bars {
            self.activity.show_on_bar(&bar.ui);
            bar.update_input_region(&self.compositor);
        }
    }

    fn show_center(&mut self) {
        if self.overlay == Some(CONTROL_CENTER) {
            self.center.show(&self.ui.center);
        }
    }

    fn request_center(&self, request: Option<center::Request>) {
        if let Some(request) = request
            && self.center_requests.send(request).is_err()
        {
            eprintln!("rillway: the control center has stopped");
        }
    }

    fn show_launcher(&mut self) {
        if self.overlay == Some(APPS) {
            let scale = self.popup.as_ref().map_or(1, |popup| popup.scale);
            self.launcher.show(&self.ui.launcher, scale);
        }
    }

    fn launch(&mut self) {
        if self.launcher.launch() {
            self.close_popup();
        }
    }

    fn press_key(&mut self, event: &KeyEvent) {
        if self.color_picker.is_some() {
            if event.keysym == Keysym::Escape {
                self.color_picker = None;
            }
        } else if self.regions.is_some() {
            if event.keysym == Keysym::Escape {
                self.handle_share(ShareEvent::CancelRegion);
            }
        } else if self.is_settings_focused {
            self.press_settings_key(event);
        } else if let Some(reply) = &mut self.reply {
            if event.keysym == Keysym::Escape {
                self.end_reply();
            } else if let Some(key) =
                LauncherKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed)
            {
                if key == LauncherKey::Launch {
                    self.send_reply();
                } else {
                    reply.edit(&key);
                    self.show_notifications();
                }
            }
        } else if self.overlay == Some(CONTROL_CENTER) && self.center.is_sharing_wifi() {
            if event.keysym == Keysym::Escape {
                self.center.handle(CenterEvent::CloseWifiShare);
                self.show_center();
            }
        } else if self.overlay == Some(CONTROL_CENTER) && self.center.is_asking() {
            if event.keysym == Keysym::Escape {
                let request = self.center.handle(CenterEvent::CancelPrompt);
                self.request_center(request);
            } else if let Some(key) =
                LauncherKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed)
            {
                let request = self.center.press(key);
                self.request_center(request);
            }
            self.show_center();
        } else if event.keysym == Keysym::Escape {
            self.close_popup();
        } else if self.overlay == Some(CALENDAR) {
            if let Some(event) = CalendarEvent::read(event.keysym) {
                self.change_calendar(event);
            }
        } else if self.overlay == Some(WALLPAPERS) {
            if let Some(key) = GridKey::read(event.keysym) {
                self.handle_picker(PickerEvent::Key(key));
            }
        } else if self.overlay == Some(GAMES) {
            let key = GameKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed);
            if let Some(key) = key {
                let game = self.games.press(&key).cloned();
                self.play(game);
            }
        } else if self.overlay == Some(EMOJIS) {
            let key = EmojiKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed);
            if let Some(key) = key {
                let text = self.emojis.press(&key);
                self.paste_emojis(text);
            }
        } else if self.overlay == Some(SHARE) {
            let key = ShareKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed);
            if let (Some(key), Some(share)) = (key, &mut self.share) {
                let choice = share.press(key);
                self.finish_share(choice);
            }
        } else if self.overlay == Some(CLIPBOARD) {
            if event.keysym == Keysym::Delete {
                self.copied.remove();
                self.show_clipboard();
            } else if let Some(key) =
                LauncherKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed)
            {
                let content = self.copied.press(&key);
                self.copy(content);
            }
        } else if self.overlay == Some(APPS)
            && let Some(key) =
                LauncherKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed)
        {
            if self.launcher.handle(key) {
                self.launch();
            } else {
                self.show_launcher();
            }
        }
    }

    fn open_games(&mut self, id: BarId) {
        self.show_games_window(id, games_ui::Layout::Full, None);
    }

    /// Opens a small library next to the pointer. Returns whether its position is known.
    fn open_games_at_pointer(&mut self) -> bool {
        let Some(spot) = self.pointer_spot() else {
            return false;
        };
        // It would cover the window.
        self.color_picker = None;
        self.show_games_window(spot.bar, games_ui::Layout::AtPointer, Some(&spot));
        true
    }

    fn show_games_window(
        &mut self,
        id: BarId,
        layout: games_ui::Layout,
        spot: Option<&PointerSpot>,
    ) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (height, scale) = (self.limit_height(bar, u32::MAX), bar.surface.scale);
        let size = self.games.open(layout, height, scale);
        let placement = spot.map_or(Placement::Center, |spot| {
            Placement::next_to(spot.pointer, size, spot.screen)
        });
        // Finds what was installed in the meantime. Until then, the known ones are shown.
        if self.game_requests.send(self.games.cover_size()).is_err() {
            eprintln!("rillway: the list of games is no longer updated");
        }
        self.overlay = Some(GAMES);
        self.show_games();
        self.request_banner();
        self.open_popup(
            id,
            self.ui.games_window.clone(),
            size,
            placement,
            "rillway-games",
        );
    }

    fn show_games(&mut self) {
        if self.overlay == Some(GAMES) {
            self.games.show(&self.ui.games);
        }
    }

    fn request_banner(&self) {
        if self.overlay == Some(GAMES)
            && let Some(request) = self.games.wanted_banner()
            && self.banner_requests.send(request).is_err()
        {
            eprintln!("rillway: the pictures of games are no longer loaded");
        }
    }

    /// Starts the game if one was chosen. Otherwise, another one may be selected now.
    fn play(&mut self, game: Option<Game>) {
        if let Some(game) = game {
            games::play(&game);
            self.close_popup();
        } else {
            self.show_games();
            self.request_banner();
        }
    }

    fn open_picker(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let settings = &self.config.settings().wallpaper;
        let is_special = settings
            .monitors
            .get(&bar.output_name)
            .is_some_and(|image| !image.is_empty());
        let current = Wallpapers::new(settings);
        let folder = config::expand(&settings.folder);
        let (monitor, height) = (bar.output_name.clone(), self.limit_height(bar, u32::MAX));
        // Where the control center was, so that the pointer is already there.
        let placement = bar.placement(Element::ControlCenter, wallpaper_ui::WIDTH);
        let size = self.picker.open(&monitor, is_special, height);
        self.picker.select_image(current.image_for(&monitor));
        if self.thumbnail_requests.send(folder).is_err() {
            eprintln!("rillway: the search for wallpapers has stopped");
        }
        self.overlay = Some(WALLPAPERS);
        self.ui.picker.set_mirrored(placement.is_left());
        self.show_picker();
        self.open_popup(
            id,
            self.ui.picker_window.clone(),
            size,
            placement,
            "rillway-wallpapers",
        );
    }

    /// Opens the window as soon as there are pictures of the monitors, which it would cover.
    fn ask_what_to_share(&mut self, share: SharePicker) {
        let Some(bar) = self.focused_bar() else {
            share.fail("there is no bar");
            return;
        };
        let scale = bar.surface.scale;
        self.close_popup();
        // Some programs ask twice in a row, and the pictures of the monitors would show the
        // previous window folding up.
        self.closing = None;
        if let Err(error) = self.connection.flush() {
            eprintln!("rillway: could not hide the previous window: {error}");
        }
        self.share_number = self.share_number.wrapping_add(1);
        let number = self.share_number;
        let updates = self.share_updates.clone();
        let publish = move |update| updates.send((number, update)).is_ok();
        match share_picker::take_pictures(share.request.clone(), scale, publish) {
            Ok(()) => self.share = Some(share),
            Err(error) => share.fail(&error.to_string()),
        }
    }

    fn update_share(&mut self, number: u32, update: share_picker::Update) {
        let scale = self.focused_bar().map_or(1, |bar| bar.surface.scale);
        let is_first = matches!(update, share_picker::Update::Screens(..));
        let Some(share) = self.share.as_mut().filter(|_| number == self.share_number) else {
            return;
        };
        share.update(update, scale);
        if is_first {
            self.open_share();
        } else {
            self.show_share();
        }
    }

    fn open_share(&mut self) {
        // Something else may have opened while the pictures were taken.
        if let Some(share) = self.share.take() {
            self.close_popup();
            self.share = Some(share);
        }
        let Some(bar) = self.focused_bar() else {
            self.share = None;
            return;
        };
        let (id, room) = (bar.id, self.limit_height(bar, u32::MAX));
        let Some(share) = &mut self.share else {
            return;
        };
        let size = share.size(room);
        self.overlay = Some(SHARE);
        self.ui.share.invoke_forget_pointer();
        // No part of the bar belongs to it.
        self.open_popup(
            id,
            self.ui.share_window.clone(),
            size,
            Placement::Center,
            "rillway-share-picker",
        );
        self.show_share();
    }

    fn show_share(&self) {
        if let (Some(SHARE), Some(share)) = (self.overlay, &self.share) {
            share.show(&self.ui.share);
        }
    }

    /// Answers with what was chosen, if anything was, and updates the window otherwise.
    fn finish_share(&mut self, choice: Option<String>) {
        if let Some(choice) = choice {
            let share = self.share.take();
            self.close_popup();
            if let Some(share) = share {
                share.answer(choice);
            }
            return;
        }
        let bar = self.popup_bar.and_then(|id| self.bar(id));
        let room = bar.map(|bar| self.limit_height(bar, u32::MAX));
        if let (Some(share), Some(popup), Some(room)) = (&mut self.share, &self.popup, room) {
            // The pages have different numbers of rows.
            let (width, height) = share.size(room);
            popup.layer.set_size(width, height);
            popup.layer.commit();
        }
        self.show_share();
    }

    fn handle_share(&mut self, event: ShareEvent) {
        let Some(share) = &mut self.share else {
            return;
        };
        let choice = match event {
            ShareEvent::Pick(tile) => share.pick(tile),
            ShareEvent::Point(tile) => {
                share.point_at(tile);
                None
            }
            ShareEvent::Scroll(rows) => {
                share.scroll(rows);
                self.show_share();
                return;
            }
            ShareEvent::ToggleRestoring => {
                share.toggle_restoring();
                self.show_share();
                return;
            }
            ShareEvent::Open(page) => {
                share.open(page);
                None
            }
            ShareEvent::SelectRegion => {
                if let Err(error) = self.select_region() {
                    eprintln!("rillway: could not select a region: {error}");
                    self.open_share();
                }
                return;
            }
            ShareEvent::PickRegion(index, region) => {
                let regions = self.regions.as_ref();
                let screen = regions.and_then(|regions| regions.screens.get(index));
                let Some(choice) = screen.map(|screen| region.choice(&screen.monitor)) else {
                    return;
                };
                Some(choice)
            }
            ShareEvent::CancelRegion => {
                self.regions = None;
                self.open_share();
                return;
            }
        };
        self.finish_share(choice);
    }

    /// Covers all monitors that can be shared, until a part of one is selected.
    fn select_region(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(share) = self.share.take() else {
            return Ok(());
        };
        self.close_popup();
        let shared = self
            .bars
            .iter()
            .filter(|bar| share.request.has_screen(&bar.output_name))
            .enumerate();
        let screens = shared
            .map(|(index, bar)| self.cover_with_region(index, bar))
            .collect::<Result<Vec<_>, _>>();
        self.share = Some(share);
        let screens = screens?;
        if screens.is_empty() {
            return Err("no monitor can be shared".into());
        }
        let pool = SlotPool::new(1, &self.shm)?;
        self.regions = Some(Covers { screens, pool });
        Ok(())
    }

    fn cover_with_region(
        &self,
        index: usize,
        bar: &Bar,
    ) -> Result<Cover<RegionWindow>, Box<dyn Error>> {
        let (ui, window) =
            self.ui
                .new_region(index, &bar.output_name, &self.look, &self.ui_event_sender)?;
        Ok(self.cover(bar, "rillway-region", ui, window))
    }

    fn cover<W: ComponentHandle>(
        &self,
        bar: &Bar,
        namespace: &'static str,
        ui: W,
        window: UiWindow,
    ) -> Cover<W> {
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Overlay,
            Some(namespace),
            Some(&bar.output),
        );
        layer.set_anchor(Anchor::all());
        // Covers the bar, too.
        layer.set_exclusive_zone(-1);
        // Needed so that Escape works on every monitor.
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        let mut surface = SlintSurface::new(layer, window);
        surface.scale = bar.surface.scale;
        Cover {
            monitor: bar.output_name.clone(),
            ui,
            surface,
        }
    }

    fn handle_color(&mut self, event: ColorEvent) {
        match event {
            ColorEvent::Start => self.start_color_picker(),
            ColorEvent::Pick(color) => {
                self.color_picker = None;
                let hex = color_picker::hex(color);
                self.ui.center.set_picked_text(hex.as_str().into());
                self.ui
                    .center
                    .set_picked_color(color_picker::slint_color(color));
                let content = Arc::new(Content::Text(hex));
                if self.copy_requests.send(content).is_err() {
                    eprintln!("rillway: the clipboard history has stopped");
                } else {
                    color_picker::announce(color);
                }
            }
            ColorEvent::Cancel => self.color_picker = None,
        }
    }

    /// Takes pictures of all monitors, which then cover them.
    fn start_color_picker(&mut self) {
        self.color_picker = None;
        // The compositor may fade the window out, and it must not be in the pictures.
        let delay = if self.popup.is_some() || self.closing.is_some() {
            POPUP_FADE
        } else {
            Duration::ZERO
        };
        self.close_popup();
        self.closing = None;
        if let Err(error) = self.connection.flush() {
            eprintln!("rillway: could not hide the previous window: {error}");
        }
        let monitors = self
            .bars
            .iter()
            .filter_map(|bar| {
                let (_, height) = self.outputs.info(&bar.output)?.logical_size?;
                Some((bar.output_name.clone(), height))
            })
            .collect();
        self.color_number = self.color_number.wrapping_add(1);
        let number = self.color_number;
        let pictures = self.color_pictures.clone();
        let publish = move |taken| {
            // Fails if the bar is shutting down.
            let _ = pictures.send((number, taken));
        };
        if let Err(error) = color_picker::take_pictures(monitors, delay, publish) {
            eprintln!("rillway: could not start the color picker: {error}");
        }
    }

    fn show_color_picker(&mut self, number: u32, pictures: Vec<(String, ScreenPicture)>) {
        // Another window may have opened meanwhile, which would be behind the pictures.
        if number != self.color_number || self.popup.is_some() || self.regions.is_some() {
            return;
        }
        match self.cover_with_pictures(pictures) {
            Ok(covers) => self.color_picker = Some(covers),
            Err(error) => eprintln!("rillway: could not show the color picker: {error}"),
        }
    }

    fn cover_with_pictures(
        &self,
        pictures: Vec<(String, ScreenPicture)>,
    ) -> Result<Covers<ColorPickerWindow>, Box<dyn Error>> {
        let mut screens = Vec::new();
        for (monitor, picture) in pictures {
            let Some(bar) = self.bars.iter().find(|bar| bar.output_name == monitor) else {
                continue;
            };
            let (ui, window) =
                self.ui
                    .new_color_picker(picture, &self.look, &self.ui_event_sender)?;
            screens.push(self.cover(bar, "rillway-color-picker", ui, window));
        }
        if screens.is_empty() {
            return Err("there are no pictures of the monitors".into());
        }
        let pool = SlotPool::new(1, &self.shm)?;
        Ok(Covers { screens, pool })
    }

    fn set_stays_awake(&mut self, stays_awake: bool) {
        self.stays_awake = stays_awake;
        self.update_idle_inhibitor();
        self.ui.center.set_awake(self.idle_inhibitor.is_some());
    }

    /// The protocol needs a visible surface, so a bar has it. Moves on when that disappears.
    fn update_idle_inhibitor(&mut self) {
        let is_valid = |id: BarId| self.stays_awake && self.bar(id).is_some();
        if self
            .idle_inhibitor
            .as_ref()
            .is_some_and(|(id, _)| !is_valid(*id))
            && let Some((_, inhibitor)) = self.idle_inhibitor.take()
        {
            inhibitor.destroy();
        }
        if self.stays_awake
            && self.idle_inhibitor.is_none()
            && let (Some(manager), Some(bar)) = (&self.idle_inhibit_manager, self.bars.first())
        {
            let surface = bar.surface.layer.wl_surface();
            let inhibitor = manager.create_inhibitor(surface, &self.qh, ());
            self.idle_inhibitor = Some((bar.id, inhibitor));
        }
        for bar in &self.bars {
            bar.ui.set_awake(self.idle_inhibitor.is_some());
            // Its symbol makes the section wider.
            bar.update_input_region(&self.compositor);
        }
    }

    fn show_picker(&self) {
        if self.overlay != Some(WALLPAPERS) {
            return;
        }
        let settings = self.config.settings();
        let wallpapers = Wallpapers::new(&settings.wallpaper);
        let monitor = self
            .popup_bar
            .and_then(|id| self.bar(id))
            .map_or("", |bar| bar.output_name.as_str());
        let current = wallpapers.image_for(monitor);
        self.picker
            .show(&self.ui.picker, current, settings.theme.colors);
    }

    fn handle_picker(&mut self, event: PickerEvent) {
        let picked = match event {
            PickerEvent::Pick(tile) => {
                self.picker.point_at(tile);
                self.picker.press(GridKey::Pick).map(Ok)
            }
            PickerEvent::Key(key) => self.picker.press(key).map(Ok),
            PickerEvent::Random => Some(self.random_wallpaper()),
            PickerEvent::Point(tile) => {
                self.picker.point_at(tile);
                None
            }
            PickerEvent::Scroll(rows) => {
                self.picker.scroll(rows);
                None
            }
            PickerEvent::Restrict(is_restricted) => {
                self.picker.restrict(is_restricted);
                None
            }
            PickerEvent::UseColors(colors) => {
                let value = Some(toml_edit::value(colors.name()));
                self.save_settings(&[(&["theme", "colors"], value)]);
                None
            }
        };
        let monitor = self.picker.monitor().map(str::to_owned);
        if let Some(picked) = picked
            && let Err(error) =
                picked.and_then(|image| self.set_wallpaper(&image, monitor.as_deref()))
        {
            eprintln!("rillway: could not change the wallpaper: {error}");
        }
        self.show_picker();
    }

    fn random_wallpaper(&self) -> Result<PathBuf, String> {
        let settings = &self.config.settings().wallpaper;
        let images = thumbnails::list(&config::expand(&settings.folder))
            .map_err(|error| format!("{}: {error}", settings.folder))?;
        let monitor = self
            .focused_bar()
            .map_or("", |bar| bar.output_name.as_str());
        wallpaper_ui::random(&images, Wallpapers::new(settings).image_for(monitor))
            .ok_or_else(|| format!("there is no other image in {}", settings.folder))
    }

    fn set_wallpaper(&mut self, image: &Path, monitor: Option<&str>) -> Result<(), String> {
        self.config
            .set_wallpaper(image, monitor)
            .map_err(|error| format!("could not save it: {error}"))?;
        self.apply_settings();
        Ok(())
    }

    /// Makes everything match the settings after they were changed or read again.
    fn apply_settings(&mut self) {
        let Settings {
            wallpaper,
            theme,
            bar: bar_settings,
            // Applied together with the colors.
            font: _,
            dashboard,
            tray,
            notifications,
            // Read when the screen is locked.
            lock: _,
        } = self.config.settings().clone();
        let watch_kde_connect =
            bar_settings.enabled && !bar_settings.completed().is_hidden(Element::KdeConnect, "");
        let _ = self
            .actions
            .send(Action::WatchKdeConnect(watch_kde_connect));
        for bar in &self.bars {
            bar.ui.set_plate_solidity(bar_settings.opacity);
            let layout = BarLayout::new(&bar_settings, &bar.output_name);
            if bar.arrangement.set(&bar.ui, layout) {
                bar.update_input_region(&self.compositor);
                bar.reserve_space();
                bar.surface.layer.commit();
            }
        }
        if tray.hidden != self.hidden_tray {
            self.hidden_tray = tray.hidden;
            self.show_tray_items();
        }
        let wallpapers = Wallpapers::new(&wallpaper).excluding_dashboards(&dashboard.monitors);
        if wallpapers != self.shown_wallpapers {
            if self.wallpapers.send(wallpapers.clone()).is_err() {
                eprintln!("rillway: wallpapers are unavailable");
            }
            self.shown_wallpapers = wallpapers;
        }
        if (theme.matugen || theme.colors == Colors::Wallpaper)
            && let Some(image) = self.shown_wallpapers.main_image()
        {
            let request = ThemeRequest {
                image: image.into(),
                settings: theme.clone(),
            };
            if self.shown_theme.as_ref() != Some(&request) {
                if self.theme_requests.send(request.clone()).is_err() {
                    eprintln!("rillway: the colors are no longer updated");
                }
                self.shown_theme = Some(request);
            }
        }
        self.apply_look();
        self.update_dashboards();
        if notifications.do_not_disturb != self.do_not_disturb {
            self.show_do_not_disturb(notifications.do_not_disturb);
        }
        self.show_picker();
        self.show_settings();
    }

    fn save_settings(&mut self, changes: &[(&[&str], Option<toml_edit::Item>)]) {
        if !changes.is_empty()
            && let Err(error) = self.config.change(changes)
        {
            eprintln!("rillway: could not save the settings: {error}");
        }
        self.apply_settings();
    }

    /// Opens the window on the current workspace, even if it is already open elsewhere.
    fn open_settings(&mut self) {
        self.close_settings();
        let (scale, size) = self.focused_bar().map_or((1, settings_ui::SIZE), |bar| {
            let (width, height) = settings_ui::SIZE;
            let available = bar.surface.logical_size.map_or(width, |(width, _)| width);
            let size = (
                width.min(available * 9 / 10),
                self.limit_height(bar, height),
            );
            (bar.surface.scale, size)
        });
        let surface = self.compositor.create_surface(&self.qh);
        let window =
            self.xdg_shell
                .create_window(surface, WindowDecorations::RequestClient, &self.qh);
        let exported = self
            .exporter
            .as_ref()
            .map(|exporter| exporter.export_toplevel(window.wl_surface(), &self.qh, ()));
        window.set_title("Rillway settings");
        window.set_app_id("rillway-settings");
        // Tiling compositors let windows float whose size cannot change.
        window.set_min_size(Some(size));
        window.set_max_size(Some(size));
        window.commit();
        let mut surface = SlintSurface::new(window, self.ui.settings_window.clone());
        surface.scale = scale;
        self.settings_surface = Some(SettingsSurface {
            exported,
            handle: None,
            surface,
            size,
            is_fixed: true,
        });
        self.ui.settings.set_reset_armed(false);
        self.request_displays(Some(displays::Request::Read));
        self.show_settings();
    }

    fn close_settings(&mut self) {
        // Nobody could confirm them anymore.
        self.change_displays(DisplayEvent::Revert);
        self.settings.end_search();
        self.settings.set_dialog_problem(String::new());
        // Lets another one be opened if the portal never answers.
        self.is_file_dialog_open = false;
        self.is_settings_focused = false;
        // The file can have other contents by the next time.
        self.shown_avatar = None;
        if let Some(settings) = self.settings_surface.take() {
            settings
                .surface
                .ui
                .window
                .dispatch_event(WindowEvent::PointerExited);
        }
    }

    fn open_file_dialog(&mut self, kind: file_dialog::Kind) {
        if self.is_file_dialog_open {
            return;
        }
        let settings = self.config.settings();
        let folder = match kind {
            file_dialog::Kind::Folder | file_dialog::Kind::Image => {
                config::expand(&settings.wallpaper.folder)
            }
            file_dialog::Kind::LockPicture => config::expand(&settings.lock.picture)
                .parent()
                .filter(|folder| folder.is_dir())
                .map_or_else(|| config::expand("~"), Path::to_path_buf),
            file_dialog::Kind::ShareFile => config::expand("~"),
        };
        let request = file_dialog::Request {
            kind,
            folder,
            parent: if kind == file_dialog::Kind::ShareFile {
                None
            } else {
                self.settings_surface
                    .as_ref()
                    .and_then(|settings| settings.handle.clone())
            },
        };
        let results = self.file_results.clone();
        let result = file_dialog::open(request, move |kind, result| {
            // Nobody is interested anymore if Rillway ends.
            results.send((kind, result)).ok();
        });
        match result {
            Ok(()) => self.is_file_dialog_open = true,
            Err(error) if kind == file_dialog::Kind::ShareFile => {
                self.kde_share_device = None;
                eprintln!("rillway: could not open the KDE Connect file chooser: {error}");
                self.ui.kde_connect.set_request_complete(true);
            }
            Err(error) => self.settings.set_dialog_problem(error.to_string()),
        }
        self.show_settings();
    }

    fn use_file(&mut self, kind: file_dialog::Kind, result: Result<Option<PathBuf>, String>) {
        self.is_file_dialog_open = false;
        if kind == file_dialog::Kind::ShareFile {
            let device = self.kde_share_device.take();
            match (device, result) {
                (Some(device), Ok(Some(path))) => {
                    let request = Action::KdeConnect(kde_connect::Command::Device(
                        device,
                        kde_connect::DeviceAction::Share(file_dialog::file_uri(&path)),
                    ));
                    if self.actions.send(request).is_ok() {
                        return;
                    }
                }
                (_, Err(error)) => {
                    eprintln!("rillway: could not choose a KDE Connect file: {error}")
                }
                _ => {}
            }
            self.ui.kde_connect.set_request_complete(true);
            return;
        }
        let result = result.and_then(|path| {
            let Some(path) = path else {
                return Ok(());
            };
            match kind {
                file_dialog::Kind::Folder => {
                    let folder = Some(toml_edit::value(config::shorten(&path)));
                    self.save_settings(&[(&["wallpaper", "folder"], folder)]);
                    Ok(())
                }
                _ if !thumbnails::is_image(&path) => {
                    Err("only JPEG, PNG and WebP images are supported".into())
                }
                file_dialog::Kind::Image => self.set_wallpaper(&path, None),
                file_dialog::Kind::LockPicture => {
                    let picture = Some(toml_edit::value(config::shorten(&path)));
                    self.save_settings(&[(&["lock", "picture"], picture)]);
                    Ok(())
                }
                file_dialog::Kind::ShareFile => Ok(()),
            }
        });
        if let Err(error) = &result {
            eprintln!("rillway: could not use the chosen file: {error}");
        }
        self.settings
            .set_dialog_problem(result.err().unwrap_or_default());
        self.show_settings();
    }

    fn move_settings(&self) {
        let (Some(settings), Some((seat, serial))) = (&self.settings_surface, &self.last_press)
        else {
            return;
        };
        settings.surface.layer.move_(seat, *serial);
        // The compositor keeps the release of the button for itself.
        let window = &settings.surface.ui.window;
        window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(0.0, 0.0),
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerExited);
    }

    fn press_settings_key(&mut self, event: &KeyEvent) {
        let window = &self.ui.settings;
        if window.get_menu_opened() {
            match event.keysym {
                Keysym::Up => window.invoke_step_in_menu(-1),
                Keysym::Down => window.invoke_step_in_menu(1),
                Keysym::Return | Keysym::KP_Enter => window.invoke_choose_in_menu(),
                Keysym::Escape => window.invoke_dismiss_menu(),
                _ => {}
            }
            return;
        }
        if event.keysym == Keysym::Escape && self.displays.seconds_left(Instant::now()).is_some() {
            self.change_displays(DisplayEvent::Revert);
        } else if event.keysym == Keysym::Escape {
            if !self.settings.end_search() {
                self.close_settings();
            }
            self.show_settings();
        } else if let Some(key) =
            LauncherKey::read(event.keysym, event.utf8.as_deref(), self.is_ctrl_pressed)
        {
            self.settings.search(&key);
            self.show_settings();
        }
    }

    fn settings_surface(
        &mut self,
        surface: &wl_surface::WlSurface,
    ) -> Option<&mut SettingsSurface> {
        self.settings_surface
            .as_mut()
            .filter(|settings| settings.surface.layer.wl_surface() == surface)
    }

    fn handle_settings(&mut self, event: SettingsEvent) {
        if matches!(event, SettingsEvent::ToggleElement(_)) {
            self.settings
                .set_kde_connect_available(kde_connect::available());
        }
        let changes = self.settings.handle(event, self.config.settings());
        self.save_settings(&changes);
    }

    fn change_displays(&mut self, event: DisplayEvent) {
        let request = self.displays.handle(event);
        self.request_displays(request);
    }

    fn request_displays(&mut self, request: Option<displays::Request>) {
        if let Some(request) = request
            && self.display_requests.send(request).is_err()
        {
            eprintln!("rillway: the monitors can no longer be changed");
        }
        self.show_displays();
    }

    /// Reads them again after one of them was connected, removed or changed.
    fn refresh_displays(&mut self) {
        if self.settings_surface.is_some() {
            self.request_displays(Some(displays::Request::Read));
        }
    }

    fn show_displays(&self) {
        if self.settings_surface.is_some() {
            displays_ui::show(&self.ui.settings, &self.displays, Instant::now());
        }
    }

    fn show_settings(&mut self) {
        if self.settings_surface.is_none() {
            return;
        }
        self.settings
            .set_kde_connect_available(kde_connect::available());
        let settings = self.config.settings();
        let mut monitors: Vec<String> = self
            .bars
            .iter()
            .map(|bar| bar.output_name.clone())
            .collect();
        monitors.sort();
        self.settings.set_monitors(monitors);
        self.settings.set_fonts(fonts::installed());
        self.settings.show(&self.ui.settings, &self.config);
        if self.shown_avatar.as_ref() != Some(&settings.lock.picture) {
            let chosen = settings.lock.picture.clone();
            self.shown_avatar = Some(chosen.clone());
            if self.avatar_requests.send(chosen).is_err() {
                eprintln!("rillway: the picture of the lock screen is no longer updated");
            }
        }
        let image = self.shown_wallpapers.main_image();
        if self.shown_picture.as_deref() != image {
            self.shown_picture = image.map(Path::to_path_buf);
            self.ui.settings.set_has_picture(false);
            if let Some(image) = image
                && self.picture_requests.send(image.into()).is_err()
            {
                eprintln!("rillway: the picture in the settings is no longer updated");
            }
        }
        let Some(image) = image else {
            return;
        };
        // Only what changes how the schemes look like.
        let request = ThemeRequest {
            image: image.into(),
            settings: config::Theme {
                mode: settings.theme.mode,
                contrast: settings.theme.contrast,
                ..config::Theme::default()
            },
        };
        if self.shown_previews.as_ref() != Some(&request) {
            if self.preview_requests.send(request.clone()).is_err() {
                eprintln!("rillway: the previews of the schemes are no longer updated");
            }
            self.shown_previews = Some(request);
        }
    }

    fn apply_look(&mut self) {
        let look = match (self.config.settings().theme.colors, &self.scheme) {
            (Colors::Wallpaper, Some(scheme)) => Look::from_scheme(scheme),
            _ => None,
        }
        .unwrap_or_else(|| self.default_look.clone())
        .with_fonts(Fonts::find(&self.config.settings().font));
        if look != self.look {
            self.ui.apply_look(&look);
            for bar in &self.bars {
                look.apply(&bar.ui.global::<Theme>());
            }
            for dashboard in &self.dashboards {
                look.apply(&dashboard.ui.global::<Theme>());
            }
            self.look = look;
        }
    }

    fn open_calendar(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = calendar_ui::SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::Clock, width);
        bar.ui.set_open_overlay(CALENDAR.into());
        self.overlay = Some(CALENDAR);
        self.ui.calendar.set_mirrored(placement.is_left());
        let request = self.calendar.open();
        self.request_agenda(request);
        self.show_calendar();
        self.open_popup(
            id,
            self.ui.calendar_window.clone(),
            (width, height),
            placement,
            "rillway-calendar",
        );
    }

    fn show_calendar(&self) {
        if self.overlay == Some(CALENDAR) {
            self.calendar.show(&self.ui.calendar);
        }
    }

    fn change_calendar(&mut self, event: CalendarEvent) {
        if let Some(request) = self.calendar.handle(event) {
            self.request_agenda(request);
        }
        self.show_calendar();
    }

    fn request_agenda(&self, request: AgendaRequest) {
        if self.agenda_requests.send(request).is_err() {
            eprintln!("rillway: the agenda has stopped");
        }
    }

    fn open_notifications(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (width, height) = NOTIFICATIONS_SIZE;
        let height = self.limit_height(bar, height);
        let placement = bar.placement(Element::Notifications, width);
        bar.ui.set_open_overlay(NOTIFICATIONS.into());
        self.overlay = Some(NOTIFICATIONS);
        self.ui.notifications.set_mirrored(placement.is_left());
        self.history.open();
        // It lists the same ones.
        self.toasts.hide(true);
        self.show_notifications();
        self.request_notifications(notifications::Request::Refresh);
        self.open_popup(
            id,
            self.ui.notifications_window.clone(),
            (width, height),
            placement,
            "rillway-notifications",
        );
    }

    /// Returns how much of `height` fits below the bar.
    fn limit_height(&self, bar: &Bar, height: u32) -> u32 {
        self.outputs
            .info(&bar.output)
            .and_then(|info| info.logical_size)
            .and_then(|(_, height)| u32::try_from(height).ok())
            .map_or(height, |output| {
                height.min(output.saturating_sub(RESERVED_HEIGHT)).max(1)
            })
    }

    fn open_radio(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        // The last player may have quit since the click.
        if self.players.current().is_none() {
            return;
        }
        let size = (
            radio::WIDTH,
            self.limit_height(bar, radio::height(&self.players)),
        );
        let placement = bar.placement(Element::Media, radio::WIDTH);
        bar.ui.set_open_overlay(RADIO.into());
        self.overlay = Some(RADIO);
        self.ui.radio.set_mirrored(placement.is_left());
        self.open_popup(
            id,
            self.ui.radio_window.clone(),
            size,
            placement,
            "rillway-radio",
        );
        radio::show(&self.ui.radio, &self.players);
        self.show_artwork();
        self.request_media(media::Request::Watch(true));
    }

    fn show_players(&mut self, players: Players) {
        self.players = players;
        // Fails if cava is missing, which was already reported.
        let _ = self.visualizer.send(self.players.audible());
        for bar in &self.bars {
            media::show(&bar.ui, self.players.current());
            bar.update_input_region(&self.compositor);
        }
        for dashboard in &self.dashboards {
            dashboard::show_media(&dashboard.ui, self.players.current());
        }
        if self.overlay == Some(RADIO) {
            if self.players.current().is_none() {
                self.close_popup();
                return;
            }
            radio::show(&self.ui.radio, &self.players);
        }
    }

    fn show_artwork(&self) {
        let scales = self.bars.iter().map(|bar| bar.surface.scale);
        radio::show_artwork(
            &self.ui.radio,
            self.artwork.as_ref(),
            scales.max().unwrap_or(1),
        );
    }

    fn request_media(&self, request: media::Request) {
        if self.media_requests.send(request).is_err() {
            eprintln!("rillway: the media controls have stopped");
        }
    }

    fn show_notifications(&mut self) {
        if self.overlay == Some(NOTIFICATIONS) {
            self.history.mark_read();
            let reply = self.reply.as_ref().filter(|_| !self.reply_on_toast);
            self.history.show(&self.ui.notifications, reply);
        }
        let reply = self.reply.as_ref().filter(|_| self.reply_on_toast);
        self.toasts.show(&self.ui.toasts, &self.history, reply);
        self.ui
            .notifications
            .set_do_not_disturb(self.do_not_disturb);
        for bar in &self.bars {
            self.show_notification_count(&bar.ui);
            bar.update_input_region(&self.compositor);
        }
    }

    fn show_notification_count(&self, bar: &TopBar) {
        bar.set_notification_count(self.history.count());
        bar.set_unread(self.history.unread());
        bar.set_do_not_disturb(self.do_not_disturb);
    }

    fn request_notifications(&self, request: notifications::Request) {
        if self.notification_requests.send(request).is_err() {
            eprintln!("rillway: the notification service has stopped");
        }
    }

    fn announce_dismissed(&mut self, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            self.forget_notification(&key);
            self.request_notifications(notifications::Request::Dismissed(key));
        }
        self.show_notifications();
    }

    fn update_notifications(&mut self, update: notifications::Update) {
        if let notifications::Update::Closed(key) = &update {
            self.forget_notification(key);
        }
        let scales = self.bars.iter().map(|bar| bar.surface.scale);
        let shown = self.history.apply(update, scales.max().unwrap_or(1));
        // Another service shows its notifications itself.
        if let Some(entry) = shown
            && self.history.is_own(&entry)
        {
            let is_silent = self.do_not_disturb && !entry.is_critical();
            if self.overlay != Some(NOTIFICATIONS) && !is_silent {
                self.toasts.add(entry);
            } else if entry.is_transient() {
                self.request_notifications(notifications::Request::Expired(entry.key.clone()));
            }
        }
        self.show_notifications();
    }

    /// Hides a notification that is closed, together with an unfinished answer.
    fn forget_notification(&mut self, key: &Key) {
        self.toasts.remove(key);
        if self.reply.as_ref().is_some_and(|reply| reply.key() == key) {
            self.end_reply();
        }
    }

    fn set_do_not_disturb(&mut self, is_on: bool) {
        let value = Some(toml_edit::value(is_on));
        self.save_settings(&[(&["notifications", "do-not-disturb"], value)]);
        // It also has to work if it could not be saved.
        self.show_do_not_disturb(is_on);
    }

    fn show_do_not_disturb(&mut self, is_on: bool) {
        self.do_not_disturb = is_on;
        if is_on {
            self.toasts.hide(false);
        }
        self.show_notifications();
    }

    /// Runs an action of a notification, or its default action for `None`.
    fn invoke(&mut self, entry: Rc<Entry>, action: Option<usize>, on_toast: bool) {
        match entry.invoke(action) {
            Some(Invocation::Reply) => self.start_reply(entry, on_toast),
            Some(Invocation::Request(request)) => {
                // Makes way for the window that the application may open. The notification
                // disappears from the list once its service has closed it.
                if !entry.is_resident() {
                    if on_toast {
                        self.forget_notification(&entry.key);
                    } else {
                        self.close_popup();
                    }
                }
                self.request_notifications(request);
            }
            None => {}
        }
    }

    fn start_reply(&mut self, entry: Rc<Entry>, on_toast: bool) {
        self.end_reply();
        if on_toast {
            // Only one surface can have the keyboard.
            self.close_popup();
            self.catch_clicks();
            self.set_toast_keyboard(KeyboardInteractivity::Exclusive);
        }
        self.reply = Some(Reply::new(entry));
        self.reply_on_toast = on_toast;
        self.show_notifications();
    }

    /// Discards the answer and returns the keyboard.
    fn end_reply(&mut self) {
        if self.reply.take().is_none() {
            return;
        }
        if self.reply_on_toast {
            self.click_catchers.clear();
            self.set_toast_keyboard(KeyboardInteractivity::None);
        }
        self.show_notifications();
    }

    fn send_reply(&mut self) {
        let Some(request) = self.reply.as_ref().and_then(Reply::request) else {
            return;
        };
        self.end_reply();
        self.request_notifications(request);
    }

    fn set_toast_keyboard(&self, interactivity: KeyboardInteractivity) {
        if let Some(surface) = &self.toast_surface {
            surface.layer.set_keyboard_interactivity(interactivity);
            surface.layer.commit();
        }
    }

    /// Whether the notifications on the screen stay, because the user is busy with them.
    fn are_toasts_paused(&self) -> bool {
        self.toasts_hovered || (self.reply.is_some() && self.reply_on_toast)
    }

    /// Opens, changes or closes the surface of the notifications on the screen.
    fn advance_toasts(&mut self, now: Instant) {
        if self.toasts.is_empty() {
            return;
        }
        if self.toast_surface.is_none() {
            self.open_toasts();
        }
        // Their time starts once they can be seen.
        let is_visible = |surface: &SlintSurface| surface.logical_size.is_some();
        if !self.toast_surface.as_ref().is_some_and(is_visible) {
            return;
        }
        let (is_changed, expired) = self.toasts.advance(now, self.are_toasts_paused());
        for entry in expired {
            // The others can still be used in the notification center.
            if entry.is_transient() {
                self.request_notifications(notifications::Request::Expired(entry.key.clone()));
            }
        }
        if self.toasts.is_empty() {
            self.close_toasts();
        }
        if is_changed {
            self.show_notifications();
        } else {
            self.toasts.show_progress(&self.ui.toasts);
        }
        self.update_toast_region();
    }

    fn open_toasts(&mut self) {
        let Some(bar) = self.focused_bar() else {
            return;
        };
        let (id, output, scale) = (bar.id, bar.output.clone(), bar.surface.scale);
        let is_right = bar.arrangement.side(Element::Notifications) == Some(Side::Right);
        let (width, height) = toasts::SIZE;
        let height = self.limit_height(bar, height);
        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("rillway-toasts"),
            Some(&output),
        );
        // On the side of the bell.
        layer.set_anchor(if is_right {
            Anchor::TOP | Anchor::RIGHT
        } else {
            Anchor::TOP | Anchor::LEFT
        });
        layer.set_size(width, height);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let mut surface = SlintSurface::new(layer, self.ui.toasts_window.clone());
        surface.scale = scale;
        self.toast_surface = Some(surface);
        self.toast_bar = Some(id);
        self.ui.toasts.set_from_right(is_right);
        self.update_toast_region();
        self.place_toasts();
    }

    fn close_toasts(&mut self) {
        if self.reply_on_toast {
            self.end_reply();
        }
        if let Some(surface) = self.toast_surface.take() {
            surface.ui.window.dispatch_event(WindowEvent::PointerExited);
        }
        self.toast_bar = None;
        // The compositor does not report that the pointer has left a surface that is gone.
        self.toasts_hovered = false;
    }

    /// Keeps the notifications next to a popup at the left edge.
    fn place_toasts(&self) {
        if let Some(surface) = &self.toast_surface {
            let is_beside = self.toast_bar == self.popup_bar;
            let (left, right) = if is_beside { self.occupied } else { (0, 0) };
            // Only the one of the edge that they are anchored to counts.
            surface
                .layer
                .set_margin(POPUP_GAP, right + TOAST_MARGIN, 0, left + TOAST_MARGIN);
            surface.layer.commit();
        }
    }

    /// Lets clicks below the notifications through.
    fn update_toast_region(&self) {
        let Some(surface) = &self.toast_surface else {
            return;
        };
        match Region::new(&self.compositor) {
            Ok(region) => {
                let height = self.ui.toasts.get_used_height().ceil() as i32;
                region.add(0, 0, toasts::SIZE.0 as i32, height);
                // Applied by the commit of the redraw that follows any change of the height.
                surface
                    .layer
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
            Err(error) => eprintln!("rillway: could not set the input region: {error}"),
        }
    }

    /// The bar of the monitor that is being used.
    fn focused_bar(&self) -> Option<&Bar> {
        let monitor = self.desktops.focused_monitor();
        self.bars
            .iter()
            .find(|bar| Some(bar.output_name.as_str()) == monitor)
            .or(self.bars.first())
    }

    /// Notices clicks on everything except for the bars and the surfaces of Rillway.
    fn catch_clicks(&mut self) {
        self.click_catchers = self
            .bars
            .iter()
            .filter_map(|bar| self.create_click_catcher(&bar.output))
            .collect();
    }

    fn open_overview(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let scale = bar.surface.scale;
        let Some(view) = OverviewView::new(&self.desktops, &bar.output_name) else {
            return;
        };
        let size = view.window_size();
        let placement = bar.placement(Element::Desktops, size.0);
        let pictures = view.show(&self.ui.overview);
        let pictures = take_pictures(self.window_capture.as_ref(), &self.qh, pictures, scale);
        self.overlay = Some(DESKTOPS);
        self.ui.overview.set_mirrored(placement.is_left());
        self.overview = Some(Overview { view, pictures });
        self.open_popup(
            id,
            self.ui.overview_window.clone(),
            size,
            placement,
            "rillway-desktops",
        );
    }

    /// Follows windows that open, close or move while the overview is open.
    fn update_overview(&mut self) {
        let Some(bar) = self.popup_bar.and_then(|id| self.bar(id)) else {
            return;
        };
        let (Some(overview), Some(popup)) = (&self.overview, &self.popup) else {
            return;
        };
        let Some(view) = OverviewView::new(&self.desktops, &bar.output_name) else {
            self.close_popup();
            return;
        };
        if view == overview.view {
            return;
        }
        let (width, height) = view.window_size();
        popup.layer.set_size(width, height);
        popup.layer.commit();
        let pictures = view.show(&self.ui.overview);
        let scale = popup.scale;
        let pictures = take_pictures(self.window_capture.as_ref(), &self.qh, pictures, scale);
        self.overview = Some(Overview { view, pictures });
    }

    fn show_tray_items(&mut self) {
        for bar in &self.bars {
            bar.show_tray(&self.tray_items, &self.hidden_tray, &self.compositor);
        }
        if self.overlay != Some(TRAY) {
            return;
        }
        let Some(bar) = self.popup_bar.and_then(|id| self.bar(id)) else {
            return;
        };
        let items = bar.collapsed_tray(&self.tray_items, &self.hidden_tray);
        if items.is_empty() {
            self.close_popup();
            return;
        }
        if let Some(popup) = &self.popup {
            let (width, height) = tray_ui::window_size(items.len());
            popup.layer.set_size(width, height);
            popup.layer.commit();
            tray_ui::show_window(&self.ui.tray, &items, popup.scale);
        }
    }

    fn open_tray(&mut self, id: BarId) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let items = bar.collapsed_tray(&self.tray_items, &self.hidden_tray);
        if items.is_empty() {
            return;
        }
        let size = tray_ui::window_size(items.len());
        let placement = bar.placement_at(Element::Tray, bar.tray_arrow(), size.0);
        tray_ui::show_window(&self.ui.tray, &items, bar.surface.scale);
        bar.ui.set_open_overlay(TRAY.into());
        self.overlay = Some(TRAY);
        self.ui.tray.set_mirrored(placement.is_left());
        self.open_popup(
            id,
            self.ui.tray_window.clone(),
            size,
            placement,
            "rillway-tray",
        );
    }

    fn click_tray_item(&mut self, index: usize, click: TrayClick) {
        let Some(bar) = self.popup_bar.and_then(|id| self.bar(id)) else {
            return;
        };
        let items = bar.collapsed_tray(&self.tray_items, &self.hidden_tray);
        let Some(address) = items.get(index).map(|item| item.address.clone()) else {
            return;
        };
        let request = match click {
            TrayClick::Activate => Request::Activate(address),
            TrayClick::ActivateSecondary => Request::ActivateSecondary(address),
            TrayClick::OpenMenu => Request::OpenMenu(address),
        };
        // A menu opens where the window was.
        let width = bar.surface.logical_size.map_or(0, |(width, _)| width) as f32;
        let middle = bar.tray_arrow().unwrap_or(width);
        self.menu_anchor.set(Some((bar.id, middle)));
        // Stays until the menu arrives, which replaces it.
        if click != TrayClick::OpenMenu {
            self.close_popup();
        }
        if self.tray.send(request).is_err() {
            eprintln!("rillway: the tray has stopped");
        }
    }

    fn toggle_tray_icon(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        let item = self
            .tray_items
            .iter()
            .find(|item| item.address == menu.address());
        // Quits between opening the menu and the click are possible.
        let hidden = item.map(|item| tray_ui::toggle(&self.hidden_tray, &item.id));
        self.close_popup();
        if let Some(hidden) = hidden {
            let hidden: toml_edit::Array = hidden.into_iter().collect();
            self.save_settings(&[(&["tray", "hidden"], Some(toml_edit::value(hidden)))]);
        }
    }

    fn show_tray(&mut self, update: Update) {
        match update {
            Update::Items(items) => {
                self.tray_items = items;
                self.show_tray_items();
            }
            Update::Menu(menu) => {
                let Some((id, middle)) = self.menu_anchor.get() else {
                    return;
                };
                let was_open = self.popup_bar == Some(id)
                    && self
                        .menu
                        .as_ref()
                        .is_some_and(|open| open.address() == menu.address);
                self.close_popup();
                if was_open {
                    return;
                }
                let Some(bar) = self.bar(id) else {
                    return;
                };
                let menu = MenuView::new(menu);
                menu.show(&self.ui.menu);
                let is_hidden = self.tray_items.iter().any(|item| {
                    item.address == menu.address() && self.hidden_tray.contains(&item.id)
                });
                self.ui.menu.set_icon_hidden(is_hidden);
                let is_left = bar.arrangement.side(Element::Tray) == Some(Side::Left);
                self.ui.menu.set_mirrored(is_left);
                let size = (MENU_WIDTH, menu.height());
                let bar_width = bar.surface.logical_size.map_or(0, |size| size.0) as i32;
                let menu_width = MENU_WIDTH as i32;
                let right = bar_width - middle as i32 - menu_width / 2;
                let right = right.clamp(0, (bar_width - menu_width).max(0));
                self.menu = Some(menu);
                self.open_popup(
                    id,
                    self.ui.menu_window.clone(),
                    size,
                    Placement::Right(right),
                    "rillway-tray-menu",
                );
            }
        }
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
        id: BarId,
        window: UiWindow,
        size: (u32, u32),
        placement: Placement,
        namespace: &'static str,
    ) {
        let Some(bar) = self.bar(id) else {
            return;
        };
        let (output, scale) = (bar.output.clone(), bar.surface.scale);
        // Only one surface can have the keyboard.
        self.end_reply();
        self.catch_clicks();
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
            Some(&output),
        );
        let (anchor, top, right, left) = match placement {
            Placement::Left(margin) => (Anchor::TOP | Anchor::LEFT, POPUP_GAP, 0, margin),
            // The compositor centers surfaces along edges they are not anchored to.
            Placement::Center => (Anchor::TOP, POPUP_GAP, 0, 0),
            Placement::Right(margin) => (Anchor::TOP | Anchor::RIGHT, POPUP_GAP, margin, 0),
            Placement::At(left, top) => {
                // Counts from the edges of the screen instead of from the bar.
                layer.set_exclusive_zone(-1);
                (Anchor::TOP | Anchor::LEFT, top, 0, left)
            }
        };
        layer.set_anchor(anchor);
        layer.set_size(size.0, size.1);
        layer.set_margin(top, right, 0, left);
        // Needed so that Escape closes it.
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();
        let mut popup = SlintSurface::new(layer, window);
        popup.scale = scale;
        self.popup = Some(popup);
        self.popup_bar = Some(id);
        self.occupied = match placement {
            Placement::Left(margin) => (margin + size.0 as i32, 0),
            // Notifications only make room for windows that belong to the bar.
            Placement::Center | Placement::At(..) => (0, 0),
            Placement::Right(margin) => (0, margin + size.0 as i32),
        };
        self.place_toasts();
    }

    fn create_click_catcher(&self, output: &wl_output::WlOutput) -> Option<ClickCatcher> {
        let viewporter = self.viewporter.as_ref()?;
        let surface = self.compositor.create_surface(&self.qh);
        let viewport = viewporter.get_viewport(&surface, &self.qh, ());
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some("rillway-click-catcher"),
            Some(output),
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
        // Clicks outside of it also end an answer on the screen.
        self.end_reply();
        self.click_catchers.clear();
        self.occupied = (0, 0);
        self.menu = None;
        match self.overlay.take() {
            Some(RADIO) => self.request_media(media::Request::Watch(false)),
            Some(SYSTEM) => self.watch_system(),
            Some(CONTROL_CENTER) => {
                self.center.close();
                self.center.show_wifi_share(&self.ui.center);
                self.request_center(Some(center::Request::Watch(false)));
            }
            _ => {}
        }
        self.overview = None;
        // The program that asked is told that nothing was chosen.
        self.share = None;
        self.regions = None;
        if let Some(bar) = self.popup_bar.take().and_then(|id| self.bar(id)) {
            bar.ui.set_open_overlay("".into());
        }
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
        self.place_toasts();
    }

    /// Returns whether the surface belongs to a click catcher.
    fn configure_click_catcher(
        &mut self,
        surface: &wl_surface::WlSurface,
        (width, height): (u32, u32),
    ) -> bool {
        let Some(index) = self.click_catcher(surface) else {
            return false;
        };
        let catcher = &mut self.click_catchers[index];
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
                self.click_catchers.remove(index);
            }
        }
        true
    }

    fn slint_surface(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut SlintSurface> {
        self.bars
            .iter_mut()
            .map(|bar| &mut bar.surface)
            .chain(&mut self.popup)
            .chain(&mut self.toast_surface)
            .chain(self.preview.iter_mut().map(|preview| &mut preview.surface))
            .chain(self.regions.iter_mut().flat_map(Covers::surfaces))
            .chain(self.color_picker.iter_mut().flat_map(Covers::surfaces))
            .chain(
                self.dashboards
                    .iter_mut()
                    .map(|dashboard| &mut dashboard.surface),
            )
            .find(|candidate| candidate.layer.wl_surface() == surface)
    }

    fn dashboard_of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.dashboards
            .iter()
            .position(|dashboard| dashboard.surface.layer.wl_surface() == surface)
    }

    fn click_catcher(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.click_catchers
            .iter()
            .position(|catcher| catcher.layer.wl_surface() == surface)
    }

    fn bar_of(&self, surface: &wl_surface::WlSurface) -> Option<&Bar> {
        self.bars
            .iter()
            .find(|bar| bar.surface.layer.wl_surface() == surface)
    }
}

/// Windows that must not be shared are shown as locked, and all of them if the compositor
/// cannot capture windows.
fn take_pictures(
    manager: Option<&HyprlandToplevelExportManagerV1>,
    qh: &QueueHandle<Panel>,
    pictures: Vec<Picture>,
    scale: u32,
) -> Vec<PendingPicture> {
    let mut pending = Vec::new();
    for Picture { window, size, tile } in pictures {
        let size = (size.0 * scale, size.1 * scale);
        let capture = manager
            .filter(|_| hyprland::may_capture(&window))
            .and_then(|manager| Capture::start(manager, qh, &window, size));
        match capture {
            Some(capture) => pending.push(PendingPicture { capture, tile }),
            None => tile.show_locked(),
        }
    }
    pending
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
        } else if let Some(settings) = self.settings_surface(surface) {
            settings.surface.set_scale(factor.max(1) as u32);
        }
        let bar = self
            .bars
            .iter_mut()
            .find(|bar| bar.surface.layer.wl_surface() == surface);
        if let Some(bar) = bar {
            // Loads the icons in the new resolution.
            bar.show_desktops(&self.desktops, &self.compositor);
            bar.show_tray(&self.tray_items, &self.hidden_tray, &self.compositor);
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
        if let Some(settings) = self.settings_surface(surface) {
            settings.surface.frame_pending = false;
            if settings.is_fixed {
                // It is on the screen and floats, so it can be resized from now on.
                settings.is_fixed = false;
                let window = &settings.surface.layer;
                window.set_min_size(Some(settings_ui::MIN_SIZE));
                window.set_max_size(None);
                window.commit();
            }
            return;
        }
        let surface = self
            .bars
            .iter_mut()
            .map(|bar| &mut bar.surface)
            .chain(&mut self.popup)
            .chain(&mut self.toast_surface)
            .chain(&mut self.closing)
            .chain(self.preview.iter_mut().map(|preview| &mut preview.surface))
            .chain(self.regions.iter_mut().flat_map(Covers::surfaces))
            .chain(self.color_picker.iter_mut().flat_map(Covers::surfaces))
            .chain(
                self.dashboards
                    .iter_mut()
                    .map(|dashboard| &mut dashboard.surface),
            )
            .find(|candidate| candidate.layer.wl_surface() == surface);
        if let Some(surface) = surface {
            surface.frame_pending = false;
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

impl OutputHandler for Panel {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if let Err(error) = self.add_bar(output) {
            eprintln!("rillway: could not add a bar: {error}");
        }
        self.refresh_displays();
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.refresh_displays();
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.remove_bar(|bar| bar.output == output);
        self.refresh_displays();
    }
}

impl LayerShellHandler for Panel {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        let is_shown = |candidate: &Option<SlintSurface>| {
            candidate
                .as_ref()
                .is_some_and(|candidate| candidate.layer.wl_surface() == surface)
        };
        if self.bar_of(surface).is_some() {
            self.remove_bar(|bar| bar.surface.layer.wl_surface() == surface);
        } else if let Some(index) = self.click_catcher(surface) {
            self.click_catchers.remove(index);
        } else if is_shown(&self.popup) {
            self.close_popup();
            self.closing = None;
        } else if is_shown(&self.closing) {
            self.closing = None;
        } else if is_shown(&self.toast_surface) {
            self.close_toasts();
        } else if self.regions.as_ref().is_some_and(|all| all.has(surface)) {
            self.handle_share(ShareEvent::CancelRegion);
        } else if self
            .color_picker
            .as_ref()
            .is_some_and(|all| all.has(surface))
        {
            self.color_picker = None;
        } else if let Some(index) = self.dashboard_of(surface) {
            self.dashboards.remove(index);
            self.watch_system();
            self.watch_output_audio();
        } else {
            self.preview
                .take_if(|preview| preview.surface.layer.wl_surface() == surface);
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
        if self.configure_click_catcher(surface, configure.new_size) {
            return;
        }
        let Some(target) = self.slint_surface(surface) else {
            return;
        };
        // Popups always request a size, so only the bar's width can be left open.
        let current = target.logical_size.unwrap_or((960, BAR_HEIGHT));
        let or_current = |size, current| if size == 0 { current } else { size };
        let (width, height) = configure.new_size;
        target.configure((or_current(width, current.0), or_current(height, current.1)));
        if let Some(bar) = self.bar_of(surface) {
            bar.update_input_region(&self.compositor);
        }
    }
}

impl WindowHandler for Panel {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &XdgWindow) {
        self.close_settings();
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &XdgWindow,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(settings) = self.settings_surface(window.wl_surface()) else {
            return;
        };
        let current = settings.surface.logical_size.unwrap_or(settings.size);
        let size = if settings.is_fixed {
            settings.size
        } else {
            let (width, height) = configure.new_size;
            (
                width.map_or(current.0, NonZeroU32::get),
                height.map_or(current.1, NonZeroU32::get),
            )
        };
        settings.surface.configure(size);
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
                let keyboard = self.seats.get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.loop_handle.clone(),
                    Box::new(|panel: &mut Self, _, event| panel.press_key(&event)),
                );
                match keyboard {
                    Ok(keyboard) => self.keyboard = Some(keyboard),
                    Err(error) => eprintln!("rillway: the keyboard is unavailable: {error}"),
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
        pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if let PointerEventKind::Press { serial, .. } = event.kind {
                self.last_press = pointer
                    .data::<PointerData<()>>()
                    .map(|data| (data.seat().clone(), serial));
            }
            let is_enter = matches!(event.kind, PointerEventKind::Enter { .. });
            let is_leave = matches!(event.kind, PointerEventKind::Leave { .. });
            let is_toast = |toasts: &SlintSurface| toasts.layer.wl_surface() == &event.surface;
            if (is_enter || is_leave) && self.toast_surface.as_ref().is_some_and(is_toast) {
                self.toasts_hovered = is_enter;
            }
            let shape = if self.click_catcher(&event.surface).is_some() {
                if matches!(event.kind, PointerEventKind::Press { .. }) {
                    self.close_popup();
                }
                Shape::Default
            } else if let Some(surface) = self.slint_surface(&event.surface) {
                let shape = surface.pointer_event(event);
                let regions = self.regions.as_ref();
                let picker = self.color_picker.as_ref();
                if regions.is_some_and(|all| all.has(&event.surface))
                    || picker.is_some_and(|all| all.has(&event.surface))
                {
                    Shape::Crosshair
                } else {
                    shape
                }
            } else if let Some(settings) = self.settings_surface(&event.surface) {
                settings.surface.pointer_event(event)
            } else {
                continue;
            };
            if is_leave {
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

impl KeyboardHandler for Panel {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.is_settings_focused = self.settings_surface(surface).is_some();
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.is_settings_focused = false;
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        Panel::press_key(self, &event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        Panel::press_key(self, &event);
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
    }
}

impl Dispatch<wl_callback::WlCallback, SwitchAfterSync> for Panel {
    fn event(
        panel: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        SwitchAfterSync(workspace): &SwitchAfterSync,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(switcher) = &panel.switcher
            && switcher.send(*workspace).is_err()
        {
            eprintln!("rillway: the desktop switcher has stopped");
        }
    }
}

impl Dispatch<HyprlandToplevelExportFrameV1, ()> for Panel {
    fn event(
        panel: &mut Self,
        frame: &HyprlandToplevelExportFrameV1,
        event: hyprland_toplevel_export_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let preview = panel.preview.as_mut().map(|preview| &mut preview.pictures);
        let overview = panel
            .overview
            .as_mut()
            .map(|overview| &mut overview.pictures);
        for pictures in preview.into_iter().chain(overview) {
            let Some(index) = pictures
                .iter()
                .position(|picture| picture.capture.belongs_to(frame))
            else {
                continue;
            };
            match pictures[index].capture.handle(event, &panel.shm) {
                Progress::Waiting => {}
                Progress::Done(image) => pictures.swap_remove(index).tile.show_picture(image),
                Progress::Failed => pictures.swap_remove(index).tile.show_locked(),
            }
            return;
        }
    }
}

impl Dispatch<ZxdgExportedV2, ()> for Panel {
    fn event(
        panel: &mut Self,
        exported: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event
            && let Some(settings) = &mut panel.settings_surface
            && settings.exported.as_ref() == Some(exported)
        {
            settings.handle = Some(handle);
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

delegate_dispatch2!(Panel);
delegate_registry!(Panel);
delegate_noop!(Panel: WpViewporter);
delegate_noop!(Panel: ZxdgExporterV2);
delegate_noop!(Panel: ZwpIdleInhibitManagerV1);
delegate_noop!(Panel: ZwpIdleInhibitorV1);
delegate_noop!(Panel: WpViewport);
delegate_noop!(Panel: HyprlandToplevelExportManagerV1);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CenterMenu, FontTile, Overlay};

    const BAR: BarId = BarId(7);
    use crate::{DesktopCell, hyprland::WindowInfo, system::Wifi};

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

    const OVERLAY_SIZE: (u32, u32) = (440, 444);

    /// An empty popup.
    fn overlay(ui: &Ui) -> Result<(Overlay, UiWindow), Box<dyn Error>> {
        let overlay = Overlay::new()?;
        let window = UiWindow::new(&overlay, &ui.windows)?;
        Ok((overlay, window))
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
    /// Where the first section of the right group accepts clicks. Tray icons have some space
    /// around them.
    fn right_start(bar: &BarUi) -> f32 {
        let geometry = bar.bar.get_geometry();
        let is_tray_first = geometry.tray.shown && geometry.tray.left == geometry.right.left;
        geometry.right.left + if is_tray_first { 9.0 } else { 0.0 }
    }

    fn settle(window: &MinimalSoftwareWindow) {
        std::thread::sleep(Duration::from_millis(400));
        update_timers_and_animations();
        // Slint notices the end of an animation while drawing.
        let size = window.size();
        render(window, size.width, size.height);
        assert!(!window.has_active_animations());
    }

    #[test]
    fn overview_opens_with_a_right_click_and_reports_the_chosen_desktop()
    -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let state = hyprland::tests::state();

        let bar = ui.new_bar()?;
        bar.connect(BAR, &sender);
        controls::show_desktops(&bar.bar, &state, "DP-5");
        let window = &bar.window.window;
        render(window, 1600, BAR_HEIGHT);
        let first = bar.bar.get_desktops_x() + 23.0;
        click_with(window, first, 17.0, PointerEventButton::Right);
        assert!(
            events
                .try_iter()
                .any(|event| event == UiEvent::ToggleOverlay(BAR, DESKTOPS))
        );

        let view = OverviewView::new(&state, "DP-5").ok_or("no overview")?;
        view.show(&ui.overview);
        let (width, height) = view.window_size();
        let window = &ui.overview_window.window;
        render(window, width, height);
        // The middle of the second row, below the title and the names of the monitors.
        let rows = ui.overview.get_desktops().row_count() as f32;
        let row = (height as f32 - 57.0) / rows;
        click(window, width as f32 / 2.0, 57.0 + 1.5 * row);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::SelectDesktop(12)]
        );
        Ok(())
    }

    #[test]
    fn notification_actions_can_be_used() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = NOTIFICATIONS_SIZE;
        let window = &ui.notifications_window.window;
        // Clicks everywhere along a vertical line through the only card.
        let clicked_at = |x| {
            render(window, width, height);
            for y in (112..300).step_by(3) {
                click(window, x, y as f32);
            }
            let mut events: Vec<_> = events.try_iter().collect();
            events.dedup();
            events
        };
        let open = || UiEvent::InvokeNotification(0, None);
        let action = |index| UiEvent::InvokeNotification(0, Some(index));

        let mut history = notifications::tests::history_with_actions();
        history.show(&ui.notifications, None);
        assert_eq!(clicked_at(130.0), [open(), action(0), open()]);
        assert_eq!(clicked_at(250.0), [open(), action(1), open()]);
        assert_eq!(clicked_at(380.0), [open(), action(2), open()]);

        // The answer replaces the buttons, and a click no longer opens the notification.
        let mut reply = Reply::new(history.get(0).ok_or("no notification")?);
        history.show(&ui.notifications, Some(&reply));
        assert_eq!(clicked_at(390.0), []);
        reply.edit(&LauncherKey::Text("Hi".into()));
        history.show(&ui.notifications, Some(&reply));
        assert_eq!(clicked_at(390.0), [UiEvent::SendReply]);
        assert_eq!(clicked_at(200.0), []);

        // Nothing is offered that the service would not carry out.
        history.apply(notifications::Update::Invokable(None), 1);
        history.show(&ui.notifications, None);
        assert_eq!(clicked_at(160.0), []);
        Ok(())
    }

    #[test]
    fn toasts_can_be_used_and_make_room() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = toasts::SIZE;
        let window = &ui.toasts_window.window;
        let history = notifications::tests::history_with_actions();
        let mut toasts = Toasts::default();
        toasts.add(history.get(0).ok_or("no notification")?);
        let start = Instant::now();
        // Returns the height after the given time.
        let used_at = |toasts: &mut Toasts, seconds| {
            toasts.advance(start + Duration::from_secs(seconds), false);
            toasts.show(&ui.toasts, &history, None);
            render(window, width, height);
            ui.toasts.get_used_height()
        };
        assert_eq!(used_at(&mut toasts, 0), 0.0);
        let one = used_at(&mut toasts, 1);
        assert!(one > 100.0 && one < 200.0, "{one}");
        click(window, width as f32 - 20.0, 16.0);
        click(window, 200.0, 40.0);
        click(window, 120.0, one - 30.0);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                UiEvent::DismissToast(0),
                UiEvent::InvokeToast(0, None),
                UiEvent::InvokeToast(0, Some(0))
            ]
        );
        toasts.add(notifications::tests::entry(
            9,
            "Another",
            notifications::Timeout::Never,
        ));
        used_at(&mut toasts, 2);
        assert!(used_at(&mut toasts, 3) > one);
        toasts.hide(true);
        used_at(&mut toasts, 4);
        assert_eq!(used_at(&mut toasts, 5), 0.0);
        Ok(())
    }

    #[test]
    fn activity_only_takes_room_while_there_is_any() -> Result<(), Box<dyn Error>> {
        use activity::{Kind, tests::usage};

        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, events) = mpsc::channel();
        bar.connect(BAR, &sender);
        let window = &bar.window.window;
        let mut view = ActivityView::default();
        // Returns where the group on the right starts, and what the right edge opens.
        let measure = |view: &ActivityView, width| {
            view.show_on_bar(&bar.bar);
            render(window, width, BAR_HEIGHT);
            settle(window);
            let start = right_start(&bar);
            click(window, width as f32 - 10.0, 17.0);
            (start, events.try_iter().collect::<Vec<_>>())
        };
        let opens = |title| vec![UiEvent::ToggleOverlay(BAR, title)];

        let (empty, opened) = measure(&view, 1600);
        assert_eq!(opened, opens(CONTROL_CENTER));
        view.usages = vec![usage(Kind::Screen, "Browser", "")];
        let (one, opened) = measure(&view, 1600);
        assert_eq!((empty - one, opened), (64.0, opens(ACTIVITY)));
        view.usages
            .push(usage(Kind::Microphone, "Discord", "Microphone"));
        let (two, _) = measure(&view, 1600);
        assert_eq!(one - two, 24.0);
        view.updates = Some(updates::Updates {
            official: vec![updates::tests::package("linux")],
            ..Default::default()
        });
        let (all, _) = measure(&view, 1600);
        assert!(all < two);
        // Never covers the clock.
        for width in [700, 900, 1024] {
            let (start, _) = measure(&view, width);
            assert!(start >= bar.bar.get_geometry().center.right);
        }
        view = ActivityView::default();
        assert_eq!(measure(&view, 1600), (empty, opens(CONTROL_CENTER)));
        Ok(())
    }

    #[test]
    fn system_window_fits_its_contents() -> Result<(), Box<dyn Error>> {
        use crate::{
            PowerProfile,
            battery::{Battery, State, tests::battery},
            gpu::{self, Details, Usage},
            monitor::{Drive, Memory, Request},
            power::Power,
        };

        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = monitor_ui::SIZE;
        let window = &ui.system_window.window;
        let state = ui.system.global::<SystemState>();
        // The height of everything that is visible.
        let shown_with = |report: &Report, batteries: &[Battery]| {
            let readings = [Usage::Percent(120), Usage::Asleep]
                .map(|usage| gpu::Reading { usage, power: None });
            let snapshot = Snapshot {
                gpus: readings.into(),
                batteries: batteries.to_vec(),
                ..Snapshot::default()
            };
            monitor_ui::show(&state, report, &snapshot);
            // The first drawing only finds out how high the contents are.
            render(window, width, height);
            let pixels = render(window, width, height);
            let rows = pixels.chunks(width as usize);
            rows.filter(|row| row[200].alpha > 0).count() as u32
        };
        let shown = |report: &Report| shown_with(report, &[]);
        let mut report = Report::default();
        monitor_ui::show_status(&state, &Status::default());
        let empty = shown(&report);
        let mut one = battery("BAT0", State::Discharging, 20, 24, 12);
        let mut two = battery("BAT1", State::Idle, 10, 48, 0);
        one.history = vec![83; 61];
        two.history = vec![21; 61];
        let with_one = shown_with(&report, std::slice::from_ref(&one));
        assert!(with_one > empty);
        assert_eq!(shown_with(&report, &[one.clone(), two.clone()]), with_one);
        one.state = State::Idle;
        assert_eq!(shown_with(&report, std::slice::from_ref(&one)), with_one);
        two.state = State::Discharging;
        assert_eq!(shown_with(&report, &[one.clone(), two.clone()]), with_one);
        one.state = State::Discharging;
        assert_eq!(shown_with(&report, &[one, two]) - with_one, 56);
        assert!(empty > 100 && empty < height / 2, "{empty}");
        report.gpus = vec![
            Details {
                memory: Some(Memory { used: 1, total: 2 }),
                ..Details::default()
            },
            Details::default(),
        ];
        let with_gpus = shown(&report);
        assert!(with_gpus > empty);
        report.power = Some(Power {
            active: PowerProfile::Balanced,
            available: vec![PowerProfile::Balanced, PowerProfile::Performance],
            degraded: Some("lap-detected".into()),
        });
        let with_profiles = shown(&report);
        assert!(with_profiles > with_gpus);
        let (requests, selected) = mpsc::channel();
        monitor_ui::connect(&ui.system, &requests);
        let click_profile = |x, y| {
            click(window, x, y);
            selected.try_iter().collect::<Vec<_>>()
        };
        // The tabs are below the title and the heading.
        assert_eq!(
            click_profile(330.0, 76.0),
            [Request::SelectProfile(PowerProfile::Performance)]
        );
        // Already selected.
        assert_eq!(click_profile(400.0, 76.0), []);
        assert_eq!(
            click_profile(40.0, 76.0),
            [Request::SelectProfile(PowerProfile::Balanced)]
        );
        click_profile(330.0, 76.0);
        assert_eq!(state.get_profile(), 1);
        // Shows the actual one if it could not be changed.
        shown(&report);
        assert_eq!(state.get_profile(), 0);
        assert_eq!(events.try_iter().count(), 0);
        click(window, 200.0, height as f32 - 10.0);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [UiEvent::ClosePopup]);

        let drive = |index| Drive {
            path: format!("/mnt/{index}"),
            used: 1,
            available: 1,
        };
        report.drives = (0..60).map(drive).collect();
        assert_eq!(shown(&report), height);
        Ok(())
    }

    #[test]
    fn dashboards_fill_every_screen() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (dashboard, window) = ui.new_dashboard(&Look::read(&ui.system.global::<Theme>()))?;
        let state = dashboard.global::<SystemState>();
        dashboard.set_spectrum_maximum(visualizer::MAX_LEVEL);
        let spectrum = Rc::new(VecModel::from(vec![0; visualizer::BARS]));
        dashboard.set_spectrum(ModelRc::from(spectrum.clone()));
        dashboard::show_time(&dashboard, &Status::default());
        monitor_ui::show_status(&state, &Status::default());
        let shown = |report: &Report, (width, height)| {
            monitor_ui::show(&state, report, &Snapshot::default());
            let scale_factor = dashboard::zoom((width, height));
            dashboard.set_top_inset(BAR_HEIGHT as f32 / scale_factor);
            window
                .window
                .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
            // The first drawing only finds out how high the contents are.
            render(&window.window, width, height);
            render(&window.window, width, height)
        };
        let program = |index| monitor::Program {
            name: format!("program {index}"),
            cpu: 1.0,
            memory: 1,
        };
        let report = Report {
            programs: (0..40).map(program).collect(),
            ..Report::default()
        };
        for size in [
            (800, 480),
            (1024, 600),
            (3840, 2160),
            (1080, 1920),
            (320, 200),
        ] {
            let empty = shown(&Report::default(), size);
            assert!(
                empty
                    .chunks_exact(size.0 as usize)
                    .take(size.1 as usize - 1)
                    .all(|row| row[..size.0 as usize - 1]
                        .iter()
                        .all(|pixel| pixel.alpha == 255)),
                "{size:?}"
            );
            // The list of programs reaches the lower edge, and nothing is below it.
            let busy = shown(&report, size);
            let changed = busy
                .iter()
                .zip(&empty)
                .rposition(|(new, old)| argb8888(*new) != argb8888(*old));
            let last_row = changed.unwrap_or_default() / size.0 as usize;
            let share = last_row as f32 / size.1 as f32;
            assert!((0.5..0.99).contains(&share), "{size:?}: {share}");
            show_levels(&spectrum, &[65; visualizer::BARS]);
            let playing = shown(&report, size);
            assert!(
                playing
                    .iter()
                    .zip(&busy)
                    .any(|(new, old)| argb8888(*new) != argb8888(*old)),
                "{size:?}"
            );
            show_levels(&spectrum, &[0; visualizer::BARS]);
        }
        Ok(())
    }

    #[test]
    fn dashboards_warn_from_85_percent() -> Result<(), Box<dyn Error>> {
        use crate::{
            battery::{State, tests::battery},
            gpu::{Details, Power, Reading, Usage},
            monitor::{Drive, Memory},
        };

        let ui = Ui::new()?;
        let state = ui.system.global::<SystemState>();
        let warnings = |usage, watts, used, charge| {
            let memory = Memory { used, total: 100 };
            let report = Report {
                gpus: vec![Details {
                    memory: Some(memory),
                    ..Details::default()
                }],
                drives: vec![Drive {
                    path: "/".into(),
                    used,
                    available: 100 - used,
                }],
                ..Report::default()
            };
            let snapshot = Snapshot {
                gpus: vec![Reading {
                    usage,
                    power: Some(Power { watts, limit: 100 }),
                }],
                batteries: vec![battery("BAT0", State::Discharging, charge, 100, 1)],
                ..Snapshot::default()
            };
            monitor_ui::show(&state, &report, &snapshot);
            (
                state.get_gpu_overloaded(),
                state.get_drive_full(),
                state.get_battery_low(),
            )
        };
        let calm = Usage::Percent(84);
        assert_eq!(warnings(calm, 84, 84, 21), (false, false, false));
        assert!(warnings(Usage::Percent(85), 0, 0, 21).0);
        assert!(warnings(Usage::Asleep, 85, 0, 21).0);
        assert_eq!(warnings(Usage::Asleep, 0, 85, 21), (true, true, false));
        assert_eq!(warnings(calm, 0, 0, 20), (false, false, true));
        // Without any of them, nothing is left of the warnings.
        monitor_ui::show(&state, &Report::default(), &Snapshot::default());
        assert!(!state.get_gpu_overloaded() && !state.get_drive_full() && !state.get_battery_low());
        Ok(())
    }

    #[test]
    fn calendar_can_be_turned_and_selected() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = calendar_ui::SIZE;
        let window = &ui.calendar_window.window;
        let mut view = calendar_ui::tests::view();
        view.show(&ui.calendar);
        render(window, width, height);
        let clicked = |x, y| {
            click(window, x, y);
            events.try_iter().collect::<Vec<_>>()
        };
        let event = |event| [UiEvent::Calendar(event)];
        // The first and the last visible day.
        assert_eq!(clicked(80.0, 175.0), event(CalendarEvent::Select(0)));
        assert_eq!(clicked(395.0, 345.0), event(CalendarEvent::Select(41)));
        assert_eq!(clicked(405.0, 119.0), event(CalendarEvent::Turn(1)));
        assert_eq!(clicked(360.0, 119.0), event(CalendarEvent::Today));
        assert_eq!(clicked(40.0, 60.0), []);
        assert_eq!(clicked(200.0, height as f32 - 10.0), [UiEvent::ClosePopup]);
        let position = LogicalPosition::new(200.0, 250.0);
        window.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: -15.0,
        });
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            event(CalendarEvent::Turn(1))
        );

        // The frame grows with the events, and is shorter without khal.
        let frame_height = |view: &CalendarView| {
            view.show(&ui.calendar);
            render(window, width, height);
            let pixels = render(window, width, height);
            let rows = pixels.chunks(width as usize);
            rows.filter(|row| row[200].alpha > 0).count()
        };
        let empty = frame_height(&view);
        view.handle(CalendarEvent::Move(5));
        assert_eq!(frame_height(&view), empty + 24);
        view.update_events(None);
        assert!(frame_height(&view) < empty);
        Ok(())
    }

    #[test]
    fn windows_and_screens_can_be_shared() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let window = &ui.share_window.window;
        let (reply, _answer) = mpsc::channel();
        let mut share = SharePicker::new(share_picker::tests::request(), reply);
        let (width, height) = share.size(1000);
        share.show(&ui.share);
        render(window, width, height);
        let clicked = |x, y| {
            click(window, x, y);
            events.try_iter().collect::<Vec<_>>()
        };
        let share_event = |event| vec![UiEvent::Share(event)];
        // The first position of the pointer does not change the selection.
        assert_eq!(clicked(60.0, 120.0), share_event(ShareEvent::Pick(0)));
        assert_eq!(
            clicked(300.0, 120.0),
            [ShareEvent::Point(1), ShareEvent::Pick(1)].map(UiEvent::Share)
        );
        // There are only two windows.
        assert_eq!(clicked(600.0, 120.0), []);
        assert_eq!(
            clicked(240.0, 54.0),
            share_event(ShareEvent::Open(Page::Screens))
        );
        assert_eq!(clicked(370.0, 54.0), share_event(ShareEvent::SelectRegion));
        assert_eq!(
            clicked(width as f32 - 130.0, height as f32 - 20.0),
            share_event(ShareEvent::ToggleRestoring)
        );
        assert_eq!(
            clicked(width as f32 - 50.0, height as f32 - 20.0),
            [UiEvent::ClosePopup]
        );
        Ok(())
    }

    #[test]
    fn regions_are_selected_by_dragging() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        let look = Look::read(&ui.share.global::<Theme>());
        let (_region, window) = ui.new_region(2, "DP-1", &look, &sender)?;
        let window = &window.window;
        render(window, 800, 600);
        let drag = |from: (f32, f32), to: (f32, f32)| {
            let position = |(x, y)| LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            for event in [
                WindowEvent::PointerMoved {
                    position: position(from),
                },
                WindowEvent::PointerPressed {
                    position: position(from),
                    button,
                },
                WindowEvent::PointerMoved {
                    position: position(to),
                },
                WindowEvent::PointerReleased {
                    position: position(to),
                    button,
                },
            ] {
                window.dispatch_event(event);
            }
            events.try_iter().collect::<Vec<_>>()
        };
        let picked = |x, y, width, height| {
            let region = ScreenRegion {
                x,
                y,
                width,
                height,
            };
            [UiEvent::Share(ShareEvent::PickRegion(2, region))]
        };
        assert_eq!(drag((100.0, 50.0), (300.0, 90.0)), picked(100, 50, 200, 40));
        // Backwards, and beyond the edge of the monitor.
        assert_eq!(drag((300.4, 90.6), (-50.0, -9.0)), picked(0, 0, 300, 91));
        assert_eq!(
            drag((700.0, 500.0), (900.0, 900.0)),
            picked(700, 500, 100, 100)
        );
        // Too small to be on purpose.
        assert_eq!(drag((100.0, 100.0), (105.0, 300.0)), []);
        click_with(window, 100.0, 100.0, PointerEventButton::Right);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::Share(ShareEvent::CancelRegion)]
        );
        Ok(())
    }

    #[test]
    fn colors_are_picked_from_the_picture() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        let look = Look::read(&ui.share.global::<Theme>());
        // Has twice the resolution of the window. Every pixel contains its position.
        let mut picture = ScreenPicture::new(400, 240);
        for (index, pixel) in picture.make_mut_slice().iter_mut().enumerate() {
            *pixel = slint::Rgb8Pixel {
                r: (index % 400 / 2) as u8,
                g: (index / 400) as u8,
                b: 7,
            };
        }
        let (_picker, window) = ui.new_color_picker(picture, &look, &sender)?;
        let window = &window.window;
        render(window, 200, 120);
        let picked = |x, y| {
            click(window, x, y);
            events.try_iter().collect::<Vec<_>>()
        };
        let color = |r, g| [UiEvent::Color(ColorEvent::Pick([r, g, 7]))];
        assert_eq!(picked(0.0, 0.0), color(0, 0));
        assert_eq!(picked(50.0, 30.0), color(50, 60));
        // The last pixel.
        assert_eq!(picked(199.9, 119.9), color(199, 239));
        click_with(window, 50.0, 30.0, PointerEventButton::Right);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::Color(ColorEvent::Cancel)]
        );
        Ok(())
    }

    #[test]
    fn emojis_can_be_picked() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let window = &ui.emojis_window.window;
        let mut emojis = emojis::tests::emojis();
        let (width, height) = emojis.open(1000);
        emojis.show(&ui.emojis);
        render(window, width, height);
        let events = || {
            events
                .try_iter()
                .filter(|event| !matches!(event, UiEvent::Emoji(EmojiEvent::Point(_))))
                .collect::<Vec<_>>()
        };
        // The third emoji of the second row.
        let (x, y) = (16.0 + 2.5 * 44.0, 126.0 + 1.5 * 44.0);
        click(window, x, y);
        assert_eq!(events(), [UiEvent::Emoji(EmojiEvent::Pick(12))]);
        click_with(window, x, y, PointerEventButton::Right);
        assert_eq!(events(), [UiEvent::Emoji(EmojiEvent::Add(12))]);
        // The last tab and the last color.
        click(window, width as f32 - 30.0, 98.0);
        assert_eq!(events(), [UiEvent::Emoji(EmojiEvent::Category(8))]);
        click(window, width as f32 - 28.0, 58.0);
        assert_eq!(events(), [UiEvent::Emoji(EmojiEvent::Tone(5))]);
        Ok(())
    }

    #[test]
    fn games_can_be_started() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let window = &ui.games_window.window;
        let mut library = games_ui::tests::library();
        let (width, height) = library.open(games_ui::Layout::Full, 1000, 1);
        library.show(&ui.games);
        render(window, width, height);
        let events = || events.try_iter().collect::<Vec<_>>();

        // The second cover, first while the pointer rests there.
        let (x, y) = (16.0 + 140.0 + 60.0, 264.0 + 44.0 + 90.0);
        let position = LogicalPosition::new(x, y);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        assert_eq!(events(), []);
        let position = LogicalPosition::new(x + 1.0, y);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        assert_eq!(events(), [UiEvent::Game(GameEvent::Point(1))]);
        click(window, x + 1.0, y);
        assert_eq!(events().last(), Some(&UiEvent::Game(GameEvent::Start(1))));

        click(window, 90.0, 42.0 + 172.0);
        assert_eq!(events(), [UiEvent::Game(GameEvent::Play)]);
        // The third tab.
        click(window, 16.0 + 2.5 * 116.0, 264.0 + 18.0);
        assert_eq!(events(), [UiEvent::Game(GameEvent::Store(2))]);

        // Small screens show the covers further up.
        let (width, height) = library.open(games_ui::Layout::Full, 500, 1);
        library.show(&ui.games);
        render(window, width, height);
        click(window, 60.0, 42.0 + 44.0 + 90.0);
        assert_eq!(events().last(), Some(&UiEvent::Game(GameEvent::Start(0))));

        // Next to the pointer, the second row starts with the fifth cover.
        let (width, height) = library.open(games_ui::Layout::AtPointer, 1000, 1);
        library.show(&ui.games);
        render(window, width, height);
        click(window, 60.0, 264.0 + 44.0 + 204.0 + 90.0);
        assert_eq!(events().last(), Some(&UiEvent::Game(GameEvent::Start(4))));
        // The tabs are narrower.
        click(window, 16.0 + 2.5 * 80.0, 264.0 + 18.0);
        assert_eq!(events().last(), Some(&UiEvent::Game(GameEvent::Store(2))));
        Ok(())
    }

    #[test]
    fn wallpapers_can_be_picked() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let window = &ui.picker_window.window;
        let mut picker = wallpaper_ui::tests::picker(19);
        let (width, height) = picker.open("DP-1", false, 600);
        picker.show(&ui.picker, None, Colors::Cyberpunk);
        render(window, width, height);
        let clicked = |x, y| {
            click(window, x, y);
            let events = events.try_iter().filter_map(|event| match event {
                UiEvent::Picker(PickerEvent::Point(_)) => None,
                UiEvent::Picker(event) => Some(event),
                _ => None,
            });
            events.collect::<Vec<_>>()
        };
        assert_eq!(clicked(60.0, 120.0), [PickerEvent::Pick(0)]);
        assert_eq!(clicked(800.0, 400.0), [PickerEvent::Pick(11)]);
        assert_eq!(clicked(240.0, 54.0), [PickerEvent::Restrict(true)]);
        assert_eq!(clicked(360.0, 54.0), [PickerEvent::Random]);
        assert_eq!(
            clicked(820.0, 54.0),
            [PickerEvent::UseColors(Colors::Wallpaper)]
        );
        assert_eq!(clicked(500.0, height as f32 - 10.0), []);
        Ok(())
    }

    #[test]
    fn settings_can_be_changed() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = settings_ui::SIZE;
        let window = &ui.settings_window.window;
        // There are no files, so everything has its default.
        let config = Config::load("/does/not/exist".into());
        let mut view = SettingsView::default();
        view.set_monitors(vec!["DP-1".into(), "DP-2".into()]);
        view.show(&ui.settings, &config);
        render(window, width, height);
        let clicked = |x, y| {
            click(window, x, y);
            events.try_iter().collect::<Vec<_>>()
        };
        let event = |event| [UiEvent::Settings(event)];
        assert_eq!(clicked(300.0, 15.0), [UiEvent::MoveSettings]);
        assert_eq!(clicked(1010.0, 15.0), [UiEvent::CloseSettings]);
        assert_eq!(clicked(970.0, 308.0), [UiEvent::RandomWallpaper]);
        assert_eq!(clicked(765.0, 308.0), [UiEvent::SwitchTo(WALLPAPERS)]);
        assert_eq!(
            clicked(870.0, 308.0),
            [UiEvent::Choose(file_dialog::Kind::Image)]
        );
        assert_eq!(
            clicked(970.0, 361.0),
            [UiEvent::Choose(file_dialog::Kind::Folder)]
        );
        assert_eq!(clicked(400.0, 460.0), event(SettingsEvent::Glitch(false)));

        let mut open = |page: usize| {
            assert_eq!(
                clicked(100.0, 110.0 + page as f32 * 56.0),
                event(SettingsEvent::Page(page))
            );
            view.handle(SettingsEvent::Page(page), config.settings());
            view.show(&ui.settings, &config);
            render(window, width, height);
        };
        open(1);
        assert_eq!(clicked(970.0, 169.0), event(SettingsEvent::ToggleBars));
        // The first row is below a heading.
        assert_eq!(
            clicked(400.0, 312.0),
            event(SettingsEvent::ToggleElement(0))
        );
        assert_eq!(
            clicked(400.0, 360.0),
            event(SettingsEvent::ToggleElement(1))
        );
        open(2);
        // Below the explanation.
        assert_eq!(
            clicked(400.0, 165.0),
            event(SettingsEvent::ToggleDashboard(0))
        );
        assert_eq!(
            clicked(400.0, 220.0),
            event(SettingsEvent::ToggleDashboard(1))
        );
        open(4);
        assert_eq!(
            clicked(950.0, 113.0),
            event(SettingsEvent::WallpaperColors(true))
        );
        assert_eq!(clicked(400.0, 169.0), event(SettingsEvent::Light(true)));
        assert_eq!(clicked(400.0, 320.0), event(SettingsEvent::Scheme(0)));
        assert_eq!(clicked(940.0, 412.0), event(SettingsEvent::Scheme(8)));
        open(5);
        ui.settings
            .set_fonts(ModelRc::from(["A", "B", "C", "D"].map(|name| FontTile {
                index: 7,
                name: name.into(),
                active: false,
            })));
        render(window, width, height);
        assert_eq!(clicked(400.0, 220.0), event(SettingsEvent::Font(7)));
        open(6);
        assert_eq!(
            clicked(460.0, 175.0),
            [UiEvent::Choose(file_dialog::Kind::LockPicture)]
        );
        // There is no picture to remove.
        assert_eq!(clicked(560.0, 175.0), []);
        assert_eq!(
            clicked(400.0, 227.0),
            event(SettingsEvent::WindowPictures(false))
        );
        assert_eq!(
            clicked(400.0, 283.0),
            event(SettingsEvent::LockMusic(false))
        );
        assert_eq!(
            clicked(400.0, 339.0),
            event(SettingsEvent::Fingerprint(false))
        );
        assert_eq!(
            clicked(400.0, 395.0),
            event(SettingsEvent::LockBeforeSleep(false))
        );
        // Below another heading.
        assert_eq!(
            clicked(400.0, 485.0),
            event(SettingsEvent::LockSounds(false))
        );
        assert_eq!(clicked(974.0, 541.0), [UiEvent::PlayLockSounds]);
        // The menu opens above the button, and covers everything else until it is closed.
        assert_eq!(clicked(850.0, 541.0), []);
        assert!(ui.settings.get_menu_opened());
        settle(window);
        assert_eq!(clicked(974.0, 541.0), []);
        assert!(!ui.settings.get_menu_opened());
        clicked(850.0, 541.0);
        settle(window);
        assert_eq!(clicked(800.0, 505.0), event(SettingsEvent::SoundStyle(9)));
        assert!(!ui.settings.get_menu_opened());
        // The keys start at the current one.
        clicked(850.0, 541.0);
        ui.settings.invoke_step_in_menu(1);
        ui.settings.invoke_step_in_menu(1);
        ui.settings.invoke_step_in_menu(-1);
        ui.settings.invoke_choose_in_menu();
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            event(SettingsEvent::SoundStyle(1))
        );
        settle(window);
        open(7);
        assert_eq!(clicked(400.0, 113.0), event(SettingsEvent::Matugen(false)));
        open(8);
        // Only the second click counts.
        assert_eq!(clicked(970.0, 225.0), []);
        assert_eq!(clicked(970.0, 225.0), event(SettingsEvent::Reset));

        // Narrow windows only show the icons of the pages.
        let (width, height) = settings_ui::MIN_SIZE;
        render(window, width, height);
        assert_eq!(clicked(40.0, 110.0), event(SettingsEvent::Page(0)));
        assert_eq!(clicked(75.0, 110.0), []);
        Ok(())
    }

    #[test]
    fn monitors_can_be_changed_and_confirmed() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (width, height) = settings_ui::SIZE;
        let window = &ui.settings_window.window;
        let config = Config::load("/does/not/exist".into());
        let mut view = SettingsView::default();
        view.handle(SettingsEvent::Page(3), config.settings());
        view.show(&ui.settings, &config);
        let now = Instant::now();
        let mut editor = displays::tests::editor();
        displays_ui::show(&ui.settings, &editor, now);
        render(window, width, height);
        let received = || {
            let events = events.try_iter().map(|event| match event {
                UiEvent::Display(event) => Ok(event),
                other => Err(format!("{other:?}")),
            });
            events.collect::<Result<Vec<_>, _>>()
        };
        // The map: the first monitor is on the left, the small one at the top right.
        click(window, 400.0, 190.0);
        assert_eq!(received()?, [DisplayEvent::Select(0)]);
        let button = PointerEventButton::Left;
        let at = |x, y| LogicalPosition::new(x, y);
        let position = at(400.0, 190.0);
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        let position = at(400.0, 260.0);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        let moved = received()?;
        assert!(
            matches!(moved[..], [DisplayEvent::Select(0), DisplayEvent::Move(0, x, y)]
                if x.abs() < 1.0 && y > 500.0),
            "{moved:?}"
        );
        click(window, 660.0, 324.0);
        assert_eq!(received()?, [DisplayEvent::Select(1)]);
        click(window, 400.0, 370.0);
        assert_eq!(received()?, [DisplayEvent::Toggle]);
        // The menu of the resolutions.
        assert!(!ui.settings.get_menu_opened());
        click(window, 920.0, 421.0);
        assert!(ui.settings.get_menu_opened());
        ui.settings.invoke_step_in_menu(1);
        ui.settings.invoke_choose_in_menu();
        assert_eq!(received()?, [DisplayEvent::Resolution(1)]);

        // The buttons only appear when there is something to apply.
        settle(window);
        click(window, 970.0, 597.0);
        assert!(!received()?.contains(&DisplayEvent::Apply));
        editor.handle(DisplayEvent::Resolution(1));
        displays_ui::show(&ui.settings, &editor, now);
        render(window, width, height);
        click(window, 970.0, 597.0);
        assert_eq!(received()?, [DisplayEvent::Apply]);
        editor.handle(DisplayEvent::Apply);
        editor.confirm_trial(now);
        displays_ui::show(&ui.settings, &editor, now);
        // Can be confirmed on every page.
        view.handle(SettingsEvent::Page(0), config.settings());
        view.show(&ui.settings, &config);
        render(window, width, height);
        click(window, 970.0, 597.0);
        click(window, 890.0, 597.0);
        assert_eq!(received()?, [DisplayEvent::Keep, DisplayEvent::Revert]);

        // Hyprland does not load the file.
        view.handle(SettingsEvent::Page(3), config.settings());
        view.show(&ui.settings, &config);
        displays_ui::show(&ui.settings, &DisplayEditor::default(), now);
        ui.settings
            .set_monitor_names(ModelRc::from(["DP-1".into()]));
        render(window, width, height);
        click(window, 970.0, 113.0);
        assert_eq!(received()?, [DisplayEvent::Link]);

        // The last page is still there on small screens.
        let (width, height) = settings_ui::MIN_SIZE;
        render(window, width, height);
        click(window, 40.0, 505.0);
        let last: Vec<_> = events.try_iter().collect();
        assert_eq!(last, [UiEvent::Settings(SettingsEvent::Page(8))]);
        Ok(())
    }

    #[test]
    fn colors_can_be_replaced() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let theme = ui.system.global::<Theme>();
        let default = Look::read(&theme);
        let scheme = Scheme {
            primary: "#00ff00".into(),
            tertiary: "#0000ff".into(),
            surface: "#101010".into(),
            text: "#ffffff".into(),
            muted_text: "#cccccc".into(),
        };
        let look = Look::from_scheme(&scheme).ok_or("the colors are valid")?;
        ui.apply_look(&look);
        assert_eq!(Look::read(&theme), look);
        assert_ne!(look, default);
        ui.apply_look(&default);
        assert_eq!(Look::read(&theme), default);
        Ok(())
    }

    #[test]
    fn activity_window_fits_its_contents() -> Result<(), Box<dyn Error>> {
        use activity::{Kind, tests::usage};

        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let (requests, checks) = mpsc::channel();
        activity_ui::connect(&ui.activity, &requests);
        let (width, height) = activity_ui::SIZE;
        let window = &ui.activity_window.window;
        // The height of everything that is visible.
        let shown = |view: &ActivityView| {
            view.show(&ui.activity);
            let pixels = render(window, width, height);
            let rows = pixels.chunks(width as usize);
            rows.filter(|row| row[200].alpha > 0).count() as u32
        };

        let mut view = ActivityView::default();
        let without_updates = shown(&view);
        assert!(without_updates < 130, "{without_updates}");
        view.usages = vec![usage(Kind::Microphone, "Discord", "Microphone")];
        view.updates = Some(updates::Updates::default());
        let up_to_date = shown(&view);
        assert!(up_to_date > without_updates && up_to_date < height / 2);
        click(window, 400.0, up_to_date as f32 - 25.0);
        assert_eq!(checks.try_iter().count(), 1);
        // One check at a time is enough.
        view.updates = Some(updates::Updates {
            is_checking: true,
            ..Default::default()
        });
        shown(&view);
        click(window, 400.0, up_to_date as f32 - 25.0);
        assert_eq!(checks.try_iter().count(), 0);
        assert_eq!(events.try_iter().count(), 0);
        click(window, 200.0, height as f32 - 10.0);
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [UiEvent::ClosePopup]);

        view.updates = Some(updates::Updates {
            official: vec![updates::tests::package("linux"); 80],
            ..Default::default()
        });
        assert_eq!(shown(&view), height);
        Ok(())
    }

    #[test]
    fn display_effects_have_quick_actions_and_privacy_keeps_its_bar_slot()
    -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, actions) = mpsc::channel();
        center_ui::connect_display_effects(&ui.center, &sender);
        // The symbol stays in front of the others.
        bar.bar.set_awake(true);
        let show = |privacy, blur| {
            let display_effects = hyprland::DisplayEffects {
                screen_share_privacy: privacy,
                blur,
            };
            center_ui::show_display_effects(&ui.center, display_effects);
            controls::show(
                &bar.bar,
                &Snapshot {
                    display_effects,
                    vpn: true,
                    ..Snapshot::default()
                },
            );
            let pixels = render(&bar.window.window, 1920, BAR_HEIGHT);
            render(
                &ui.center_window.window,
                center_ui::SIZE.0,
                center_ui::SIZE.1,
            );
            let status = bar.bar.get_geometry().status;
            let start = status.x as usize;
            let icon: Vec<_> = pixels
                .chunks(1920)
                .skip(10)
                .take(14)
                .flat_map(|row| row[start..start + 14].iter().copied().map(argb8888))
                .collect();
            (status.width, icon)
        };
        let popup = &ui.center_window.window;
        let (width, unavailable) = show(None, None);
        click(popup, 35.0, 282.0);
        assert!(actions.try_recv().is_err());
        let (off_width, off) = show(Some(false), Some(true));
        assert_eq!(off_width, width);
        assert_eq!(off, unavailable, "both have the disabled color");
        assert!(ui.center.get_blur());
        assert!(!bar.bar.get_screen_share_privacy());

        let (on_width, on) = show(Some(true), Some(false));
        assert_eq!(on_width, width);
        assert_ne!(on, off);
        assert!(bar.bar.get_screen_share_privacy());
        click(popup, 35.0, 282.0);
        click(popup, 253.0, 282.0);
        assert_eq!(
            actions.try_iter().collect::<Vec<_>>(),
            [Action::ToggleScreenSharePrivacy, Action::ToggleBlur]
        );
        Ok(())
    }

    #[test]
    fn wifi_share_opens_from_the_network_row_and_clears_on_back() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let mut view = CenterView::default();
        view.update(center_ui::tests::state());
        view.handle(CenterEvent::ToggleMenu(CenterMenu::Network));
        view.show(&ui.center);

        let window = &ui.center_window.window;
        let (width, height) = center_ui::SIZE;
        let render_menu = |height| {
            render(window, width, height);
            std::thread::sleep(Duration::from_millis(300));
            update_timers_and_animations();
            render(window, width, height)
        };
        render_menu(height);
        click(window, 382.0, 145.0);
        let UiEvent::Center(event @ CenterEvent::ShareRow(1)) = events.try_recv()? else {
            panic!("the Share button should open the share view");
        };
        let Some(center::Request::ShareWifi(id, profile)) = view.handle(event) else {
            panic!("a saved network should have a shareable profile");
        };
        assert_eq!(profile.as_str(), "/profile");
        view.update_wifi_share(id, Ok(crate::network::tests::share_details()));
        view.show(&ui.center);
        let pixels = render_menu(height);
        assert!(ui.center.get_wifi_share_has_qr());
        let pixel = |x: usize, y: usize| pixels[y * width as usize + x];
        assert_eq!(argb8888(pixel(18, 132)), [255, 255, 255, 255]);
        assert!((145..190).any(|y| (30..75).any(|x| argb8888(pixel(x, y)) == [0, 0, 0, 255])));
        click(window, 407.0, 141.0);
        assert_eq!(
            events.try_recv()?,
            UiEvent::Center(CenterEvent::CopyWifi(crate::WifiField::Name))
        );
        assert_eq!(
            view.wifi_copy_text(crate::WifiField::Name)
                .unwrap()
                .0
                .as_str(),
            r#"Home 123; Café:"west""#
        );
        let details = view.wifi_copy_text(crate::WifiField::Details).unwrap();
        assert!(details.0.contains("Hidden network: Yes"));
        assert!(details.0.ends_with(r#"key0123456789\with,delimiters;"#));

        // The header remains reachable when the control center is height-limited.
        render_menu(560);
        click(window, 413.0, 111.0);
        assert_eq!(
            events.try_recv()?,
            UiEvent::Center(CenterEvent::CloseWifiShare)
        );
        view.handle(CenterEvent::CloseWifiShare);
        view.update_wifi_share(id, Ok(crate::network::tests::share_details()));
        view.show(&ui.center);
        assert!(!ui.center.get_wifi_share_open());
        assert!(ui.center.get_wifi_share_password().is_empty());
        Ok(())
    }

    #[test]
    fn control_center_reports_clicks_and_confirms_power_actions() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let mut view = CenterView::default();
        view.update(center_ui::tests::state());
        view.show(&ui.center);
        let window = &ui.center_window.window;
        let (width, height) = center_ui::SIZE;
        let pixels = render(window, width, height);
        let below = pixels.last().ok_or("no pixels")?;
        assert_eq!(below.alpha, 0, "only the frame is visible");
        let clicked = |x, y| {
            click(window, x, y);
            events.try_iter().last()
        };
        let center = |event| Some(UiEvent::Center(event));

        // The symbol switches, the rest opens the menu.
        assert_eq!(clicked(35.0, 66.0), center(CenterEvent::ToggleWifi));
        assert_eq!(
            clicked(150.0, 66.0),
            center(CenterEvent::ToggleMenu(CenterMenu::Network))
        );
        assert_eq!(clicked(253.0, 66.0), center(CenterEvent::ToggleBluetooth));
        assert_eq!(
            clicked(35.0, 120.0),
            center(CenterEvent::ToggleMute(Direction::Output))
        );
        assert_eq!(
            clicked(380.0, 120.0),
            center(CenterEvent::ToggleMenu(CenterMenu::Microphone))
        );
        assert_eq!(clicked(35.0, 174.0), center(CenterEvent::ToggleVpn));
        assert_eq!(
            clicked(150.0, 174.0),
            center(CenterEvent::ToggleMenu(CenterMenu::Vpn))
        );
        // This one has no menu.
        for x in [253.0, 380.0] {
            assert_eq!(clicked(x, 174.0), center(CenterEvent::ToggleNight));
        }
        for x in [35.0, 150.0] {
            assert_eq!(clicked(x, 228.0), Some(UiEvent::ToggleIdleInhibitor));
            assert_eq!(
                clicked(x + 218.0, 228.0),
                Some(UiEvent::Color(ColorEvent::Start))
            );
        }
        // The middle of the slider.
        let middle = 52.0 + (428.0 - 92.0) / 2.0;
        assert_eq!(
            clicked(middle, 274.0),
            center(CenterEvent::SetVolume(Direction::Output, 50))
        );
        assert_eq!(
            clicked(28.0, 306.0),
            center(CenterEvent::ToggleMute(Direction::Input))
        );
        // Between two buttons and below the frame.
        assert_eq!(clicked(230.0, 93.0), None);
        assert_eq!(clicked(230.0, 554.0), Some(UiEvent::ClosePopup));

        // Below two devices, the heading has a button to search for others.
        view.handle(CenterEvent::ToggleMenu(CenterMenu::Bluetooth));
        view.show(&ui.center);
        render(window, width, height);
        settle(window);
        let heading = 94.0 + 2.0 * 42.0 + 4.0 + 11.0;
        assert_eq!(clicked(100.0, heading), None);
        assert_eq!(
            clicked(width as f32 - 40.0, heading),
            center(CenterEvent::ClickRow(2))
        );
        // There is space between it and the rows around it.
        for y in [heading - 13.0, heading + 14.0] {
            assert_eq!(clicked(width as f32 - 40.0, y), None);
        }

        // The button at the end of a row does not click the row.
        let (x, y) = (width as f32 - 38.0, 94.0 + 19.0);
        assert_eq!(clicked(x, y), center(CenterEvent::ForgetRow(0)));
        assert_eq!(clicked(200.0, y), center(CenterEvent::ClickRow(0)));
        view.handle(CenterEvent::ForgetRow(0));
        view.show(&ui.center);
        assert_eq!(clicked(x, y), center(CenterEvent::ForgetRow(0)));

        // Questions take the place of the list.
        let compare = crate::pairing::Kind::Compare("123456".into());
        view.update(center_ui::tests::asking(compare));
        view.show(&ui.center);
        render(window, width, height);
        settle(window);
        let y = 94.0 + 125.0;
        assert_eq!(clicked(70.0, y), center(CenterEvent::CancelPrompt));
        assert_eq!(clicked(width as f32 - 70.0, y), center(CenterEvent::Join));
        let show = crate::pairing::Kind::Show("123456".into());
        view.update(center_ui::tests::asking(show));
        view.show(&ui.center);
        render(window, width, height);
        assert_eq!(clicked(width as f32 - 70.0, y), None);
        view.update(center_ui::tests::state());

        // The menu moves everything below its button.
        view.handle(CenterEvent::ToggleMenu(CenterMenu::Output));
        view.show(&ui.center);
        // The animation starts with the first frame.
        render(window, width, height);
        settle(window);
        assert_eq!(clicked(200.0, 160.0), None, "already in use");
        assert_eq!(clicked(200.0, 220.0), center(CenterEvent::ClickRow(1)));
        // The middle of the slider and the symbol of the second device.
        let middle = 16.0 + 10.0 + 36.0 + (400.0 - 92.0) / 2.0;
        assert_eq!(
            clicked(middle, 248.0),
            center(CenterEvent::SetRowVolume(1, 50))
        );
        assert_eq!(clicked(39.0, 248.0), center(CenterEvent::ToggleRowMute(1)));
        // Updates in between do not end a drag, even if it leaves the slider.
        let move_to = |x, y| {
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(x, y),
            });
        };
        let button = PointerEventButton::Left;
        move_to(middle, 248.0);
        window.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(middle, 248.0),
            button,
        });
        let mut state = center_ui::tests::state();
        state.outputs[1].percent = 77;
        view.update(state);
        view.show(&ui.center);
        render(window, width, height);
        move_to(middle + 30.8, 290.0);
        assert_eq!(
            events.try_iter().last(),
            center(CenterEvent::SetRowVolume(1, 60))
        );
        window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(middle + 30.8, 290.0),
            button,
        });
        events.try_iter().for_each(drop);
        assert_eq!(clicked(230.0, 554.0), Some(UiEvent::ClosePopup));
        assert_eq!(clicked(35.0, 174.0 + 124.0), center(CenterEvent::ToggleVpn));

        let y = 408.0 + 124.0 - 36.0;
        assert_eq!(
            clicked(60.0, y),
            center(CenterEvent::Power(PowerAction::Lock))
        );
        assert_eq!(clicked(400.0, y), None);
        // Another button does not confirm it.
        assert_eq!(clicked(315.0, y), None);
        assert_eq!(clicked(400.0, y), None);
        assert_eq!(
            clicked(400.0, y),
            center(CenterEvent::Power(PowerAction::ShutDown))
        );
        assert_eq!(clicked(400.0, y), None);
        Ok(())
    }

    #[test]
    fn control_center_leads_to_settings_and_wallpapers() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let window = &ui.center_window.window;
        let (width, height) = center_ui::SIZE;
        render(window, width, height);
        for x in [79.0, 150.0] {
            click(window, width as f32 - x, 15.0);
        }
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [SETTINGS, WALLPAPERS].map(UiEvent::SwitchTo)
        );
        Ok(())
    }

    #[test]
    fn launcher_rows_can_be_pointed_at_clicked_and_scrolled() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let names: Vec<String> = (10..30).map(|number| format!("App {number}")).collect();
        let mut launcher =
            launcher::tests::launcher(&names.iter().map(String::as_str).collect::<Vec<_>>());
        launcher.show(&ui.launcher, 1);
        let window = &ui.launcher_window.window;
        let (width, height) = launcher::Layout::FULL.size;
        render(window, width, height);
        assert_eq!(ui.launcher.get_rows().row_count(), 8);

        // The third row. A pointer that has not moved yet selects nothing.
        let (x, y) = (200.0, 96.0 + 2.0 * 46.0 + 20.0);
        click(window, x, y);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::LaunchRow(2)]
        );
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y + 46.0),
        });
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::PointAtRow(3)]
        );
        window.dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(200.0, 200.0),
            delta_x: 0.0,
            delta_y: -15.0,
        });
        assert!(
            events
                .try_iter()
                .any(|event| event == UiEvent::ScrollLauncher(1))
        );

        launcher.scroll(1);
        launcher.show(&ui.launcher, 1);
        let first = ui.launcher.get_rows().row_data(0).ok_or("no rows")?;
        assert_eq!((first.name.as_str(), first.selected), ("App 11", true));
        Ok(())
    }

    #[test]
    fn copied_entries_can_be_chosen_and_removed() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let mut history = clipboard::tests::history(&["one", "two", "three"]);
        history.handle(ClipboardEvent::Point(1));
        history.show(&ui.clipboard);
        let window = &ui.clipboard_window.window;
        let (width, height) = launcher::Layout::FULL.size;
        render(window, width, height);

        let clicked = |x, y| {
            click(window, x, y);
            events
                .try_iter()
                .filter(|event| !matches!(event, UiEvent::Clipboard(ClipboardEvent::Point(_))))
                .collect::<Vec<_>>()
        };
        let row = 96.0 + 46.0 + 20.0;
        assert_eq!(
            clicked(200.0, row),
            [UiEvent::Clipboard(ClipboardEvent::Copy(1))]
        );
        assert_eq!(
            clicked(width as f32 - 40.0, row),
            [UiEvent::Clipboard(ClipboardEvent::Remove(1))]
        );
        assert_eq!(
            clicked(width as f32 - 60.0, height as f32 - 24.0),
            [UiEvent::Clipboard(ClipboardEvent::Clear)]
        );
        Ok(())
    }

    #[test]
    fn radio_controls_send_requests() -> Result<(), Box<dyn Error>> {
        use media::{Request, tests::player};

        let ui = Ui::new()?;
        let (requests, received) = mpsc::channel();
        radio::connect(&ui.radio, &requests);
        let mut players = Players {
            list: vec![player("a", true), player("b", false)],
            selected: 0,
        };
        radio::show(&ui.radio, &players);
        let window = &ui.radio_window.window;
        let height = radio::height(&players);
        let clicked = |x, y| {
            render(window, radio::WIDTH, height);
            click(window, x, y);
            received.try_iter().collect::<Vec<_>>()
        };
        // Neither shuffling nor going back is possible in the test data.
        assert_eq!(clicked(58.0, 328.0), []);
        assert_eq!(clicked(136.0, 328.0), []);
        assert_eq!(clicked(230.0, 328.0), [Request::Toggle]);
        assert_eq!(clicked(324.0, 328.0), [Request::Next]);
        assert_eq!(clicked(402.0, 328.0), [Request::CycleRepeat]);
        assert_eq!(clicked(230.0, 274.0), [Request::Seek(0.5)]);
        // The second station.
        assert_eq!(clicked(230.0, 471.0), [Request::Select("b".into())]);

        assert_eq!(clicked(217.0, 366.0).last(), Some(&Request::SetVolume(50)));
        assert_eq!(clicked(23.0, 366.0), [Request::ToggleMute]);
        // Players without sound have no volume.
        players.list[0].stream = None;
        radio::show(&ui.radio, &players);
        assert_eq!(clicked(217.0, 366.0), []);
        assert_eq!(clicked(23.0, 366.0), []);

        // Live streams cannot be searched.
        players.list[0].length = None;
        players.list[0].can_seek = false;
        radio::show(&ui.radio, &players);
        assert_eq!(clicked(230.0, 274.0), []);
        assert_eq!(ui.radio.get_length(), "LIVE");
        Ok(())
    }

    #[test]
    fn media_controls_appear_while_there_is_room() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, requests) = mpsc::channel();
        media::connect(&bar.bar, &sender);
        tray_ui::show_items(&bar.bar, &tray_items(2), &[], 1);
        let window = &bar.window.window;
        render(window, 1920, BAR_HEIGHT);
        let without_media = right_start(&bar);

        media::show(
            &bar.bar,
            Some(&media::tests::media(&"Long title ".repeat(20))),
        );
        render(window, 1920, BAR_HEIGHT);
        let left = right_start(&bar);
        let clock_end = bar.bar.get_geometry().center.right;
        assert!(left < without_media && left >= clock_end + 8.0);
        // The buttons end 34 pixels before the first tray icon, which starts 6 pixels after
        // the previous edge. Going back is not possible in the test data.
        let buttons = without_media + 6.0 - 34.0 - 72.0;
        let (events, opened) = mpsc::channel();
        bar.connect(BAR, &events);
        click(window, right_start(&bar) + 30.0, 17.0);
        click(window, buttons - 20.0, 17.0);
        assert_eq!(
            opened.try_iter().collect::<Vec<_>>(),
            [const { UiEvent::ToggleOverlay(BAR, RADIO) }; 2]
        );
        for index in 0..3 {
            click(window, buttons + 12.0 + index as f32 * 24.0, 17.0);
        }
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            [media::Request::Toggle, media::Request::Next]
        );

        render(window, 1024, BAR_HEIGHT);
        let narrow = right_start(&bar);
        media::show(&bar.bar, None);
        render(window, 1024, BAR_HEIGHT);
        assert_eq!(right_start(&bar), narrow);
        render(window, 1920, BAR_HEIGHT);
        assert_eq!(right_start(&bar), without_media);
        Ok(())
    }

    #[test]
    fn notifications_can_be_opened_dismissed_and_cleared() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        let bar = ui.new_bar()?;
        bar.connect(BAR, &sender);
        let window = &bar.window.window;
        let clicked = |window: &MinimalSoftwareWindow, x, y| {
            click(window, x, y);
            events.try_iter().collect::<Vec<_>>()
        };
        render(window, 1600, BAR_HEIGHT);
        let bell = bar.bar.get_geometry().notifications.x;
        assert_eq!(
            clicked(window, bell + 2.0, 17.0),
            [UiEvent::ToggleOverlay(BAR, NOTIFICATIONS)]
        );
        assert_eq!(
            clicked(window, bell - 20.0, 17.0),
            [UiEvent::ToggleOverlay(BAR, APPS)]
        );
        assert_eq!(clicked(window, bell + 40.0, 17.0), []);
        // There is no room for the bell.
        render(window, 600, BAR_HEIGHT);
        assert_eq!(clicked(window, bell + 2.0, 17.0), []);

        let mut history = History::default();
        for id in 0..3 {
            history.apply(notifications::tests::shown(id, "Hello"), 1);
        }
        history.show(&ui.notifications, None);
        let (width, height) = NOTIFICATIONS_SIZE;
        let window = &ui.notifications_window.window;
        render(window, width, height);
        let right = width as f32 - 34.0;
        assert_eq!(
            clicked(window, right, 122.0),
            [UiEvent::DismissNotification(0)]
        );
        assert_eq!(clicked(window, right, 79.0), [UiEvent::ClearNotifications]);
        assert_eq!(clicked(window, right, 51.0), [UiEvent::ToggleDoNotDisturb]);

        history.clear();
        history.show(&ui.notifications, None);
        render(window, width, height);
        assert_eq!(clicked(window, right, 79.0), []);
        Ok(())
    }

    #[test]
    fn locked_windows_are_animated() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let state = hyprland::tests::state();
        let view = PreviewView::new(&state, "DP-5", 12).ok_or("no preview")?;
        let pictures = view.show(&ui.preview);
        let (width, height) = view.window_size();
        let window = &ui.preview_window.window;
        render(window, width, height);
        settle(window);

        pictures[0].tile.show_locked();
        let frame = || {
            std::thread::sleep(Duration::from_millis(50));
            update_timers_and_animations();
            render(window, width, height)
        };
        let (first, second) = (frame(), frame());
        // The locked window covers the left half, the other one stays as it is.
        let is_changed = |columns: std::ops::Range<usize>| {
            let rows = first
                .chunks(width as usize)
                .zip(second.chunks(width as usize));
            rows.flat_map(|(first, second)| {
                first[columns.clone()].iter().zip(&second[columns.clone()])
            })
            .any(|(first, second)| argb8888(*first) != argb8888(*second))
        };
        assert!(is_changed(0..240));
        assert!(!is_changed(250..width as usize));

        // Warns in red, also with other colors.
        let is_red = |pixel: &PremultipliedRgbaColor| pixel.red > 200 && pixel.green < 100;
        let scheme = Scheme {
            primary: "#00ff00".into(),
            tertiary: "#00ff00".into(),
            surface: "#101010".into(),
            text: "#ffffff".into(),
            muted_text: "#cccccc".into(),
        };
        ui.apply_look(&Look::from_scheme(&scheme).ok_or("the colors are valid")?);
        assert!(frame().iter().any(is_red));
        Ok(())
    }

    #[test]
    fn launcher_opens_next_to_the_pointer_and_stays_on_the_screen() {
        let size = launcher::Layout::AT_POINTER.size;
        let at = |x, y| match Placement::next_to((x, y), size, (1920.0, 1080.0)) {
            Placement::At(left, top) => (left, top),
            _ => (-1, -1),
        };
        assert_eq!(at(500.0, 300.0), (510, 310));
        // Below the bar, and not beyond the other edges.
        assert_eq!(at(0.0, 0.0), (10, 40));
        assert_eq!(at(1919.0, 1079.0), (1920 - 540 - 6, 1080 - 640 - 6));
        // A screen that is too small shows at least the beginning.
        assert!(matches!(
            Placement::next_to((90.0, 90.0), size, (100.0, 100.0)),
            Placement::At(6, 40)
        ));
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
        let (overlay, overlay_window) = overlay(&ui)?;
        let (width, height) = OVERLAY_SIZE;
        let alpha = |y: u32| {
            render(&overlay_window.window, width, height)[(y * width + width / 2) as usize].alpha
        };
        assert!(alpha(height - 10) > 200);
        overlay.set_reveal(0.5);
        assert!(alpha(height / 2 - 10) > 200);
        assert_eq!(alpha(height / 2 + 10), 0);
        overlay.set_reveal(0.0);
        assert_eq!(alpha(0), 0);
        Ok(())
    }

    #[test]
    fn overlays_can_have_the_cut_corner_on_either_side() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (overlay, overlay_window) = overlay(&ui)?;
        let (width, height) = OVERLAY_SIZE;
        for mirrored in [false, true] {
            overlay.set_mirrored(mirrored);
            let pixels = render(&overlay_window.window, width, height);
            let row = &pixels[((height - 5) * width) as usize..][..width as usize];
            let (left, right) = (row[5].alpha, row[width as usize - 6].alpha);
            assert_eq!(left == 0, !mirrored);
            assert_eq!(right == 0, mirrored);
        }
        Ok(())
    }

    #[test]
    fn hovering_fades_in_a_highlight() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        // On the line below the two meters.
        let red = || {
            let pixels = render(&bar.window.window, 1600, BAR_HEIGHT);
            pixels[32 * 1600 + 1284].red
        };
        let idle = red();
        let window = &bar.window.window;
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
        let bar = ui.new_bar()?;
        let window = &bar.window.window;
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
            // It may not have reached the next pixel yet.
            assert!((left..=right + 1).contains(&x), "x={x}: {left}..{right}");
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
        let bar = ui.new_bar()?;
        tray_ui::show_items(&bar.bar, &tray_items(2), &[], 1);
        let row = || {
            let start = BAR_HEIGHT as usize / 2 * 1600;
            render(&bar.window.window, 1600, BAR_HEIGHT)[start..start + 1600].to_vec()
        };
        let closed = row();
        // Sample the plate in the gap between the CPU and RAM meters.
        let system_gap = bar.bar.get_geometry().system.x.round() as usize + 76;
        // No outline along the screen edge: the plates look the same there as further down.
        let top = &render(&bar.window.window, 1600, BAR_HEIGHT)[..1600];
        for x in [720, system_gap, 1500] {
            assert_eq!(argb8888(top[x]), argb8888(closed[x]), "x={x}");
        }
        // The wallpaper shines through the plates.
        assert_eq!((closed[0].alpha, closed[1599].alpha), (178, 178));
        // The right group reaches the edge of the screen, so only the others end before it.
        let edges = closed
            .windows(2)
            .filter(|pair| pair[0].alpha > 0 && pair[1].alpha == 0)
            .count();
        assert_eq!(edges, 2);
        for x in [200, 1000] {
            assert_eq!(closed[x].alpha, 0, "gap at x={x}");
        }

        for (title, x) in [
            (CALENDAR, 720),
            (SYSTEM, system_gap),
            (CONTROL_CENTER, 1590),
        ] {
            bar.bar.set_open_overlay(title.into());
            row();
            settle(&bar.window.window);
            assert!(row()[x].red > closed[x].red + 50, "{title}");
        }
        bar.bar.set_plate_solidity(1.0);
        assert_eq!(row()[0].alpha, 255);
        Ok(())
    }

    /// The free space left and right of everything that `change` makes appear.
    fn margins(bar: &BarUi, width: usize, change: impl FnOnce(&TopBar)) -> (usize, usize) {
        let before = render(&bar.window.window, width as u32, BAR_HEIGHT);
        change(&bar.bar);
        let after = render(&bar.window.window, width as u32, BAR_HEIGHT);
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
    fn notification_count_moves_the_desktops_but_not_the_clock() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        bar.bar.set_weekday("WED".into());
        bar.bar.set_date("22 DEC".into());
        bar.bar
            .set_desktops(ModelRc::from([DesktopCell::default()].as_slice()));
        let positions = |count| {
            bar.bar.set_notification_count(count);
            render(&bar.window.window, 1600, BAR_HEIGHT);
            let (x, width) = {
                let center = bar.bar.get_geometry().center;
                (center.left, center.right - center.left)
            };
            // Symmetric around the middle of the screen.
            assert_eq!(x + width / 2.0, 800.0);
            (bar.bar.get_desktops_x(), x)
        };
        let ((none, clock), (one, clock_with_one), (two, clock_with_two)) =
            (positions(0), positions(3), positions(12));
        assert!(none < one && one < two, "{none} {one} {two}");
        assert!(clock == clock_with_one && clock == clock_with_two);
        Ok(())
    }

    #[test]
    fn time_is_in_the_exact_middle_of_the_screen() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        for (width, weekday) in [(1600, "WED"), (1600, "FRI"), (700, "MON")] {
            bar.bar.set_clock(crate::status::glyphs("  :  :  "));
            bar.bar.set_weekday(weekday.into());
            bar.bar.set_date("22 DEC".into());
            let (left, right) = margins(&bar, width, |bar| {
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
        let bar = ui.new_bar()?;
        let (sender, events) = mpsc::channel();
        bar.connect(BAR, &sender);
        let (sender, requests) = mpsc::channel();
        let anchor = Rc::new(Cell::new(0.0));
        tray_ui::connect(&bar.bar, &sender, {
            let anchor = anchor.clone();
            move |middle| anchor.set(middle)
        });
        render(&bar.window.window, 1600, BAR_HEIGHT);
        let without_tray = right_start(&bar);

        tray_ui::show_items(&bar.bar, &tray_items(2), &[], 1);
        render(&bar.window.window, 1600, BAR_HEIGHT);
        let left = right_start(&bar);
        assert_eq!(left, without_tray - 25.0 - 2.0 * 26.0);

        // The middle of the second icon.
        let (x, y) = (left + 6.0 + 26.0 + 13.0, 17.0);
        for button in [
            PointerEventButton::Left,
            PointerEventButton::Right,
            PointerEventButton::Middle,
        ] {
            click_with(&bar.window.window, x, y, button);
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

        tray_ui::show_items(&bar.bar, &tray_items(100), &[], 1);
        render(&bar.window.window, 1600, BAR_HEIGHT);
        let clock_right = bar.bar.get_geometry().center.right;
        assert!(right_start(&bar) >= clock_right);
        Ok(())
    }

    #[test]
    fn menu_rows_can_be_selected_unless_disabled() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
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
        // The eye.
        click(&ui.menu_window.window, MENU_WIDTH as f32 - 20.0, 15.0);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::ToggleTrayIcon]
        );
        Ok(())
    }

    #[test]
    fn bars_share_readings_but_not_their_overlays() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bars = [ui.new_bar()?, ui.new_bar()?];
        let (sender, events) = mpsc::channel();
        let mut status = Status::default();
        status.read();
        for (id, bar) in (0..).map(BarId).zip(&bars) {
            bar.connect(id, &sender);
            status.show(&bar.bar);
            render(&bar.window.window, 1600, BAR_HEIGHT);
        }
        let [first, second] = &bars;
        assert_ne!(first.bar.get_memory_reading(), "");
        assert_eq!(
            first.bar.get_memory_reading(),
            second.bar.get_memory_reading()
        );

        // Each bar reports clicks as its own.
        click(&second.window.window, 800.0, 17.0);
        click(&first.window.window, 800.0, 17.0);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [BarId(1), BarId(0)].map(|id| UiEvent::ToggleOverlay(id, CALENDAR))
        );
        Ok(())
    }

    #[test]
    fn active_desktop_is_cyan() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let cells = [1, 2].map(|number| DesktopCell {
            number,
            active: number == 1,
            ..DesktopCell::default()
        });
        bar.bar.set_desktops(ModelRc::from(cells.as_slice()));
        let window = &bar.window.window;
        render(window, 1600, BAR_HEIGHT);
        settle(window);
        let pixels = render(window, 1600, BAR_HEIGHT);
        // Slanted cells reach further left at the bottom.
        let left = bar.bar.get_desktops_x() as usize + 8;
        let is_cyan = |x: usize, y: usize| {
            let pixel = pixels[y * 1600 + x];
            pixel.blue > pixel.red.saturating_add(20)
        };
        // The line and the background above it.
        assert!(is_cyan(left, 32) && is_cyan(left, 28));
        // The line stands out from the background, which leaves the number readable.
        let brightness = |y: usize| pixels[y * 1600 + left].green;
        assert!(brightness(32) > 2 * brightness(28));
        assert!(!is_cyan(left + 26, 32) && !is_cyan(left + 26, 28));
        Ok(())
    }

    #[test]
    fn hovering_desktops_is_reported() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, events) = mpsc::channel();
        bar.connect(BAR, &sender);
        let cells = [1, 2, 3].map(|number| DesktopCell {
            number,
            workspace: 10 + number,
            ..DesktopCell::default()
        });
        bar.bar.set_desktops(ModelRc::from(cells.as_slice()));
        let window = &bar.window.window;
        render(window, 1600, BAR_HEIGHT);
        update_timers_and_animations();
        let first = bar.bar.get_desktops_x() + 23.0;
        let reported = |x| {
            let position = LogicalPosition::new(x, 17.0);
            window.dispatch_event(WindowEvent::PointerMoved { position });
            update_timers_and_animations();
            events.try_iter().collect::<Vec<_>>()
        };
        assert_eq!(reported(first), [UiEvent::EnterDesktop(BAR, 11, first)]);
        // Both arrive, in either order.
        let events = reported(first + 26.0);
        assert_eq!(events.len(), 2);
        assert!(events.contains(&UiEvent::LeaveDesktop(BAR, 11)));
        assert!(events.contains(&UiEvent::EnterDesktop(BAR, 12, first + 26.0)));
        assert_eq!(reported(600.0), [UiEvent::LeaveDesktop(BAR, 12)]);
        Ok(())
    }

    #[test]
    fn focused_window_slides_in_and_out() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let window = &bar.window.window;
        // Where the left plate ends.
        let end = || {
            update_timers_and_animations();
            let pixels = render(window, 1600, BAR_HEIGHT);
            let row = &pixels[17 * 1600..18 * 1600];
            row.iter()
                .position(|pixel| pixel.alpha == 0)
                .unwrap_or(row.len())
        };
        let cells = [1, 2, 3, 4, 5].map(|number| DesktopCell {
            number,
            ..DesktopCell::default()
        });
        bar.bar.set_desktops(ModelRc::from(cells.as_slice()));
        bar.bar.set_focused_window("A window title".into());
        end();
        settle(window);
        let closed = end();

        bar.bar.set_window_focused(true);
        let first = end();
        settle(window);
        let open = end();
        assert!(open > closed + 100, "{closed} {open}");
        // Starts from the closed plate instead of jumping.
        assert!(first < (closed + open) / 2, "{closed} {first} {open}");

        bar.bar.set_window_focused(false);
        let first = end();
        assert!(first > (closed + open) / 2, "{closed} {first} {open}");
        settle(window);
        assert_eq!(end(), closed);
        Ok(())
    }

    #[test]
    fn another_application_waits_until_the_previous_one_is_gone() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = &ui.new_bar()?.bar;
        let mut focus = FocusView::default();
        let window = |name, class| {
            Some(WindowInfo {
                name,
                class,
                icon: None,
            })
        };
        let wait = || {
            std::thread::sleep(Duration::from_millis(150));
            update_timers_and_animations();
        };
        focus.show(bar, window("one", "editor"), 1);
        assert_eq!(bar.get_focused_window(), "one");
        // The same application only changed its title.
        focus.show(bar, window("two", "editor"), 1);
        assert_eq!(bar.get_focused_window(), "two");
        assert!(!bar.get_window_switching());

        focus.show(bar, window("three", "browser"), 1);
        focus.show(bar, window("four", "browser"), 1);
        assert_eq!(bar.get_focused_window(), "two");
        assert!(bar.get_window_switching());
        wait();
        assert_eq!(bar.get_focused_window(), "four");
        assert!(!bar.get_window_switching());

        // Losing the focus meanwhile cancels the change.
        focus.show(bar, window("five", "editor"), 1);
        focus.show(bar, None, 1);
        wait();
        assert_eq!(bar.get_focused_window(), "four");
        assert!(!bar.get_window_focused() && !bar.get_window_switching());
        focus.show(bar, window("six", "editor"), 1);
        assert_eq!(bar.get_focused_window(), "six");
        Ok(())
    }

    #[test]
    fn desktops_can_be_selected_and_never_reach_the_clock() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let selected = Rc::new(RefCell::new(Vec::new()));
        bar.bar.on_select_desktop({
            let selected = selected.clone();
            move |workspace| selected.borrow_mut().push(workspace)
        });
        let cells = |count| -> Vec<DesktopCell> {
            (1..=count)
                .map(|number| DesktopCell {
                    number,
                    workspace: 10 + number,
                    active: number == 1,
                    occupied: false,
                })
                .collect()
        };
        for (count, width) in [(5, 700), (5, 900), (5, 1024), (10, 1600), (10, 700)] {
            bar.bar.set_notification_count(50);
            bar.bar.set_weekday("WED".into());
            bar.bar.set_date("22 DEC".into());
            bar.bar.set_desktops(ModelRc::from(cells(count).as_slice()));
            bar.bar
                .set_focused_icon(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(
                    18, 18,
                )));
            bar.bar
                .set_focused_window("A window title ".repeat(30).into());
            bar.bar.set_window_focused(true);
            render(&bar.window.window, width, BAR_HEIGHT);
            settle(&bar.window.window);
            let pixels = render(&bar.window.window, width, BAR_HEIGHT);
            let left = bar.bar.get_desktops_x();
            let shown = bar.bar.get_geometry().desktops.count;
            assert!(shown >= 5, "width={width}: {shown}");
            for index in 0..shown {
                let x = left + 23.0 + index as f32 * 26.0;
                click(&bar.window.window, x, 17.0);
            }
            assert_eq!(
                selected.take(),
                (11..=10 + shown).collect::<Vec<_>>(),
                "width={width}"
            );
            // The gap in front of the clock stays free.
            let clock = bar.bar.get_geometry().center.left as usize;
            let row = BAR_HEIGHT as usize / 2 * width as usize;
            for x in clock - 8..clock - 2 {
                assert_eq!(pixels[row + x].alpha, 0, "width={width}, x={x}");
            }
        }

        bar.bar.set_desktops(ModelRc::default());
        render(&bar.window.window, 1600, BAR_HEIGHT);
        assert!(!bar.bar.get_geometry().desktops.shown);
        Ok(())
    }

    #[test]
    fn hidden_tray_icons_are_only_in_the_window() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, events) = mpsc::channel();
        ui.connect(&sender);
        bar.connect(BAR, &sender);
        let items = tray_items(3);
        let hidden = tray_ui::toggle(&[], "app1");
        tray_ui::show_items(&bar.bar, &items, &hidden, 1);
        assert_eq!(bar.bar.get_tray().row_count(), 2);
        render(&bar.window.window, 1600, BAR_HEIGHT);
        // The arrow comes after both icons.
        let arrow = right_start(&bar) + 6.0 + 2.5 * 26.0;
        click(&bar.window.window, arrow, 17.0);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [UiEvent::ToggleOverlay(BAR, TRAY)]
        );
        // Without hidden icons, there is no arrow.
        tray_ui::show_items(&bar.bar, &items, &[], 1);
        assert!(!bar.bar.get_has_tray_arrow() && bar.bar.get_tray_icons() == 3);
        // It stays when all of them are hidden.
        let all: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
        tray_ui::show_items(&bar.bar, &items, &all, 1);
        assert_eq!(bar.bar.get_geometry().tray.count, 1);
        tray_ui::show_items(&bar.bar, &[], &all, 1);
        assert!(!bar.bar.get_geometry().tray.shown);

        // Also contains what does not fit into the bar.
        let outside = tray_ui::outside_bar(&items, &hidden, 1);
        let ids: Vec<&str> = outside.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["app1", "app2"]);
        tray_ui::show_window(&ui.tray, &outside, 1);
        let window = &ui.tray_window.window;
        let (width, height) = tray_ui::window_size(outside.len());
        render(window, width, height);
        let (x, y) = (6.0 + 1.5 * 36.0, 54.0);
        click_with(window, x, y, PointerEventButton::Left);
        click_with(window, x, y, PointerEventButton::Right);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                UiEvent::ClickTrayItem(1, TrayClick::Activate),
                UiEvent::ClickTrayItem(1, TrayClick::OpenMenu),
            ]
        );
        assert_eq!(tray_ui::toggle(&hidden, "app1"), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn only_the_sections_react_to_the_pointer() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (actions, performed) = mpsc::channel();
        controls::connect(&bar.bar, actions);
        let (sender, events) = mpsc::channel();
        bar.connect(BAR, &sender);
        render(&bar.window.window, 1600, BAR_HEIGHT);

        for x in [300.0, 1000.0] {
            click(&bar.window.window, x, 17.0);
        }
        assert_eq!(events.try_iter().count(), 0);
        for x in [20.0, 800.0, 1300.0, 1420.0, 1580.0] {
            click(&bar.window.window, x, 17.0);
        }
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [APPS, CALENDAR, SYSTEM, CONTROL_CENTER, CONTROL_CENTER]
                .map(|title| UiEvent::ToggleOverlay(BAR, title))
        );

        // Scrolling only changes the volume over the audio indicator.
        for x in [1420.0, 1580.0] {
            bar.window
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
        let bar = ui.new_bar()?;
        for wired in [Some(true), Some(false), None] {
            for (wifi, reading, active) in [
                (None, "—", false),
                (Some(Wifi::Off), "", false),
                (Some(Wifi::Disconnected), "", false),
                (Some(Wifi::Connected { signal: Some(72) }), "72%", true),
            ] {
                let snapshot = Snapshot {
                    wired,
                    vpn: wired == Some(true),
                    wifi,
                    ..Snapshot::default()
                };
                controls::show(&bar.bar, &snapshot);
                let is_up = wired == Some(true);
                assert_eq!((bar.bar.get_wired(), bar.bar.get_vpn()), (is_up, is_up));
                assert_eq!(bar.bar.get_has_ethernet(), wired.is_some());
                assert_eq!(bar.bar.get_wifi_reading(), reading);
                assert_eq!(bar.bar.get_wifi_active(), active);
            }
        }
        Ok(())
    }

    #[test]
    fn clickable_areas_ask_for_the_hand_cursor() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let (_overlay, overlay_window) = overlay(&ui)?;
        let bar = ui.new_bar()?;
        tray_ui::show_items(&bar.bar, &tray_items(1), &[], 1);
        render(&bar.window.window, 1600, BAR_HEIGHT);
        let tray_x = right_start(&bar) + 19.0;
        let over_clickable = |ui: &UiWindow, x, y| {
            ui.over_clickable.set(false);
            let position = LogicalPosition::new(x, y);
            ui.window
                .dispatch_event(WindowEvent::PointerMoved { position });
            ui.over_clickable.get()
        };
        for x in [20.0, 800.0, tray_x, 1300.0, 1420.0, 1580.0] {
            assert!(over_clickable(&bar.window, x, 17.0), "x={x}");
            // Moving on within the same area must not lose the cursor.
            assert!(over_clickable(&bar.window, x + 1.0, 17.0), "x={x}");
        }
        for x in [300.0, 1000.0] {
            assert!(!over_clickable(&bar.window, x, 17.0), "x={x}");
        }
        render(&overlay_window.window, OVERLAY_SIZE.0, OVERLAY_SIZE.1);
        assert!(!over_clickable(&overlay_window, 50.0, 10.0));
        Ok(())
    }

    #[test]
    fn symbols_are_crossed_out_and_the_volume_fits() -> Result<(), Box<dyn Error>> {
        use crate::system::{Audio, Bluetooth};

        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let show = |wifi, bluetooth, percent| {
            let snapshot = Snapshot {
                wifi: Some(wifi),
                bluetooth: Some(bluetooth),
                output: Some(Audio {
                    percent,
                    muted: false,
                }),
                ..Snapshot::default()
            };
            controls::show(&bar.bar, &snapshot);
            render(&bar.window.window, 1600, BAR_HEIGHT);
            let is_off = (bar.bar.get_wifi_off(), bar.bar.get_bluetooth_off());
            (is_off, bar.bar.get_geometry().status.width)
        };
        let on = || Bluetooth::On { connections: 0 };
        let (is_off, width) = show(Wifi::Off, Bluetooth::Off, 100);
        assert_eq!(is_off, (true, true));
        assert_eq!(bar.bar.get_bluetooth_reading(), "");
        // Neither turning them on nor another volume moves anything.
        assert_eq!(show(Wifi::Disconnected, on(), 5), ((false, false), width));
        assert_eq!(bar.bar.get_bluetooth_reading(), "");
        let (_, connected) = show(Wifi::Disconnected, Bluetooth::On { connections: 2 }, 5);
        assert_eq!(bar.bar.get_bluetooth_reading(), "2");
        assert!(connected > width);

        // The symbol for staying awake only takes room while it is shown.
        bar.bar.set_awake(true);
        assert_eq!(show(Wifi::Off, Bluetooth::Off, 100).1, width + 22.0);
        bar.bar.set_awake(false);
        assert_eq!(show(Wifi::Off, Bluetooth::Off, 100).1, width);

        // The one for Ethernet needs a port.
        let snapshot = |wired| Snapshot {
            wired,
            ..Snapshot::default()
        };
        let width = |wired| {
            controls::show(&bar.bar, &snapshot(wired));
            render(&bar.window.window, 1600, BAR_HEIGHT);
            bar.bar.get_geometry().status.width
        };
        assert_eq!(width(Some(false)), width(None) + 22.0);
        assert_eq!(width(Some(true)), width(Some(false)));
        Ok(())
    }

    #[test]
    fn kde_connect_looks_like_the_other_meters() -> Result<(), Box<dyn Error>> {
        use crate::battery::{State, tests::battery};

        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let mut settings = config::Bar::default().completed();
        settings.toggle(Element::KdeConnect, None);
        bar.arrangement.set(&bar.bar, BarLayout::new(&settings, ""));
        bar.bar.set_kde_connect_available(true);
        kde_connect::Status::Devices(vec![kde_connect::tests::phone()]).show_on_bar(&bar.bar);
        for (state, charging) in [(State::Charging, true), (State::Discharging, false)] {
            let snapshot = Snapshot {
                batteries: vec![battery("BAT0", state, 42, 100, 0)],
                ..Snapshot::default()
            };
            controls::show(&bar.bar, &snapshot);
            bar.bar.set_kde_connect_charging(charging);
            let pixels = render(&bar.window.window, 1920, BAR_HEIGHT);
            let geometry = bar.bar.get_geometry();
            assert_eq!(
                bar.bar.get_battery_reading(),
                bar.bar.get_kde_connect_reading()
            );
            // Everything after the label, which is a symbol here.
            let meter = |x: f32| -> Vec<_> {
                let start = x as usize + 25;
                pixels
                    .chunks(1920)
                    .take(30)
                    .flat_map(|row| row[start..start + 45].iter().copied().map(argb8888))
                    .collect()
            };
            let battery_x = geometry.system.x + bar.bar.get_battery_slot() as f32 * 88.0;
            assert!(
                meter(battery_x) == meter(geometry.kde_connect.x),
                "charging={charging}"
            );
        }
        // Without a battery only the symbol is left.
        kde_connect::Status::Devices(Vec::new()).show_on_bar(&bar.bar);
        render(&bar.window.window, 1920, BAR_HEIGHT);
        assert_eq!(bar.bar.get_geometry().kde_connect.width, 18.0);
        Ok(())
    }

    #[test]
    fn kde_connect_displays_the_phone_and_opens_its_popup() -> Result<(), Box<dyn Error>> {
        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let (sender, events) = mpsc::channel();
        let id = BarId(1);
        bar.connect(id, &sender);
        let mut settings = config::Bar::default().completed();
        settings.toggle(Element::KdeConnect, None);
        bar.arrangement.set(&bar.bar, BarLayout::new(&settings, ""));
        bar.bar.set_kde_connect_available(true);
        let status = kde_connect::Status::Devices(vec![
            kde_connect::tests::phone(),
            kde_connect::tests::nearby(),
        ]);
        status.show_on_bar(&bar.bar);
        render(&bar.window.window, 1920, BAR_HEIGHT);
        let section = bar.bar.get_geometry().kde_connect;
        assert!(section.shown);
        assert_eq!(bar.bar.get_kde_connect_reading(), "42%");
        assert!(bar.bar.get_kde_connect_charging());
        click(&bar.window.window, section.x + 8.0, 17.0);
        assert_eq!(events.try_recv()?, UiEvent::ToggleOverlay(id, KDE_CONNECT));

        status.show(&ui.kde_connect);
        let device = ui.kde_connect.get_devices().row_data(0).unwrap();
        assert_eq!(device.name, "Phone");
        assert_eq!(device.charge, 42);
        assert!(device.connected && device.charging);
        let (width, height) = kde_connect::SIZE;
        render(&ui.kde_connect_window.window, width, height);
        assert_eq!(device.signal, 2);
        assert_eq!(device.network, "LTE");
        assert_eq!(device.notifications, 2);
        assert_eq!(ui.kde_connect.get_devices().row_count(), 1);
        assert_eq!(ui.kde_connect.get_candidates().row_count(), 1);
        assert_eq!(bar.bar.get_kde_connect_charge(), 42);
        let (actions, requests) = mpsc::channel();
        let (shares, recipients) = mpsc::channel();
        kde_connect::connect(&ui.kde_connect, &actions, move |id| {
            shares.send(id).unwrap();
        });
        let popup = &ui.kde_connect_window.window;
        let finish_request = |kind, id| {
            assert!(ui.kde_connect.get_request_active());
            assert_eq!(ui.kde_connect.get_active_action(), kind);
            assert_eq!(ui.kde_connect.get_active_device(), id);
            popup.dispatch_event(WindowEvent::PointerExited);
            ui.kde_connect.set_request_complete(true);
            render(popup, width, height);
            settle(popup);
            assert!(!ui.kde_connect.get_request_active());
        };
        for (x, kind) in [
            (49.0, crate::KdeAction::Ring),
            (97.0, crate::KdeAction::Ping),
            (145.0, crate::KdeAction::Clipboard),
            (193.0, crate::KdeAction::Browse),
        ] {
            click(popup, x, 298.0);
            finish_request(kind, "phone_id");
        }
        let position = LogicalPosition::new(241.0, 298.0);
        popup.dispatch_event(WindowEvent::PointerMoved { position });
        render(popup, width, height);
        settle(popup);
        // The label extends beyond the entire compact icon row and stays clickable.
        click(popup, 294.0, 298.0);
        assert_eq!(recipients.try_recv()?, "phone_id");
        finish_request(crate::KdeAction::Share, "phone_id");
        click(popup, 483.0, 48.0);
        click(popup, 483.0, 48.0);
        finish_request(crate::KdeAction::Refresh, "");
        click(popup, 402.0, 48.0);
        assert!(ui.kde_connect.get_adding());
        finish_request(crate::KdeAction::Discover, "");
        click(popup, 58.0, 138.0);
        assert_eq!(ui.kde_connect.get_active_action(), crate::KdeAction::Pair);
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            [
                Action::KdeConnect(kde_connect::Command::Device(
                    "phone_id".into(),
                    kde_connect::DeviceAction::Ring
                )),
                Action::KdeConnect(kde_connect::Command::Device(
                    "phone_id".into(),
                    kde_connect::DeviceAction::Ping
                )),
                Action::KdeConnect(kde_connect::Command::Device(
                    "phone_id".into(),
                    kde_connect::DeviceAction::Clipboard
                )),
                Action::KdeConnect(kde_connect::Command::Device(
                    "phone_id".into(),
                    kde_connect::DeviceAction::Browse
                )),
                Action::KdeConnect(kde_connect::Command::Refresh),
                Action::KdeConnect(kde_connect::Command::Refresh),
                Action::KdeConnect(kde_connect::Command::Device(
                    "nearby_id".into(),
                    kde_connect::DeviceAction::Pair
                )),
            ]
        );
        kde_connect::Status::Devices(vec![]).show_on_bar(&bar.bar);
        assert_eq!(bar.bar.get_kde_connect_reading(), "");
        assert!(!bar.bar.get_kde_connect_connected());
        Ok(())
    }

    #[test]
    fn battery_is_rightmost_even_in_narrow_bars() -> Result<(), Box<dyn Error>> {
        use crate::battery::{State, tests::battery};
        use crate::gpu::{Reading, Usage};

        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let left_edge = |batteries, width| {
            let snapshot = Snapshot {
                batteries,
                gpus: vec![Reading {
                    usage: Usage::Percent(35),
                    power: None,
                }],
                ..Snapshot::default()
            };
            controls::show(&bar.bar, &snapshot);
            render(&bar.window.window, width, BAR_HEIGHT);
            right_start(&bar)
        };
        let two = || {
            vec![
                battery("BAT0", State::Idle, 24, 24, 0),
                battery("BAT1", State::Discharging, 0, 96, 12),
            ]
        };
        let none = left_edge(Vec::new(), 3840);
        // Both share a meter.
        assert_eq!(none - left_edge(two(), 3840), 88.0);
        assert_eq!(bar.bar.get_battery_reading(), "20%");
        assert!(bar.bar.get_battery_low());
        // The others make room for it.
        assert_eq!(bar.bar.get_battery_slot(), 3);
        for width in [1366, 1050] {
            left_edge(two(), width);
            let count = bar.bar.get_geometry().system.count;
            assert!(count > 0, "{width}");
            assert_eq!(bar.bar.get_battery_slot(), count - 1, "{width}");
        }
        left_edge(Vec::new(), 3840);
        assert_eq!(bar.bar.get_battery_slot(), -1);
        Ok(())
    }

    #[test]
    fn every_graphics_card_gets_a_meter_while_there_is_room() -> Result<(), Box<dyn Error>> {
        use crate::gpu::{Reading, Usage};

        let ui = Ui::new()?;
        let bar = ui.new_bar()?;
        let left_edge = |gpus: Vec<Usage>, width: u32| {
            let snapshot = Snapshot {
                gpus: gpus
                    .into_iter()
                    .map(|usage| Reading { usage, power: None })
                    .collect(),
                ..Snapshot::default()
            };
            controls::show(&bar.bar, &snapshot);
            render(&bar.window.window, width, BAR_HEIGHT);
            right_start(&bar)
        };
        let none = left_edge(Vec::new(), 3840);
        let two = left_edge(vec![Usage::Percent(11), Usage::Asleep], 3840);
        assert_eq!(none - two, 2.0 * 88.0);
        let many = left_edge(vec![Usage::Unknown; 8], 1600);
        assert!(many >= bar.bar.get_geometry().center.right);
        Ok(())
    }
}
