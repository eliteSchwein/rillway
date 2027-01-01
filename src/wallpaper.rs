//! Shows a wallpaper on every monitor. Runs on its own thread with its own connection, so that
//! loading large images never blocks the bar.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    io,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    thread,
    time::{Duration, Instant},
};

use calloop::{
    EventLoop,
    channel::{self, Event as ChannelEvent, Sender},
};
use calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
};
use wayland_client::{
    Connection, QueueHandle, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_output, wl_surface},
};

use crate::{
    config::{self, Transition},
    wallpaper_gl::{Picture, Renderer, Target, Texture},
};

/// Which image to show where.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Wallpapers {
    /// `None` leaves the background to other programs.
    image: Option<PathBuf>,
    monitors: BTreeMap<String, PathBuf>,
    dashboards: Vec<String>,
    /// `None` changes them at once.
    transition: Option<Duration>,
}

impl Wallpapers {
    pub(crate) fn new(settings: &config::Wallpaper) -> Self {
        let read = |path: &String| (!path.is_empty()).then(|| config::expand(path));
        Self {
            image: read(&settings.image),
            monitors: settings
                .monitors
                .iter()
                .filter_map(|(monitor, path)| Some((monitor.clone(), read(path)?)))
                .collect(),
            dashboards: Vec::new(),
            transition: match settings.transition {
                Transition::Glitch => Some(Duration::from_millis(settings.duration.into())),
                Transition::None => None,
            }
            .filter(|duration| !duration.is_zero()),
        }
    }

    pub(crate) fn excluding_dashboards(mut self, monitors: &[String]) -> Self {
        self.dashboards = monitors.to_vec();
        self
    }

    pub(crate) fn background_for(&self, monitor: &str) -> Option<&Path> {
        if self.dashboards.iter().any(|name| name == monitor) {
            return None;
        }
        self.image_for(monitor)
    }

    /// The one that decides about the colors.
    pub(crate) fn main_image(&self) -> Option<&Path> {
        self.image
            .as_ref()
            .or_else(|| self.monitors.values().next())
            .map(PathBuf::as_path)
    }

    pub(crate) fn image_for(&self, monitor: &str) -> Option<&Path> {
        self.monitors
            .get(monitor)
            .or(self.image.as_ref())
            .map(PathBuf::as_path)
    }
}

/// Shows the wallpapers that are sent. Problems, such as a missing graphics driver, are only
/// printed, because the bar works without wallpapers.
pub(crate) fn start() -> io::Result<Sender<Wallpapers>> {
    let (sender, receiver) = channel::channel();
    thread::Builder::new()
        .name("wallpaper".into())
        .spawn(move || {
            if let Err(error) = run(receiver) {
                eprintln!("rillway: wallpapers are unavailable: {error}");
            }
        })?;
    Ok(sender)
}

fn run(wallpapers: channel::Channel<Wallpapers>) -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<Engine> = EventLoop::try_new()?;
    let mut engine = Engine {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        layer_shell: LayerShell::bind(&globals, &qh)?,
        viewporter: globals.bind(&qh, 1..=1, ())?,
        qh,
        wallpapers: Wallpapers::default(),
        known_outputs: Vec::new(),
        screens: Vec::new(),
        textures: HashMap::new(),
        renderer: None,
        connection: connection.clone(),
        is_finished: false,
    };
    event_loop
        .handle()
        .insert_source(wallpapers, |event, _, engine: &mut Engine| match event {
            ChannelEvent::Msg(wallpapers) => {
                engine.wallpapers = wallpapers;
                engine.update();
            }
            ChannelEvent::Closed => engine.is_finished = true,
        })
        .map_err(|error| error.error)?;
    WaylandSource::new(connection, queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;
    while !engine.is_finished {
        event_loop.dispatch(None, &mut engine)?;
        engine.draw()?;
    }
    Ok(())
}

struct Engine {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    viewporter: WpViewporter,
    qh: QueueHandle<Self>,
    wallpapers: Wallpapers,
    known_outputs: Vec<wl_output::WlOutput>,
    /// Only those with a wallpaper.
    screens: Vec<Screen>,
    /// Shared by all monitors that show the same image.
    textures: HashMap<PathBuf, Weak<Texture>>,
    /// Created for the first wallpaper.
    renderer: Option<Renderer>,
    /// Has to outlive the renderer.
    connection: Connection,
    is_finished: bool,
}

