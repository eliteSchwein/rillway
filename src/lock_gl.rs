//! Draws the lock screen with OpenGL ES.

use std::{error::Error, rc::Rc};

use glow::HasContext;

use crate::{
    lock_scene::{Area, Corners, Layout, Pose, Quad},
    wallpaper_gl::{Renderer, Texture, cover, create_program},
};

const VERTEX_SHADER: &str = include_str!("lock.vert");
const LAYER_SHADER: &str = include_str!("lock.frag");
const BACKGROUND_SHADER: &str = include_str!("lock-background.frag");

/// After this many seconds, the movements of the warning start again without a jump.
const WARNING_PERIOD: f32 = 23.4;
/// `GL_TEXTURE_MAX_ANISOTROPY_EXT`, from an extension that nearly all drivers have.
const ANISOTROPY: u32 = 0x84FE;
const ANISOTROPY_EXTENSION: &str = "GL_EXT_texture_filter_anisotropic";

/// Red, green and blue from 0 to 1.
pub(crate) type Rgb = [f32; 3];
/// The red of a warning, which does not depend on the colors of the wallpaper.
const ALARM: Rgb = [1.0, 0.294, 0.271];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Colors {
    pub(crate) ink: Rgb,
    pub(crate) warm: Rgb,
    pub(crate) cold: Rgb,
}

/// A part of the desktop.
pub(crate) struct Layer {
    pub(crate) level: usize,
    pub(crate) area: Area,
    pub(crate) content: Content,
}

#[derive(Clone)]
pub(crate) enum Content {
    /// Covers the area without being distorted.
    Wallpaper(Rc<Texture>),
    /// Contains whether it stands in for a window that must not be shown.
    Window(Rc<Texture>, bool),
    /// The picture only fills the upper edge.
    Bar(Rc<Texture>),
}

impl Layer {
    /// Whether it never stands still.
    pub(crate) fn is_moving(&self) -> bool {
        matches!(self.content, Content::Window(_, true))
    }
}

/// Everything on one screen.
pub(crate) struct Scene<'a> {
    pub(crate) layout: &'a Layout,
    pub(crate) pose: Pose,
    /// From the lowest to the highest.
    pub(crate) layers: &'a [Layer],
    /// One for each level.
    pub(crate) labels: &'a [Texture],
    pub(crate) panel: Option<&'a Texture>,
    /// Changes a few times per second while something appears.
    pub(crate) tick: f32,
    /// In seconds, for the warning on windows that must not be shown.
    pub(crate) time: f32,
    /// The same for everything else, which can stand still.
    pub(crate) motion: f32,
}

pub(crate) struct Painter {
    gl: Rc<glow::Context>,
    layer: glow::Program,
    background: glow::Program,
    colors: Colors,
}

/// How to draw one shape.
#[derive(Clone, Copy)]
struct Shape<'a> {
    quad: Quad,
    /// Its size before it was turned, including the halo.
    extent: (f32, f32),
    texture: Option<&'a Texture>,
    crop: [f32; 2],
    fill: [f32; 4],
    frame: [f32; 4],
    cut: f32,
    brightness: f32,
    opacity: f32,
    dash: f32,
    reveal: f32,
    /// The time for the moving warning, or `None` without one.
    alarm: Option<f32>,
    halo: f32,
    hologram: f32,
    split: f32,
    is_mirrored: bool,
}

impl<'a> Shape<'a> {
    fn new(quad: impl Into<Quad>, extent: (f32, f32)) -> Self {
        Self {
            quad: quad.into(),
            extent,
            texture: None,
            crop: [1.0; 2],
            fill: [0.0; 4],
            frame: [0.0; 4],
            cut: 0.0,
            brightness: 1.0,
            opacity: 1.0,
            dash: 0.0,
            reveal: 1.0,
            alarm: None,
            halo: 0.0,
            hologram: 0.0,
            split: 0.0,
            is_mirrored: false,
        }
    }

    fn picture(quad: impl Into<Quad>, texture: &'a Texture, extent: (f32, f32)) -> Self {
        Self {
            texture: Some(texture),
            ..Self::new(quad, extent)
        }
    }
}

fn with_alpha([r, g, b]: Rgb, alpha: f32) -> [f32; 4] {
    [r, g, b, alpha]
}

impl Painter {
    pub(crate) fn new(renderer: &Renderer, colors: Colors) -> Result<Self, Box<dyn Error>> {
        let gl = renderer.gl().clone();
        // SAFETY: The renderer made its context current, and nothing else is on this thread.
        let (layer, background) = unsafe {
            (
                create_program(&gl, VERTEX_SHADER, LAYER_SHADER)?,
                create_program(&gl, VERTEX_SHADER, BACKGROUND_SHADER)?,
            )
        };
        Ok(Self {
            gl,
            layer,
            background,
            colors,
        })
    }

