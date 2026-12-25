//! Finds icons by name and prepares them for the bar.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::tray::Icon;

const EXTENSIONS: [&str; 2] = ["svg", "png"];
/// Prefer slightly larger icons over ones that would have to be enlarged.
const WANTED_SIZE: i32 = 24;

/// Looks up icon names in the directories of the current icon theme.
pub(crate) struct IconFinder {
    /// In order of preference.
    directories: Vec<PathBuf>,
}

impl IconFinder {
    pub(crate) fn new() -> Self {
        let theme = current_theme().unwrap_or_else(|| "hicolor".into());
        Self::with(icon_roots(), theme)
    }

    fn with(roots: Vec<PathBuf>, theme: String) -> Self {
        let mut themes = vec![theme];
        let mut directories = Vec::new();
        let mut index = 0;
        while let Some(theme) = themes.get(index).cloned() {
            let bases: Vec<PathBuf> = roots.iter().map(|root| root.join(&theme)).collect();
            let descriptions: Vec<Option<String>> = bases
                .iter()
                .map(|base| fs::read_to_string(base.join("index.theme")).ok())
                .collect();
            // Applications also add icons to a theme that is described in another directory.
            let shared = descriptions.iter().flatten().next();
            for (base, description) in bases.iter().zip(&descriptions) {
                let Some(description) = description.as_ref().or(shared) else {
                    break;
                };
                let (inherited, sizes) = parse_theme(description);
                directories.extend(sizes.into_iter().map(|directory| base.join(directory)));
                for theme in inherited {
                    if !themes.contains(&theme) {
                        themes.push(theme);
                    }
                }
            }
            index += 1;
            if index == themes.len() && !themes.iter().any(|theme| theme == "hicolor") {
                themes.push("hicolor".into());
            }
        }
        directories.retain(|directory| directory.is_dir());
        directories.extend(roots);
        directories.push("/usr/share/pixmaps".into());
        Self { directories }
    }

    /// `extra` is a directory with the application's own icons.
    pub(crate) fn find(&self, name: &str, extra: Option<&str>) -> Option<PathBuf> {
        let path = Path::new(name);
        if path.is_absolute() {
            return path.is_file().then(|| path.to_owned());
        }
        extra
            .map(Path::new)
            .into_iter()
            .chain(self.directories.iter().map(PathBuf::as_path))
            .flat_map(|directory| {
                EXTENSIONS.map(|extension| directory.join(format!("{name}.{extension}")))
            })
            .find(|path| path.is_file())
    }
}

fn icon_roots() -> Vec<PathBuf> {
    home()
        .map(|home| home.join(".icons"))
        .into_iter()
        .chain(
            data_directories()
                .into_iter()
                .map(|directory| directory.join("icons")),
        )
        .collect()
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// Where applications install their data, the user's own directory first.
pub(crate) fn data_directories() -> Vec<PathBuf> {
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|home| home.join(".local/share")));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|directories| !directories.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    data_home
        .into_iter()
        .chain(env::split_paths(&data_dirs))
        .collect()
}

fn current_theme() -> Option<String> {
    let output = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .output()
        .ok()?;
    let theme = String::from_utf8(output.stdout).ok()?;
    let theme = theme.trim().trim_matches('\'');
    (output.status.success() && !theme.is_empty()).then(|| theme.to_owned())
}

/// Returns the inherited themes and the icon directories, best size first.
fn parse_theme(description: &str) -> (Vec<String>, Vec<String>) {
    let mut inherited = Vec::new();
    let mut directories: Vec<(String, i32)> = Vec::new();
    let mut section = "";
    for line in description.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = name;
        } else if let Some((key, value)) = line.split_once('=') {
            match (section, key.trim()) {
                ("Icon Theme", "Inherits") => {
                    inherited = value.split(',').map(|name| name.trim().into()).collect();
                }
                ("Icon Theme", _) => {}
                (_, "Size") => {
                    if let Ok(size) = value.trim().parse() {
                        directories.push((section.to_owned(), size));
                    }
                }
                _ => {}
            }
        }
    }
    directories.sort_by_key(|(_, size)| (*size < WANTED_SIZE, (size - WANTED_SIZE).abs()));
    let directories = directories.into_iter().map(|(name, _)| name).collect();
    (inherited, directories)
}

/// Loads an icon so that its longer side has at most `size` pixels.
pub(crate) fn load(icon: &Icon, size: u32) -> Option<Image> {
    let pixels = match icon {
        Icon::File(path) => Image::load_from_path(path).ok()?.to_rgba8()?,
        Icon::Pixels {
            width,
            height,
            rgba,
        } => SharedPixelBuffer::clone_from_slice(rgba, *width, *height),
    };
    Some(Image::from_rgba8_premultiplied(shrink(&pixels, size)))
}

