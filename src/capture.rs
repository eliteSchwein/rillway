//! Takes small pictures of windows, also of those on hidden desktops.

use std::error::Error;

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use smithay_client_toolkit::shm::{
    Shm,
    slot::{Buffer, SlotPool},
};
use wayland_client::{Dispatch, QueueHandle, WEnum, protocol::wl_shm::Format};

use protocol::{
    hyprland_toplevel_export_frame_v1::{Event, Flags, HyprlandToplevelExportFrameV1},
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
};

/// Generated from Hyprland's description of the protocol.
#[allow(non_upper_case_globals, non_camel_case_types, unused, clippy::all)]
pub(crate) mod protocol {
    use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::*;
    use wayland_client;
    use wayland_client::protocol::*;

    pub(crate) mod __interfaces {
        use smithay_client_toolkit::reexports::protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
        wayland_scanner::generate_interfaces!("./protocols/hyprland-toplevel-export-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("./protocols/hyprland-toplevel-export-v1.xml");
}

/// How many pixels are read in each direction for one pixel of the picture. Windows are
/// large, so reading all of them would take too long.
const SAMPLES: usize = 4;

/// A picture that is being taken.
pub(crate) struct Capture {
    /// The address of the window.
    pub(crate) window: String,
    frame: HyprlandToplevelExportFrameV1,
    /// The size of the picture.
    size: (u32, u32),
    layout: Option<Layout>,
    buffer: Option<(SlotPool, Buffer)>,
    is_upside_down: bool,
}

#[derive(Clone, Copy)]
struct Layout {
    format: Format,
    width: usize,
    height: usize,
    stride: usize,
}

/// What to do after an event.
pub(crate) enum Progress {
    Waiting,
    Done(Image),
    Failed,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.frame.destroy();
    }
}

impl Capture {
    /// Returns `None` if the address is invalid.
    pub(crate) fn start<D>(
        manager: &HyprlandToplevelExportManagerV1,
        qh: &QueueHandle<D>,
        window: &str,
        size: (u32, u32),
    ) -> Option<Self>
    where
        D: Dispatch<HyprlandToplevelExportFrameV1, ()> + 'static,
    {
        let address = u64::from_str_radix(window.trim_start_matches("0x"), 16).ok()?;
        Some(Self {
            window: window.to_owned(),
            // The protocol only uses the lower half of the address.
            frame: manager.capture_toplevel(0, address as u32, qh, ()),
            size,
            layout: None,
            buffer: None,
            is_upside_down: false,
        })
    }

    pub(crate) fn belongs_to(&self, frame: &HyprlandToplevelExportFrameV1) -> bool {
        self.frame == *frame
    }

    pub(crate) fn handle(&mut self, event: Event, shm: &Shm) -> Progress {
        match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                self.layout = Some(Layout {
                    format,
                    width: width as usize,
                    height: height as usize,
                    stride: stride as usize,
                });
            }
            Event::BufferDone => {
                if let Err(error) = self.copy(shm) {
                    eprintln!("rillway: could not capture a window: {error}");
                    return Progress::Failed;
                }
            }
            Event::Flags {
                flags: WEnum::Value(flags),
            } => self.is_upside_down = flags.contains(Flags::YInvert),
            Event::Ready { .. } => {
                return self.picture().map_or(Progress::Failed, Progress::Done);
            }
            Event::Failed => return Progress::Failed,
            _ => {}
        }
        Progress::Waiting
    }

    fn copy(&mut self, shm: &Shm) -> Result<(), Box<dyn Error>> {
        let layout = self.layout.ok_or("the compositor offers no known format")?;
        let mut pool = SlotPool::new(layout.stride * layout.height, shm)?;
        let (buffer, _) = pool.create_buffer(
            layout.width as i32,
            layout.height as i32,
            layout.stride as i32,
            layout.format,
        )?;
        // Hidden windows do not change, so waiting for damage could take forever.
        self.frame.copy(buffer.wl_buffer(), 1);
        self.buffer = Some((pool, buffer));
        Ok(())
    }

    fn picture(&mut self) -> Option<Image> {
        let layout = self.layout?;
        let (pool, buffer) = self.buffer.as_mut()?;
        // The buffer was never attached to a surface, so it does not count as in use.
        let bytes = pool.canvas(buffer)?;
        shrink(bytes, layout, self.size, self.is_upside_down).map(Image::from_rgb8)
    }
}