    /// Keeps the picture sharp when it is seen from the side.
    pub(crate) fn sharpen(&self, texture: &Texture) {
        let gl = &self.gl;
        if !gl.supported_extensions().contains(ANISOTROPY_EXTENSION) {
            return;
        }
        // SAFETY: The context is current, and the texture belongs to it.
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture.id()));
            gl.tex_parameter_i32(glow::TEXTURE_2D, ANISOTROPY, 8);
        }
    }

    /// Draws on the current surface, which has this size.
    pub(crate) fn paint(&self, size: (i32, i32), scene: &Scene) {
        let gl = &self.gl;
        // SAFETY: The context is current, and all textures belong to it.
        unsafe {
            gl.viewport(0, 0, size.0, size.1);
            gl.enable(glow::BLEND);
            // All pictures contain colors that are already multiplied with their opacity.
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        }
        self.paint_background(size, scene);
        // SAFETY: See above.
        unsafe {
            gl.use_program(Some(self.layer));
            gl.active_texture(glow::TEXTURE0);
            let location = |name| gl.get_uniform_location(self.layer, name);
            gl.uniform_1_i32(location("image").as_ref(), 0);
            gl.uniform_2_f32(location("screen").as_ref(), size.0 as f32, size.1 as f32);
            gl.uniform_1_f32(location("unit").as_ref(), scene.layout.unit);
            gl.uniform_3_f32_slice(location("glow").as_ref(), &self.colors.cold);
            gl.uniform_1_f32(location("tick").as_ref(), scene.tick);
            gl.uniform_1_f32(location("time").as_ref(), scene.motion);
        }
        for shape in self.shapes(scene) {
            self.paint_shape(&shape);
        }
    }

    fn paint_background(&self, size: (i32, i32), scene: &Scene) {
        let gl = &self.gl;
        // SAFETY: The context is current.
        unsafe {
            gl.use_program(Some(self.background));
            let location = |name| gl.get_uniform_location(self.background, name);
            gl.uniform_2_f32(location("screen").as_ref(), size.0 as f32, size.1 as f32);
            gl.uniform_1_f32(location("unit").as_ref(), scene.layout.unit);
            gl.uniform_3_f32_slice(location("ink").as_ref(), &self.colors.ink);
            gl.uniform_3_f32_slice(location("warm").as_ref(), &self.colors.warm);
            gl.uniform_3_f32_slice(location("cold").as_ref(), &self.colors.cold);
            gl.uniform_1_f32(location("time").as_ref(), scene.motion);
        }
        self.draw(self.background, &scene.layout.screen().corners().into());
    }

    /// In the order in which they cover each other.
    fn shapes<'a>(&self, scene: &Scene<'a>) -> Vec<Shape<'a>> {
        let Scene { layout, pose, .. } = *scene;
        let detail = pose.detail();
        let unit = layout.unit;
        let screen = layout.screen();
        let Colors { warm, cold, .. } = self.colors;
        let levels = scene.labels.len();
        // Nothing of this exists on the real desktop.
        let halo = 34.0 * unit * detail;
        let cut = 22.0 * unit * detail;
        let hologram = Shape {
            cut,
            halo,
            hologram: detail,
            split: unit * (1.6 * detail + 9.0 * pose.haste()),
            ..Shape::new(screen.corners(), (0.0, 0.0))
        };
        let grown = |area: &Area| {
            let area = area.grown(halo);
            (area, (area.width, area.height))
        };
        let mut shapes = Vec::new();
        if detail > 0.0 {
            for level in 0..levels {
                for layer in scene.layers.iter().filter(|layer| layer.level == level) {
                    let (area, extent) = grown(&layer.area);
                    if let Some(shape) = self.hologram(layer, scene, hologram) {
                        shapes.push(Shape {
                            quad: layout.reflection(&area, level, &pose),
                            extent,
                            opacity: 0.3 * detail * shape.opacity,
                            is_mirrored: true,
                            ..shape
                        });
                    }
                }
            }
        }
        for level in 0..levels {
            for layer in scene.layers.iter().filter(|layer| layer.level == level) {
                let (area, extent) = grown(&layer.area);
                if let Some(shape) = self.hologram(layer, scene, hologram) {
                    shapes.push(Shape {
                        quad: layout.quad(&area, level, &pose),
                        extent,
                        ..shape
                    });
                } else if let Content::Bar(texture) = &layer.content {
                    let (area, extent) = grown(&screen);
                    let plane = Shape {
                        quad: layout.quad(&area, level, &pose),
                        extent,
                        ..hologram
                    };
                    shapes.push(Shape {
                        fill: with_alpha(cold, 0.05 * detail),
                        ..plane
                    });
                    let quad = layout.quad(&layer.area, level, &pose);
                    let size = (layer.area.width, layer.area.height);
                    shapes.push(Shape::picture(quad, texture, size));
                    shapes.push(Shape {
                        frame: with_alpha(cold, detail),
                        ..plane
                    });
                }
            }
            if level + 1 < levels && detail > 0.0 {
                let posts = layout.posts(level, &pose);
                shapes.extend(posts.map(|corners| Shape {
                    fill: with_alpha(warm, 1.0),
                    dash: 10.0 * unit,
                    opacity: 0.7 * detail,
                    ..Shape::new(corners, (length(&corners), 2.0 * unit))
                }));
            }
        }
        for (level, texture) in scene.labels.iter().enumerate() {
            let reveal = pose.label(level, levels);
            if reveal <= 0.0 {
                continue;
            }
            let (area, line) = layout.label(level, texture.size(), &pose);
            shapes.push(Shape {
                fill: with_alpha(cold, 1.0),
                opacity: 0.7,
                reveal,
                ..Shape::new(line, (length(&line), 2.0 * unit))
            });
            shapes.push(Shape {
                reveal,
                ..Shape::picture(area.corners(), texture, (area.width, area.height))
            });
        }
        if let Some(texture) = scene.panel
            && pose.panel > 0.0
        {
            let area = layout.panel(texture.size());
            shapes.push(Shape {
                reveal: pose.panel,
                ..Shape::picture(area.corners(), texture, (area.width, area.height))
            });
        }
        shapes
    }

    /// How a window or the wallpaper looks. Its place is still missing.
    fn hologram<'a>(&self, layer: &'a Layer, scene: &Scene, base: Shape<'a>) -> Option<Shape<'a>> {
        let (pose, area) = (&scene.pose, &layer.area);
        let detail = pose.detail();
        let Colors { warm, cold, .. } = self.colors;
        Some(match &layer.content {
            Content::Wallpaper(texture) => Shape {
                texture: Some(texture),
                crop: cover(texture.size(), (area.width as i32, area.height as i32)),
                frame: with_alpha(warm, detail),
                brightness: 1.0 - 0.45 * detail,
                ..base
            },
            Content::Window(texture, false) => Shape {
                texture: Some(texture),
                frame: with_alpha(cold, detail),
                ..base
            },
            Content::Window(texture, true) => Shape {
                texture: Some(texture),
                frame: with_alpha(ALARM, detail),
                // Keeps neighbouring windows from moving in step.
                alarm: Some({
                    let phase = (area.x * 0.007 + area.y * 0.003) / scene.layout.unit;
                    (scene.time + phase) % WARNING_PERIOD
                }),
                // Fades in, because the real window looked different.
                opacity: (pose.tilt() * 3.0).min(1.0),
                ..base
            },
            Content::Bar(_) => return None,
        })
    }

    fn paint_shape(&self, shape: &Shape) {
        let gl = &self.gl;
        // SAFETY: The context and the program are current, and the texture belongs to them.
        unsafe {
            let location = |name| gl.get_uniform_location(self.layer, name);
            // Reading from no texture returns opaque black, so its color has to be ignored.
            gl.bind_texture(glow::TEXTURE_2D, shape.texture.map(Texture::id));
            let has_image = f32::from(u8::from(shape.texture.is_some()));
            gl.uniform_1_f32(location("has_image").as_ref(), has_image);
            gl.uniform_2_f32(location("crop").as_ref(), shape.crop[0], shape.crop[1]);
            gl.uniform_2_f32(location("extent").as_ref(), shape.extent.0, shape.extent.1);
            gl.uniform_4_f32_slice(location("fill").as_ref(), &shape.fill);
            gl.uniform_4_f32_slice(location("frame").as_ref(), &shape.frame);
            for (name, value) in [
                ("cut", shape.cut),
                ("brightness", shape.brightness),
                ("opacity", shape.opacity),
                ("dash", shape.dash),
                ("reveal", shape.reveal),
                ("alarm", shape.alarm.unwrap_or(-1.0)),
                ("halo", shape.halo),
                ("hologram", shape.hologram),
                ("split", shape.split),
                ("mirrored", f32::from(u8::from(shape.is_mirrored))),
                (
                    "seed",
                    (shape.extent.0 * 0.013 + shape.extent.1 * 0.007).fract(),
                ),
            ] {
                gl.uniform_1_f32(location(name).as_ref(), value);
            }
        }
        self.draw(self.layer, &shape.quad);
    }

    /// Draws a shape with a program that is in use and has all its other values.
    fn draw(&self, program: glow::Program, quad: &Quad) {
        let gl = &self.gl;
        // SAFETY: The context and the program are current.
        unsafe {
            let location = |name| gl.get_uniform_location(program, name);
            let corners = flatten(&quad.corners);
            gl.uniform_2_f32_slice(location("corners").as_ref(), &corners);
            gl.uniform_1_f32_slice(location("depths").as_ref(), &quad.depths);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }
}

/// Between the ends of a line.
fn length([from, to, ..]: &Corners) -> f32 {
    (to.0 - from.0).hypot(to.1 - from.1)
}

fn flatten(corners: &Corners) -> [f32; 8] {
    let [a, b, c, d] = corners;
    [a.0, a.1, b.0, b.1, c.0, c.1, d.0, d.1]
}
