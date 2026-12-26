//! Takes pictures of windows and of parts of the screen in their full size.

use std::{
    error::Error,
    time::{Duration, Instant},
};

use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::protocols_wlr::screencopy::v1::client::{
        zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm::Format},
};

use crate::capture::protocol::{
    hyprland_toplevel_export_frame_v1::{self, HyprlandToplevelExportFrameV1},
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Subject {
    /// Contains its address.
    Window(String),
    /// The upper edge of a monitor with this height, including everything on it.
    TopEdge { monitor: String, height: i32 },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pixels {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Always opaque.
    pub(crate) rgba: Vec<u8>,
}

/// Returns `None` for everything of which there is no picture after `patience`.
pub(crate) fn take(
    subjects: &[Subject],
    patience: Duration,
) -> Result<Vec<Option<Pixels>>, Box<dyn Error>> {
    let deadline = Instant::now() + patience;
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&connection)?;
    let qh = queue.handle();
    let mut camera = Camera {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh)?,
        shots: Vec::new(),
    };
    // The names of the monitors arrive after the monitors.
    queue.roundtrip(&mut camera)?;
    queue.roundtrip(&mut camera)?;
    let windows: Option<HyprlandToplevelExportManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let screens: Option<ZwlrScreencopyManagerV1> = globals.bind(&qh, 3..=3, ()).ok();
    for (index, subject) in subjects.iter().enumerate() {
        let frame = match subject {
            Subject::Window(address) => windows.as_ref().and_then(|manager| {
                let address = u64::from_str_radix(address.trim_start_matches("0x"), 16).ok()?;
                // The protocol only uses the lower half of the address.
                Some(Frame::Window(manager.capture_toplevel(
                    0,
                    address as u32,
                    &qh,
                    index,
                )))
            }),
            Subject::TopEdge { monitor, height } => screens.as_ref().and_then(|manager| {
                let (output, width) = camera.output(monitor)?;
                Some(Frame::Screen(manager.capture_output_region(
                    0, &output, 0, 0, width, *height, &qh, index,
                )))
            }),
        };
        camera.shots.push(Shot::new(frame));
    }

    let mut event_loop: EventLoop<Camera> = EventLoop::try_new()?;
    WaylandSource::new(connection, queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;
    while camera.shots.iter().any(|shot| shot.frame.is_some()) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        event_loop.dispatch(left, &mut camera)?;
    }
    Ok(camera.shots.into_iter().map(|shot| shot.pixels).collect())
}

struct Camera {
    registry: RegistryState,
    outputs: OutputState,
    shm: Shm,
    /// In the order of the subjects.
    shots: Vec<Shot>,
}

enum Frame {
    Window(HyprlandToplevelExportFrameV1),
    Screen(ZwlrScreencopyFrameV1),
}

struct Shot {
    /// `None` as soon as nothing more will happen.
    frame: Option<Frame>,
    layout: Option<Layout>,
    buffer: Option<(SlotPool, Buffer)>,
    is_upside_down: bool,
    pixels: Option<Pixels>,
}

#[derive(Clone, Copy)]
struct Layout {
    format: Format,
    width: u32,
    height: u32,
    stride: u32,
}

/// The events that both protocols have in common.
enum Notice {
    Layout(Layout),
    LayoutsDone,
    UpsideDown(bool),
    Ready,
    Failed,
}

impl Camera {
    /// Returns the monitor and its width.
    fn output(&self, name: &str) -> Option<(wl_output::WlOutput, i32)> {
        self.outputs.outputs().find_map(|output| {
            let info = self.outputs.info(&output)?;
            let (width, _) = info.logical_size?;
            (info.name? == name).then_some((output, width))
        })
    }

    fn handle(&mut self, index: usize, notice: Notice) {
        let Some(shot) = self.shots.get_mut(index) else {
            return;
        };
        match notice {
            Notice::Layout(layout) => shot.layout = Some(layout),
            Notice::UpsideDown(is_upside_down) => shot.is_upside_down = is_upside_down,
            Notice::LayoutsDone => {
                if let Err(error) = shot.copy(&self.shm) {
                    eprintln!("rillway: could not take a picture: {error}");
                    shot.frame = None;
                }
            }
            Notice::Ready => {
                shot.pixels = shot.read();
                shot.finish();
            }
            Notice::Failed => shot.finish(),
        }
    }
}

impl Shot {
    fn new(frame: Option<Frame>) -> Self {
        Self {
            frame,
            layout: None,
            buffer: None,
            is_upside_down: false,
            pixels: None,
        }
    }