/// Returns `None` for formats that are not supported.
fn shrink(
    bytes: &[u8],
    layout: Layout,
    (width, height): (u32, u32),
    is_upside_down: bool,
) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    // The positions of red, green and blue in the little-endian pixels.
    let channels = match layout.format {
        Format::Argb8888 | Format::Xrgb8888 => [2, 1, 0],
        Format::Abgr8888 | Format::Xbgr8888 => [0, 1, 2],
        _ => return None,
    };
    let is_valid = layout.width > 0
        && layout.height > 0
        && layout.stride >= layout.width * 4
        && bytes.len() >= layout.stride * layout.height;
    if !is_valid {
        return None;
    }

    let mut picture = SharedPixelBuffer::new(width, height);
    // Spreads the samples evenly over the source.
    let samples = |length: u32, source: usize| -> Vec<usize> {
        let count = length as usize * SAMPLES;
        (0..count)
            .map(|index| (2 * index + 1) * source / (2 * count))
            .collect()
    };
    let columns = samples(width, layout.width);
    let rows = samples(height, layout.height);
    let targets = picture.make_mut_slice().chunks_exact_mut(width as usize);
    for (target, rows) in targets.zip(rows.as_chunks::<SAMPLES>().0) {
        for (pixel, columns) in target.iter_mut().zip(columns.as_chunks::<SAMPLES>().0) {
            let mut sum = [0_usize; 3];
            for &row in rows {
                let row = if is_upside_down {
                    layout.height - 1 - row
                } else {
                    row
                };
                let line = &bytes[row * layout.stride..];
                for &column in columns {
                    let source = &line[column * 4..column * 4 + 4];
                    for (sum, channel) in sum.iter_mut().zip(channels) {
                        *sum += usize::from(source[channel]);
                    }
                }
            }
            let [r, g, b] = sum.map(|sum| (sum / (SAMPLES * SAMPLES)) as u8);
            *pixel = Rgb8Pixel { r, g, b };
        }
    }
    Some(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two rows of four pixels: blue above red, with padding after each row.
    fn source() -> (Vec<u8>, Layout) {
        let row = |pixel: [u8; 4]| [pixel.repeat(4), vec![9; 8]].concat();
        let layout = Layout {
            format: Format::Xrgb8888,
            width: 4,
            height: 2,
            stride: 24,
        };
        ([row([255, 0, 0, 0]), row([0, 0, 255, 0])].concat(), layout)
    }

    #[test]
    fn pictures_keep_colors_and_orientation() {
        let (bytes, layout) = source();
        let colors = |layout, is_upside_down| -> Vec<(u8, u8, u8)> {
            let picture = shrink(&bytes, layout, (1, 2), is_upside_down).unwrap();
            let pixels = picture.as_slice().iter();
            pixels.map(|pixel| (pixel.r, pixel.g, pixel.b)).collect()
        };
        let (red, blue) = ((255, 0, 0), (0, 0, 255));
        assert_eq!(colors(layout, false), [blue, red]);
        assert_eq!(colors(layout, true), [red, blue]);
        let swapped = Layout {
            format: Format::Xbgr8888,
            ..layout
        };
        assert_eq!(colors(swapped, false), [red, blue]);
    }

    #[test]
    fn unusable_buffers_are_rejected() {
        let (bytes, layout) = source();
        let unknown = Layout {
            format: Format::Nv12,
            ..layout
        };
        assert!(shrink(&bytes, unknown, (1, 1), false).is_none());
        assert!(shrink(&bytes[1..], layout, (1, 1), false).is_none());
    }
}