/// Averages all covered pixels, because the renderer skips some when it scales down, which
/// makes small icons look ragged. The result has premultiplied alpha.
fn shrink(source: &SharedPixelBuffer<Rgba8Pixel>, size: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (source_width, source_height) = (source.width(), source.height());
    let scale = (source_width.max(source_height) as f32 / size as f32).max(1.0);
    let scaled = |length: u32| ((length as f32 / scale).round() as u32).max(1);
    let mut target = SharedPixelBuffer::new(scaled(source_width), scaled(source_height));
    let (width, height) = (target.width(), target.height());
    let pixels = source.as_slice();
    for (index, target) in target.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let mut sum = [0.0_f32; 4];
        let mut covered = 0.0;
        for (source_y, weight_y) in coverage(y, height, source_height) {
            for (source_x, weight_x) in coverage(x, width, source_width) {
                let pixel = pixels[(source_y * source_width + source_x) as usize];
                let weight = weight_x * weight_y;
                let alpha = f32::from(pixel.a) / 255.0 * weight;
                sum[0] += f32::from(pixel.r) * alpha;
                sum[1] += f32::from(pixel.g) * alpha;
                sum[2] += f32::from(pixel.b) * alpha;
                sum[3] += 255.0 * alpha;
                covered += weight;
            }
        }
        let [r, g, b, a] = sum.map(|channel| (channel / covered).round() as u8);
        *target = Rgba8Pixel { r, g, b, a };
    }
    target
}

/// Source positions below one target position, with the share of each that is covered.
fn coverage(position: u32, target: u32, source: u32) -> impl Iterator<Item = (u32, f32)> {
    let ratio = source as f32 / target as f32;
    let start = position as f32 * ratio;
    let end = start + ratio;
    (start as u32..(end.ceil() as u32).min(source)).map(move |index| {
        let covered = end.min(index as f32 + 1.0) - start.max(index as f32);
        (index, covered.max(0.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_found_next_to_a_theme_described_elsewhere() -> std::io::Result<()> {
        let root = env::temp_dir().join(format!("rillway-icons-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        let icon = user.join("hicolor/32x32/apps/game.png");
        fs::create_dir_all(user.join("hicolor/32x32/apps"))?;
        fs::create_dir_all(system.join("hicolor"))?;
        fs::write(&icon, "")?;
        fs::write(
            system.join("hicolor/index.theme"),
            "[Icon Theme]\nName=Hicolor\n[32x32/apps]\nSize=32\n",
        )?;
        let finder = IconFinder::with(vec![user, system], "missing".into());
        assert_eq!(finder.find("game", None), Some(icon));
        assert_eq!(finder.find("other", None), None);
        fs::remove_dir_all(root)
    }

    #[test]
    fn theme_directories_prefer_the_closest_larger_size() {
        let (inherited, directories) = parse_theme(
            "[Icon Theme]\nInherits=breeze, hicolor\nSize=1\n\
             [16x16/apps]\nSize=16\n[64x64/apps]\nSize=64\n[24x24/apps]\nSize=24\n[22x22/apps]\nSize=22\n",
        );
        assert_eq!(inherited, ["breeze", "hicolor"]);
        assert_eq!(
            directories,
            ["24x24/apps", "64x64/apps", "22x22/apps", "16x16/apps"]
        );
    }

    #[test]
    fn shrinking_averages_and_ignores_transparent_colors() {
        let red = [255, 0, 0, 255];
        let hidden_green = [0, 255, 0, 0];
        let bytes = [red, hidden_green, red, hidden_green].concat();
        let source = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&bytes, 2, 2);
        let result = shrink(&source, 1);
        assert_eq!((result.width(), result.height()), (1, 1));
        let expected = Rgba8Pixel {
            r: 128,
            g: 0,
            b: 0,
            a: 128,
        };
        assert_eq!(result.as_slice()[0], expected);
    }

    #[test]
    fn shrinking_keeps_the_aspect_ratio_and_never_enlarges() {
        let wide = SharedPixelBuffer::<Rgba8Pixel>::new(100, 50);
        assert_eq!(shrink(&wide, 18).height(), 9);
        let small = SharedPixelBuffer::<Rgba8Pixel>::new(16, 16);
        assert_eq!(shrink(&small, 18).width(), 16);
    }
}
