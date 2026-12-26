//! Finds the images in a folder and makes small versions of them.

use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
    thread,
};

use image::{DynamicImage, ImageReader, imageops::FilterType};

use crate::config;

/// Matches the size of the tiles in `wallpapers.slint`.
pub(crate) const SIZE: (u32, u32) = (208, 117);
/// Large images need much memory while they are read, so there are only some at a time.
const WORKERS: usize = 4;
/// The size of the picture in the settings.
pub(crate) const PREVIEW_SIZE: (u32, u32) = (832, 468);

pub(crate) enum Update {
    /// All images, before any thumbnail is ready.
    Images(Vec<PathBuf>),
    /// Contains the pixels as RGBA.
    Thumbnail(PathBuf, Vec<u8>),
}

/// Publishes the images of each folder that is sent.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Send + Sync + 'static,
) -> io::Result<Sender<PathBuf>> {
    let (sender, folders) = mpsc::channel::<PathBuf>();
    thread::Builder::new()
        .name("thumbnails".into())
        .spawn(move || {
            while let Ok(folder) = folders.recv() {
                let folder = folders.try_iter().last().unwrap_or(folder);
                let images = list(&folder).unwrap_or_else(|error| {
                    eprintln!("rillway: could not read {}: {error}", folder.display());
                    Vec::new()
                });
                if !publish(Update::Images(images.clone())) {
                    return;
                }
                read_all(images, &publish);
            }
        })?;
    Ok(sender)
}

/// Publishes a larger version of each image that is sent, as RGBA.
pub(crate) fn start_previews(
    publish: impl Fn(PathBuf, Vec<u8>) -> bool + Send + 'static,
) -> io::Result<Sender<PathBuf>> {
    let (sender, images) = mpsc::channel::<PathBuf>();
    thread::Builder::new()
        .name("preview".into())
        .spawn(move || {
            while let Ok(image) = images.recv() {
                let image = images.try_iter().last().unwrap_or(image);
                match read(&image, PREVIEW_SIZE, "previews") {
                    Ok(pixels) => {
                        if !publish(image, pixels) {
                            return;
                        }
                    }
                    Err(error) => {
                        eprintln!("rillway: could not read {}: {error}", image.display());
                    }
                }
            }
        })?;
    Ok(sender)
}

/// Returns the images sorted by name.
pub(crate) fn list(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut images: Vec<PathBuf> = fs::read_dir(folder)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| is_image(path))
        .collect();
    images.sort_by_key(|path| path.file_name().map(|name| name.to_ascii_lowercase()));
    Ok(images)
}

pub(crate) fn is_image(path: &Path) -> bool {
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["jpg", "jpeg", "png", "webp"].contains(&extension.to_ascii_lowercase().as_str())
        });
    known && path.is_file()
}

fn read_all(images: Vec<PathBuf>, publish: &(impl Fn(Update) -> bool + Sync)) {
    let images = Mutex::new(images.into_iter());
    let next = || images.lock().ok()?.next();
    thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(path) = next() {
                    match read(&path, SIZE, "thumbnails") {
                        Ok(pixels) => {
                            if !publish(Update::Thumbnail(path, pixels)) {
                                return;
                            }
                        }
                        Err(error) => {
                            eprintln!("rillway: could not read {}: {error}", path.display());
                        }
                    }
                }
            });
        }
    });
}

/// Keeps the small version in the given directory of the cache.
fn read(path: &Path, size: (u32, u32), directory: &str) -> image::ImageResult<Vec<u8>> {
    let cached = cache_path(path, directory)?;
    if let Some(cached) = &cached
        && let Ok(image) = image::open(cached)
        && (image.width(), image.height()) == size
    {
        return Ok(image.into_rgba8().into_raw());
    }
    let image = ImageReader::open(path)?.with_guessed_format()?.decode()?;
    let image = image.resize_to_fill(size.0, size.1, FilterType::Triangle);
    let image = DynamicImage::ImageRgb8(image.into_rgb8());
    // It works without the cache, too, only slower.
    if let Some(cached) = cached
        && let Err(error) = write(&image, &cached)
    {
        eprintln!("rillway: could not save a thumbnail: {error}");
    }
    Ok(image.into_rgba8().into_raw())
}

/// The name changes together with the image.
fn cache_path(path: &Path, directory: &str) -> io::Result<Option<PathBuf>> {
    let metadata = fs::metadata(path)?;
    let mut hasher = DefaultHasher::new();
    (path, metadata.modified()?, metadata.len()).hash(&mut hasher);
    let name = format!("rillway/{directory}/{:016x}.png", hasher.finish());
    Ok(config::cache_home().map(|cache| cache.join(name)))
}

fn write(image: &DynamicImage, path: &Path) -> image::ImageResult<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    // Replaced at once, so that it is never incomplete.
    let new = path.with_extension("new");
    image.save_with_format(&new, image::ImageFormat::Png)?;
    fs::rename(new, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_images_are_listed() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("rillway-images-{}", std::process::id()));
        fs::create_dir_all(folder.join("folder.png"))?;
        for name in ["b.png", "A.JPG", "c.webp", "notes.txt", "png"] {
            fs::write(folder.join(name), "")?;
        }
        let images = list(&folder)?;
        let names: Vec<_> = images.iter().filter_map(|path| path.file_name()).collect();
        assert_eq!(names, ["A.JPG", "b.png", "c.webp"]);
        // None of them can be read, which must not be a problem.
        read_all(images, &|_| panic!("there is nothing to publish"));
        fs::remove_dir_all(folder)
    }
}
