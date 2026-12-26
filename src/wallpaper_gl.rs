//! Draws wallpapers with OpenGL ES, so that they only take up memory of the graphics card.

use std::{error::Error, ffi::c_void, path::Path, ptr, rc::Rc};

use glow::HasContext;
use khronos_egl as egl;
use wayland_client::{Connection, Proxy, protocol::wl_surface::WlSurface};
use wayland_egl::WlEglSurface;

type Egl = egl::DynamicInstance<egl::EGL1_5>;

/// The value of `EGL_PLATFORM_WAYLAND_KHR`.
const PLATFORM_WAYLAND: egl::Enum = 0x31D8;

const VERTEX_SHADER: &str = "#version 300 es
out vec2 position;
void main() {
    // One triangle that is larger than the screen. The first row of an image is the top one.
    position = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(position.x * 2.0 - 1.0, 1.0 - position.y * 2.0, 0.0, 1.0);
}";
const FRAGMENT_SHADER: &str = include_str!("wallpaper.frag");

pub(crate) struct Renderer {
    egl: Egl,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    gl: Rc<glow::Context>,
    program: glow::Program,
}

/// An image in the memory of the graphics card.
pub(crate) struct Texture {
    gl: Rc<glow::Context>,
    id: glow::Texture,
    width: u32,
    height: u32,
}

impl Texture {
    pub(crate) fn id(&self) -> glow::Texture {
        self.id
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: The texture belongs to this context, which is current on the only thread that
        // uses it. OpenGL keeps textures that are still being drawn.
        unsafe { self.gl.delete_texture(self.id) };
    }
}

/// What to draw on a surface.
pub(crate) struct Picture<'a> {
    /// `None` is black.
    pub(crate) old: Option<&'a Texture>,
    pub(crate) new: &'a Texture,
    pub(crate) progress: f32,
}

/// The part of a Wayland surface that OpenGL draws to. Has to be destroyed before the surface.
pub(crate) struct Target {
    egl_surface: egl::Surface,
    // Destroyed after the surface that uses it.
    window: WlEglSurface,
    size: (i32, i32),
}

impl Renderer {
    pub(crate) fn new(connection: &Connection) -> Result<Self, Box<dyn Error>> {
        let display = connection.backend().display_ptr().cast::<c_void>();
        // SAFETY: The library is the one that the system provides for this purpose.
        let egl = unsafe { Egl::load_required() }.map_err(|error| error.to_string())?;
        // SAFETY: The pointer belongs to a connection that outlives the renderer, because both
        // are owned by the same thread and the connection is dropped last.
        let display =
            unsafe { egl.get_platform_display(PLATFORM_WAYLAND, display, &[egl::ATTRIB_NONE]) }?;
        Self::with_display(egl, display, egl::WINDOW_BIT)
    }