    fn copy(&mut self, shm: &Shm) -> Result<(), Box<dyn Error>> {
        let layout = self.layout.ok_or("the compositor offers no known format")?;
        let size = layout.stride as usize * layout.height as usize;
        let mut pool = SlotPool::new(size, shm)?;
        let (buffer, _) = pool.create_buffer(
            layout.width as i32,
            layout.height as i32,
            layout.stride as i32,
            layout.format,
        )?;
        match &self.frame {
            // Waiting for a change could take forever.
            Some(Frame::Window(frame)) => frame.copy(buffer.wl_buffer(), 1),
            Some(Frame::Screen(frame)) => frame.copy(buffer.wl_buffer()),
            None => {}
        }
        self.buffer = Some((pool, buffer));
        Ok(())
    }

    fn read(&mut self) -> Option<Pixels> {
        let (pool, buffer) = self.buffer.as_mut()?;
        // The buffer was never attached to a surface, so it does not count as in use.
        convert(pool.canvas(buffer)?, self.layout?, self.is_upside_down)
    }

    fn finish(&mut self) {
        match self.frame.take() {
            Some(Frame::Window(frame)) => frame.destroy(),
            Some(Frame::Screen(frame)) => frame.destroy(),
            None => {}
        }
        self.buffer = None;
    }
}

/// Returns `None` for formats that are not supported.
fn convert(bytes: &[u8], layout: Layout, is_upside_down: bool) -> Option<Pixels> {
    let swaps_red_and_blue = match layout.format {
        Format::Argb8888 | Format::Xrgb8888 => true,
        Format::Abgr8888 | Format::Xbgr8888 => false,
        _ => return None,
    };
    let (row, stride) = (layout.width as usize * 4, layout.stride as usize);
    let height = layout.height as usize;
    if row == 0 || height == 0 || stride < row || bytes.len() < stride * height {
        return None;
    }
    let mut rgba = Vec::with_capacity(row * height);
    for index in 0..height {
        let index = if is_upside_down {
            height - 1 - index
        } else {
            index
        };
        let source = bytes[index * stride..][..row].as_chunks::<4>().0;
        if swaps_red_and_blue {
            rgba.extend(source.iter().flat_map(|&[b, g, r, _]| [r, g, b, 255]));
        } else {
            rgba.extend(source.iter().flat_map(|&[r, g, b, _]| [r, g, b, 255]));
        }
    }
    Some(Pixels {
        width: layout.width,
        height: layout.height,
        rgba,
    })
}

impl Dispatch<HyprlandToplevelExportFrameV1, usize> for Camera {
    fn event(
        camera: &mut Self,
        _: &HyprlandToplevelExportFrameV1,
        event: hyprland_toplevel_export_frame_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use hyprland_toplevel_export_frame_v1::{Event, Flags};
        let notice = match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => Notice::Layout(Layout {
                format,
                width,
                height,
                stride,
            }),
            Event::BufferDone => Notice::LayoutsDone,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => Notice::UpsideDown(flags.contains(Flags::YInvert)),
            Event::Ready { .. } => Notice::Ready,
            Event::Failed => Notice::Failed,
            _ => return,
        };
        camera.handle(*index, notice);
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, usize> for Camera {
    fn event(
        camera: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Event, Flags};
        let notice = match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => Notice::Layout(Layout {
                format,
                width,
                height,
                stride,
            }),
            Event::BufferDone => Notice::LayoutsDone,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => Notice::UpsideDown(flags.contains(Flags::YInvert)),
            Event::Ready { .. } => Notice::Ready,
            Event::Failed => Notice::Failed,
            _ => return,
        };
        camera.handle(*index, notice);
    }
}

impl OutputHandler for Camera {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Camera {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Camera {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState];
}

delegate_output!(Camera);
delegate_registry!(Camera);
delegate_shm!(Camera);
delegate_noop!(Camera: ignore HyprlandToplevelExportManagerV1);
delegate_noop!(Camera: ignore ZwlrScreencopyManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_colors_and_orientation() {
        // Blue above red, with padding after each row.
        let bytes = [[255, 0, 0, 7], [9; 4], [0, 0, 255, 7], [9; 4]].concat();
        let layout = Layout {
            format: Format::Xrgb8888,
            width: 1,
            height: 2,
            stride: 8,
        };
        let (blue, red) = ([0, 0, 255, 255], [255, 0, 0, 255]);
        let read = |layout, flipped| convert(&bytes, layout, flipped).map(|pixels| pixels.rgba);
        assert_eq!(read(layout, false), Some([blue, red].concat()));
        assert_eq!(read(layout, true), Some([red, blue].concat()));
        let swapped = Layout {
            format: Format::Abgr8888,
            ..layout
        };
        assert_eq!(read(swapped, false), Some([red, blue].concat()));
        let unknown = Layout {
            format: Format::Nv12,
            ..layout
        };
        assert_eq!(read(unknown, false), None);
        let too_large = Layout {
            height: 3,
            ..layout
        };
        assert_eq!(read(too_large, false), None);
    }
}