struct Screen {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    viewport: WpViewport,
    /// Known once the compositor has sent the size.
    target: Option<Target>,
    path: PathBuf,
    image: Rc<Texture>,
    /// The previous image and when the transition began.
    transition: Option<(Rc<Texture>, Option<Instant>)>,
    duration: Duration,
    needs_frame: bool,
    frame_pending: bool,
}

impl Engine {
    /// Makes every monitor show what it is supposed to.
    fn update(&mut self) {
        for output in self.known_outputs.clone() {
            let name = self
                .outputs
                .info(&output)
                .and_then(|info| info.name)
                .unwrap_or_default();
            let path = self.wallpapers.background_for(&name).map(Path::to_path_buf);
            if let Err(error) = self.update_output(&output, path.as_deref()) {
                let path = path.unwrap_or_default();
                eprintln!("rillway: could not show {}: {error}", path.display());
            }
        }
        self.textures
            .retain(|_, texture| texture.strong_count() > 0);
    }

    fn update_output(
        &mut self,
        output: &wl_output::WlOutput,
        path: Option<&Path>,
    ) -> Result<(), Box<dyn Error>> {
        let current = self
            .screens
            .iter()
            .position(|screen| screen.output == *output);
        let Some(path) = path else {
            if let Some(index) = current {
                self.remove_screen(index);
            }
            return Ok(());
        };
        if current.is_some_and(|index| self.screens[index].path == path) {
            return Ok(());
        }
        // The previous wallpaper stays if this fails.
        let image = self.load(path)?;
        let Some(index) = current else {
            let screen = self.create_screen(output.clone(), path.into(), image);
            self.screens.push(screen);
            return Ok(());
        };
        let screen = &mut self.screens[index];
        let old = std::mem::replace(&mut screen.image, image);
        screen.path = path.into();
        screen.transition = None;
        if let Some(duration) = self.wallpapers.transition {
            screen.duration = duration;
            screen.transition = Some((old, None));
        }
        screen.needs_frame = true;
        Ok(())
    }

    fn load(&mut self, path: &Path) -> Result<Rc<Texture>, Box<dyn Error>> {
        if let Some(texture) = self.textures.get(path).and_then(Weak::upgrade) {
            return Ok(texture);
        }
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            renderer => renderer.insert(Renderer::new(&self.connection)?),
        };
        let texture = Rc::new(renderer.load(path)?);
        self.textures.insert(path.into(), Rc::downgrade(&texture));
        Ok(texture)
    }

    fn create_screen(
        &self,
        output: wl_output::WlOutput,
        path: PathBuf,
        image: Rc<Texture>,
    ) -> Screen {
        let surface = self.compositor.create_surface(&self.qh);
        let viewport = self.viewporter.get_viewport(&surface, &self.qh, ());
        // Leaves clicks to whatever else is in the background.
        match Region::new(&self.compositor) {
            Ok(empty) => surface.set_input_region(Some(empty.wl_region())),
            Err(error) => eprintln!("rillway: the wallpaper catches clicks: {error}"),
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Background,
            Some("rillway-wallpaper"),
            Some(&output),
        );
        layer.set_anchor(Anchor::all());
        // Also covers the area behind the bar.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Screen {
            output,
            layer,
            viewport,
            target: None,
            path,
            image,
            transition: None,
            duration: Duration::ZERO,
            needs_frame: true,
            frame_pending: false,
        }
    }

    fn remove_screen(&mut self, index: usize) {
        let mut screen = self.screens.remove(index);
        if let (Some(target), Some(renderer)) = (screen.target.take(), &self.renderer) {
            renderer.destroy_target(target);
        }
        screen.viewport.destroy();
    }

    /// Resizes the surface to the pixels of the monitor, whatever its scale is.
    fn resize(&mut self, index: usize, logical: (u32, u32)) -> Result<(), Box<dyn Error>> {
        let (Some(renderer), screen) = (&self.renderer, &mut self.screens[index]) else {
            return Ok(());
        };
        let pixels = self.outputs.info(&screen.output).and_then(|info| {
            let mode = info.modes.iter().find(|mode| mode.current)?;
            Some(pixel_size(logical, mode.dimensions))
        });
        let logical = (logical.0 as i32, logical.1 as i32);
        let pixels = pixels.unwrap_or(logical);
        screen.viewport.set_destination(logical.0, logical.1);
        match &mut screen.target {
            Some(target) => renderer.resize(target, pixels),
            target => {
                *target = Some(renderer.create_target(screen.layer.wl_surface(), pixels)?);
            }
        }
        screen.needs_frame = true;
        Ok(())
    }

    fn draw(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(renderer) = &self.renderer else {
            return Ok(());
        };
        let now = Instant::now();
        for screen in &mut self.screens {
            let Some(target) = &screen.target else {
                continue;
            };
            if !screen.needs_frame || screen.frame_pending {
                continue;
            }
            // Begins with the first frame, so that loading other images does not shorten it.
            let progress = screen.transition.as_mut().map_or(1.0, |(_, start)| {
                let start = *start.get_or_insert(now);
                ease(now.duration_since(start).as_secs_f32() / screen.duration.as_secs_f32())
            });
            let is_moving = progress < 1.0;
            if is_moving {
                let surface = screen.layer.wl_surface();
                surface.frame(&self.qh, FrameCallbackData(surface.clone()));
                screen.frame_pending = true;
            }
            let picture = Picture {
                old: screen.transition.as_ref().map(|(old, _)| old.as_ref()),
                new: &screen.image,
                progress,
            };
            renderer.draw(target, &picture)?;
            screen.needs_frame = is_moving;
            // Frees the memory of the previous image.
            if !is_moving && screen.transition.take().is_some() {
                renderer.free_textures();
            }
        }
        Ok(())
    }
}