    fn with_display(
        egl: Egl,
        display: egl::Display,
        surface_type: egl::Int,
    ) -> Result<Self, Box<dyn Error>> {
        egl.initialize(display)?;
        egl.bind_api(egl::OPENGL_ES_API)?;
        let attributes = [
            egl::SURFACE_TYPE,
            surface_type,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            // Nothing is visible behind it, which the compositor can make use of.
            egl::ALPHA_SIZE,
            0,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &attributes)?
            .ok_or("the graphics card does not support OpenGL ES 3")?;
        let version = [egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE];
        let context = egl.create_context(display, config, None, &version)?;
        // Textures can be loaded before there is a surface.
        egl.make_current(display, None, None, Some(context))?;
        // SAFETY: The context is current, and EGL returns functions that belong to it.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.get_proc_address(name)
                    .map_or(ptr::null(), |function| function as *const c_void)
            })
        };
        // SAFETY: The context is current.
        let program = unsafe { create_program(&gl, VERTEX_SHADER, FRAGMENT_SHADER) }?;
        Ok(Self {
            egl,
            display,
            config,
            context,
            gl: Rc::new(gl),
            program,
        })
    }

    /// Decodes an image and moves it to the graphics card.
    pub(crate) fn load(&self, path: &Path) -> Result<Texture, Box<dyn Error>> {
        let image = image::ImageReader::open(path)?
            .with_guessed_format()?
            .decode()?
            .into_rgba8();
        self.upload(image.width(), image.height(), &image)
    }

    /// Moves RGBA pixels to the graphics card.
    pub(crate) fn upload(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<Texture, Box<dyn Error>> {
        let gl = &self.gl;
        // SAFETY: The context is current, and the pixels have the size that is given.
        unsafe {
            let limit = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE);
            if i64::from(width.max(height)) > i64::from(limit) {
                return Err(format!("it is larger than {limit} pixels").into());
            }
            let texture = Texture {
                gl: gl.clone(),
                id: gl.create_texture()?,
                width,
                height,
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture.id));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(pixels)),
            );
            // Smaller versions keep images sharp that are larger than the screen.
            gl.generate_mipmap(glow::TEXTURE_2D);
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::MIRRORED_REPEAT),
                (glow::TEXTURE_WRAP_T, glow::MIRRORED_REPEAT),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            match gl.get_error() {
                glow::NO_ERROR => Ok(texture),
                error => Err(format!("OpenGL error {error:#x}").into()),
            }
        }
    }

    pub(crate) fn create_target(
        &self,
        surface: &WlSurface,
        size: (i32, i32),
    ) -> Result<Target, Box<dyn Error>> {
        let window = WlEglSurface::new(surface.id(), size.0, size.1)?;
        // SAFETY: The window is valid and stays so for as long as the target exists.
        let egl_surface = unsafe {
            self.egl
                .create_window_surface(self.display, self.config, window.ptr().cast_mut(), None)
        }?;
        Ok(Target {
            egl_surface,
            window,
            size,
        })
    }

    pub(crate) fn resize(&self, target: &mut Target, size: (i32, i32)) {
        target.window.resize(size.0, size.1, 0, 0);
        target.size = size;
    }

    pub(crate) fn gl(&self) -> &Rc<glow::Context> {
        &self.gl
    }

    /// Draws a frame and commits the surface.
    pub(crate) fn draw(&self, target: &Target, picture: &Picture) -> Result<(), Box<dyn Error>> {
        self.draw_with(target, |size| self.paint(size, picture))
    }

    /// The same for anything else. `paint` gets the size of the surface.
    pub(crate) fn draw_with(
        &self,
        target: &Target,
        paint: impl FnOnce((i32, i32)),
    ) -> Result<(), Box<dyn Error>> {
        let surface = Some(target.egl_surface);
        self.egl
            .make_current(self.display, surface, surface, Some(self.context))?;
        // The frame callbacks set the pace. Waiting here would slow down the other monitors.
        self.egl.swap_interval(self.display, 0)?;
        paint(target.size);
        self.egl.swap_buffers(self.display, target.egl_surface)?;
        Ok(())
    }

    fn paint(&self, size: (i32, i32), picture: &Picture) {
        let gl = &self.gl;
        // SAFETY: The context is current, and all textures belong to it.
        unsafe {
            gl.viewport(0, 0, size.0, size.1);
            gl.use_program(Some(self.program));
            let location = |name| gl.get_uniform_location(self.program, name);
            for (unit, image, crop, texture) in [
                (0, "old_image", "old_crop", picture.old),
                (1, "new_image", "new_crop", Some(picture.new)),
            ] {
                gl.active_texture(glow::TEXTURE0 + unit);
                // Without a texture, OpenGL ES returns black.
                gl.bind_texture(glow::TEXTURE_2D, texture.map(|texture| texture.id));
                gl.uniform_1_i32(location(image).as_ref(), unit as i32);
                let part = texture.map_or([1.0, 1.0], |texture| {
                    cover((texture.width, texture.height), size)
                });
                gl.uniform_2_f32(location(crop).as_ref(), part[0], part[1]);
            }
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_2_f32(location("size").as_ref(), size.0 as f32, size.1 as f32);
            gl.uniform_1_f32(location("progress").as_ref(), picture.progress);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    /// Makes the driver free the textures that were dropped. It would otherwise wait for the
    /// next drawing, which can be days away.
    pub(crate) fn free_textures(&self) {
        // SAFETY: The context is current.
        unsafe { self.gl.finish() };
    }

    pub(crate) fn destroy_target(&self, target: Target) {
        // It may still be the current one.
        let result = self
            .egl
            .make_current(self.display, None, None, Some(self.context))
            .and_then(|()| self.egl.destroy_surface(self.display, target.egl_surface));
        if let Err(error) = result {
            eprintln!("rillway: could not remove a wallpaper: {error}");
        }
    }
}

/// Returns the part of the image that is visible if it covers the whole screen.
pub(crate) fn cover(image: (u32, u32), screen: (i32, i32)) -> [f32; 2] {
    let image = image.0 as f32 / image.1 as f32;
    let screen = screen.0 as f32 / screen.1 as f32;
    [(screen / image).min(1.0), (image / screen).min(1.0)]
}

/// # Safety
///
/// The context has to be current.
pub(crate) unsafe fn create_program(
    gl: &glow::Context,
    vertex_shader: &str,
    fragment_shader: &str,
) -> Result<glow::Program, String> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let program = gl.create_program()?;
        for (kind, source) in [
            (glow::VERTEX_SHADER, vertex_shader),
            (glow::FRAGMENT_SHADER, fragment_shader),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            // Freed together with the program.
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        Ok(program)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn images_cover_the_screen() {
        assert_eq!(cover((3840, 2160), (1920, 1080)), [1.0, 1.0]);
        assert_eq!(cover((2000, 1000), (1000, 1000)), [0.5, 1.0]);
        assert_eq!(cover((1000, 2000), (1000, 1000)), [1.0, 0.5]);
    }

    /// The value of `EGL_PLATFORM_SURFACELESS_MESA`.
    const PLATFORM_SURFACELESS: egl::Enum = 0x31DD;

    /// Draws without a compositor. `None` on computers without a usable graphics driver.
    pub(crate) fn offscreen() -> Option<Renderer> {
        // SAFETY: See `Renderer::new`. The default display needs no pointer.
        unsafe {
            let egl = Egl::load_required().ok()?;
            let display = egl
                .get_platform_display(
                    PLATFORM_SURFACELESS,
                    egl::DEFAULT_DISPLAY,
                    &[egl::ATTRIB_NONE],
                )
                .ok()?;
            Renderer::with_display(egl, display, egl::PBUFFER_BIT)
                .inspect_err(|error| eprintln!("no offscreen drawing: {error}"))
                .ok()
        }
    }

    fn render(renderer: &Renderer, size: (i32, i32), picture: &Picture) -> Vec<u8> {
        render_with(renderer, size, || renderer.paint(size, picture))
    }

    /// Returns what `paint` draws.
    pub(crate) fn render_with(
        renderer: &Renderer,
        size: (i32, i32),
        paint: impl FnOnce(),
    ) -> Vec<u8> {
        let gl = &renderer.gl;
        let mut pixels = vec![0; (size.0 * size.1 * 4) as usize];
        // SAFETY: The context is current, and the buffer has room for all pixels.
        unsafe {
            let buffer = gl.create_framebuffer().unwrap();
            let target = gl.create_renderbuffer().unwrap();
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(target));
            gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, size.0, size.1);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(buffer));
            gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::RENDERBUFFER,
                Some(target),
            );
            paint();
            gl.read_pixels(
                0,
                0,
                size.0,
                size.1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            gl.delete_framebuffer(buffer);
            gl.delete_renderbuffer(target);
        }
        // OpenGL starts with the bottom row.
        let row = size.0 as usize * 4;
        pixels.chunks(row).rev().flatten().copied().collect()
    }

    #[test]
    fn transitions_begin_with_the_old_and_end_with_the_new_wallpaper() {
        let Some(renderer) = offscreen() else {
            eprintln!("skipped: there is no graphics driver for drawing without a screen");
            return;
        };
        let plain = |color: [u8; 4]| renderer.upload(8, 8, &color.repeat(64)).unwrap();
        // The upper half is white.
        let halves = [[255; 128], [0; 128]].concat();
        let (red, new) = (
            plain([200, 0, 0, 255]),
            renderer.upload(8, 8, &halves).unwrap(),
        );
        let frame = |progress| {
            let picture = Picture {
                old: Some(&red),
                new: &new,
                progress,
            };
            render(&renderer, (64, 36), &picture)
        };
        assert!(frame(0.0).chunks(4).all(|pixel| pixel == [200, 0, 0, 255]));
        let end = frame(1.0);
        assert_eq!(end[..3], [255; 3]);
        assert_eq!(end[end.len() - 4..][..3], [0; 3]);
        let middle = frame(0.5);
        assert!(middle != frame(0.0) && middle != end);
    }
}