/// Slow at both ends.
fn ease(progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    progress * progress * (3.0 - 2.0 * progress)
}

/// A monitor that stands on its side still reports the size it would have otherwise.
pub(crate) fn pixel_size(logical: (u32, u32), mode: (i32, i32)) -> (i32, i32) {
    if (logical.0 < logical.1) == (mode.0 < mode.1) {
        mode
    } else {
        (mode.1, mode.0)
    }
}

impl CompositorHandler for Engine {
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
            if screen.layer.wl_surface() == surface {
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

impl OutputHandler for Engine {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.known_outputs.push(output);
        self.update();
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.known_outputs.retain(|known| *known != output);
        if let Some(index) = self
            .screens
            .iter()
            .position(|screen| screen.output == output)
        {
            self.remove_screen(index);
        }
    }
}

impl LayerShellHandler for Engine {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(index) = self
            .screens
            .iter()
            .position(|screen| screen.layer == *layer)
        {
            self.remove_screen(index);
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
        let index = self
            .screens
            .iter()
            .position(|screen| screen.layer == *layer);
        if let Some(index) = index
            && let Err(error) = self.resize(index, configure.new_size)
        {
            eprintln!("rillway: could not prepare a wallpaper: {error}");
        }
    }
}

impl ProvidesRegistryState for Engine {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState];
}

delegate_dispatch2!(Engine);
delegate_registry!(Engine);
delegate_noop!(Engine: ignore WpViewporter);
delegate_noop!(Engine: ignore WpViewport);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_can_have_their_own_image() {
        let mut settings = config::Wallpaper {
            image: "/all.png".into(),
            ..config::Wallpaper::default()
        };
        settings.monitors.insert("DP-1".into(), "/one.png".into());
        settings.monitors.insert("DP-2".into(), String::new());
        let wallpapers = Wallpapers::new(&settings);
        assert_eq!(wallpapers.image_for("DP-1"), Some(Path::new("/one.png")));
        // Empty means that there is no special one.
        assert_eq!(wallpapers.image_for("DP-2"), Some(Path::new("/all.png")));
        assert_eq!(wallpapers.transition, Some(Duration::from_millis(1400)));
        settings.duration = 0;
        assert_eq!(Wallpapers::new(&settings).transition, None);
        assert_eq!(Wallpapers::default().image_for("DP-1"), None);
        assert_eq!(wallpapers.main_image(), Some(Path::new("/all.png")));
        let dashboard = wallpapers.excluding_dashboards(&["DP-1".into()]);
        assert_eq!(dashboard.background_for("DP-1"), None);
        assert_eq!(
            dashboard.background_for("DP-2"),
            Some(Path::new("/all.png"))
        );
        assert_eq!(dashboard.image_for("DP-1"), Some(Path::new("/one.png")));
        settings.image.clear();
        assert_eq!(
            Wallpapers::new(&settings).main_image(),
            Some(Path::new("/one.png"))
        );
    }

    #[test]
    fn turned_monitors_get_a_turned_image() {
        assert_eq!(pixel_size((2560, 1440), (3840, 2160)), (3840, 2160));
        assert_eq!(pixel_size((1440, 2560), (3840, 2160)), (2160, 3840));
    }

    #[test]
    fn transitions_have_an_end() {
        assert_eq!((ease(0.0), ease(1.0), ease(7.0)), (0.0, 1.0, 1.0));
    }
}
