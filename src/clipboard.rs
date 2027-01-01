//! Remembers what was copied. Only in memory, because it can be private.

use std::{
    collections::VecDeque,
    error::Error,
    io::{self, Cursor, Read, Write},
    os::fd::{AsFd, AsRawFd},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use calloop::{
    EventLoop,
    channel::{self, Event as ChannelEvent},
};
use calloop_wayland_source::WaylandSource;
use image::{ImageReader, Limits, imageops::FilterType};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{
        EVT_DATA_OFFER_OPCODE, Event as DeviceEvent, ExtDataControlDeviceV1,
    },
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{Event as OfferEvent, ExtDataControlOfferV1},
    ext_data_control_source_v1::{Event as SourceEvent, ExtDataControlSourceV1},
};

use crate::{
    AppLauncher, LauncherRow, file_dialog,
    launcher::{Key, Selection},
    models,
    network::Secret,
};

/// Password managers mark with this what nobody should remember.
const SECRET: &str = "x-kde-passwordManagerHint";
/// Marks what was copied from the history, which knows it already.
const OWN: &str = "application/x-rillway-clipboard";
const URI_LIST: &str = "text/uri-list";
/// Best first.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];
const IMAGE_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
const MAX_TEXT: usize = 1 << 20;
const MAX_IMAGE: usize = 32 << 20;
/// How long a program may take to hand over what was copied.
const READ_TIME: Duration = Duration::from_secs(10);
const MAX_ENTRIES: usize = 100;
/// The size of everything together.
const MAX_SIZE: usize = 128 << 20;
/// Twice the size in `launcher.slint`, for screens with a high resolution.
const THUMBNAIL_SIZE: u32 = 56;
/// An image can be far larger than its file.
const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_NAME: usize = 200;
/// Searching all of a long text on every key would be too slow.
const MAX_SEARCHED: usize = 50_000;

#[derive(Debug, PartialEq)]
pub(crate) enum Content {
    Text(String),
    SecretText(Secret),
    /// Contains the list of addresses.
    Files(String),
    /// Contains its type and the file.
    Image(&'static str, Vec<u8>),
}

impl Content {
    fn size(&self) -> usize {
        match self {
            Self::Text(text) | Self::Files(text) => text.len(),
            Self::SecretText(text) => text.0.len(),
            Self::Image(_, data) => data.len(),
        }
    }

    fn types(&self) -> Vec<&'static str> {
        match self {
            Self::Text(_) => TEXT_TYPES.to_vec(),
            Self::SecretText(_) => [&TEXT_TYPES[..], &[SECRET]].concat(),
            Self::Files(_) => [&[URI_LIST][..], &TEXT_TYPES].concat(),
            Self::Image(kind, _) => vec![kind],
        }
    }

    fn data(&self, kind: &str) -> Vec<u8> {
        match self {
            Self::Text(text) => text.clone().into_bytes(),
            Self::SecretText(_) if kind == SECRET => b"secret".to_vec(),
            Self::SecretText(text) if TEXT_TYPES.contains(&kind) => text.0.as_bytes().to_vec(),
            Self::SecretText(_) => Vec::new(),
            Self::Files(list) if kind == URI_LIST => list.clone().into_bytes(),
            Self::Files(list) => paths(list).join("\n").into_bytes(),
            Self::Image(_, data) => data.clone(),
        }
    }
}

/// The files of a list, or the addresses of those that are elsewhere.
fn paths(list: &str) -> Vec<String> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|uri| {
            file_dialog::read_uri(uri).map_or_else(
                || uri.to_owned(),
                |path| path.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

pub(crate) struct Entry {
    content: Arc<Content>,
    name: String,
    detail: String,
    /// In lower case.
    searched: String,
    /// Contains the size and the pixels as RGBA.
    thumbnail: Option<(u32, u32, Vec<u8>)>,
}

impl Entry {
    /// `None` if there is nothing to see.
    fn new(content: Content) -> Option<Self> {
        let mut thumbnail = None;
        let (name, detail, searched) = match &content {
            Content::SecretText(_) => return None,
            Content::Text(text) => {
                let line = text.lines().find(|line| !line.trim().is_empty())?;
                let start: String = line.trim().chars().take(MAX_NAME).collect();
                let name = start.split_whitespace().collect::<Vec<_>>().join(" ");
                let length = count(text.chars().count(), "CHARACTER");
                let detail = match text.lines().count() {
                    1 => length,
                    lines => format!("{} / {length}", count(lines, "LINE")),
                };
                (name, detail, text.chars().take(MAX_SEARCHED).collect())
            }
            Content::Files(list) => {
                let paths = paths(list);
                let names: Vec<&str> = paths
                    .iter()
                    .map(|path| {
                        path.trim_end_matches('/')
                            .rsplit('/')
                            .next()
                            .unwrap_or(path)
                    })
                    .collect();
                if names.is_empty() {
                    return None;
                }
                let name = names.join(", ").chars().take(MAX_NAME).collect();
                (name, count(paths.len(), "FILE"), paths.join("\n"))
            }
            Content::Image(kind, data) => {
                let image = read_image(data)
                    .inspect_err(|error| eprintln!("rillway: cannot show an image: {error}"))
                    .ok()?;
                let format = kind.trim_start_matches("image/").to_uppercase();
                let detail = format!("{format} / {} KB", data.len().div_ceil(1024));
                let name = format!("Image {} × {}", image.width(), image.height());
                let small = image.resize(THUMBNAIL_SIZE, THUMBNAIL_SIZE, FilterType::Triangle);
                let small = small.into_rgba8();
                thumbnail = Some((small.width(), small.height(), small.into_raw()));
                (name.clone(), detail.clone(), format!("{name} {detail}"))
            }
        };
        Some(Self {
            content: Arc::new(content),
            name,
            detail,
            searched: searched.to_lowercase(),
            thumbnail,
        })
    }
}

fn count(number: usize, unit: &str) -> String {
    let ending = if number == 1 { "" } else { "S" };
    format!("{number} {unit}{ending}")
}

fn read_image(data: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    reader.limits(limits);
    reader.decode()
}

/// What to ask a program for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Text(&'static str),
    Files,
    Image(&'static str),
}

impl Format {
    fn choose(types: &[String]) -> Option<Self> {
        let find = |known: &[&'static str]| {
            known
                .iter()
                .copied()
                .find(|known| types.iter().any(|kind| kind == known))
        };
        if find(&[SECRET, OWN]).is_some() {
            return None;
        }
        // Programs also offer pictures of texts, so images come last.
        find(&[URI_LIST])
            .map(|_| Self::Files)
            .or_else(|| find(&TEXT_TYPES).map(Self::Text))
            .or_else(|| find(&IMAGE_TYPES).map(Self::Image))
    }

    fn name(self) -> &'static str {
        match self {
            Self::Text(kind) | Self::Image(kind) => kind,
            Self::Files => URI_LIST,
        }
    }

    fn read(self, source: &mut (impl Read + AsFd)) -> io::Result<Content> {
        let limit = match self {
            Self::Text(_) | Self::Files => MAX_TEXT,
            Self::Image(_) => MAX_IMAGE,
        };
        let data = read_all(source, limit, READ_TIME)?;
        let text = |data: Vec<u8>| String::from_utf8_lossy(&data).into_owned();
        Ok(match self {
            Self::Text(_) => Content::Text(text(data)),
            Self::Files => Content::Files(text(data)),
            Self::Image(kind) => Content::Image(kind, data),
        })
    }
}

/// Programs that hang must not stop the history, so this gives up after some time.
fn read_all(source: &mut (impl Read + AsFd), limit: usize, time: Duration) -> io::Result<Vec<u8>> {
    let end = Instant::now() + time;
    let mut data = Vec::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let rest = end.saturating_duration_since(Instant::now());
        let mut waiting = libc::pollfd {
            fd: source.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let milliseconds = i32::try_from(rest.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: it is one valid entry, and its file stays open during the call.
        match unsafe { libc::poll(&raw mut waiting, 1, milliseconds) } {
            0 => return Err(io::ErrorKind::TimedOut.into()),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            _ => {}
        }
        let length = source.read(&mut buffer)?;
        if length == 0 {
            return Ok(data);
        }
        if data.len() + length > limit {
            return Err(io::Error::other("it is too large"));
        }
        data.extend_from_slice(&buffer[..length]);
    }
}

type Job = (Format, io::PipeReader);

/// Publishes everything that is copied from now on. What is sent is copied again.
pub(crate) fn start(
    publish: impl Fn(Entry) -> bool + Send + 'static,
) -> io::Result<channel::Sender<Arc<Content>>> {
    let (sender, requests) = channel::channel();
    // One after the other, which keeps the order.
    let (jobs, waiting): (Sender<Job>, Receiver<Job>) = mpsc::channel();
    thread::Builder::new()
        .name("copied".into())
        .spawn(move || {
            for (format, mut source) in waiting {
                match format.read(&mut source) {
                    Ok(content) => {
                        if let Some(entry) = Entry::new(content)
                            && !publish(entry)
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        eprintln!("rillway: could not remember what was copied: {error}");
                    }
                }
            }
        })?;
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            if let Err(error) = run(requests, jobs) {
                eprintln!("rillway: the clipboard history is unavailable: {error}");
            }
        })?;
    Ok(sender)
}

fn run(requests: channel::Channel<Arc<Content>>, jobs: Sender<Job>) -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Clipboard>(&connection)?;
    let qh = queue.handle();
    let manager: ExtDataControlManagerV1 = globals.bind(&qh, 1..=1, ())?;
    let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
    let device = manager.get_data_device(&seat, &qh, ());
    let mut clipboard = Clipboard {
        qh,
        manager,
        device,
        jobs,
    };
    let mut event_loop = EventLoop::<Clipboard>::try_new()?;
    let handle = event_loop.handle();
    WaylandSource::new(connection, queue)
        .insert(handle.clone())
        .map_err(|error| error.error)?;
    let signal = event_loop.get_signal();
    handle
        .insert_source(requests, move |event, _, clipboard| match event {
            ChannelEvent::Msg(content) => clipboard.copy(content),
            ChannelEvent::Closed => signal.stop(),
        })
        .map_err(|error| error.error)?;
    event_loop.run(None, &mut clipboard, |_| {})?;
    Ok(())
}

struct Clipboard {
    qh: QueueHandle<Self>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    jobs: Sender<Job>,
}

impl Clipboard {
    fn copy(&self, content: Arc<Content>) {
        let types = content.types();
        let source = self.manager.create_data_source(&self.qh, content);
        for kind in types.into_iter().chain([OWN]) {
            source.offer(kind.into());
        }
        self.device.set_selection(Some(&source));
    }

    fn read(&self, offer: &ExtDataControlOfferV1) -> io::Result<()> {
        let format = offer
            .data::<Mutex<Vec<String>>>()
            .and_then(|types| Format::choose(&types.lock().ok()?));
        let Some(format) = format else {
            return Ok(());
        };
        let (reader, writer) = io::pipe()?;
        offer.receive(format.name().into(), writer.as_fd());
        self.jobs
            .send((format, reader))
            .map_err(|_| io::Error::other("nobody reads it"))
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Clipboard {
    fn event(
        clipboard: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: DeviceEvent,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            DeviceEvent::Selection { id: Some(offer) } => {
                if let Err(error) = clipboard.read(&offer) {
                    eprintln!("rillway: could not read what was copied: {error}");
                }
                offer.destroy();
            }
            // What is selected with the pointer would fill the history quickly.
            DeviceEvent::PrimarySelection { id: Some(offer) } => offer.destroy(),
            DeviceEvent::Finished => device.destroy(),
            _ => {}
        }
    }

    event_created_child!(Self, ExtDataControlDeviceV1, [
        EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Mutex::default()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Mutex<Vec<String>>> for Clipboard {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: OfferEvent,
        types: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let OfferEvent::Offer { mime_type } = event
            && let Ok(mut types) = types.lock()
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Arc<Content>> for Clipboard {
    fn event(
        _: &mut Self,
        source: &ExtDataControlSourceV1,
        event: SourceEvent,
        content: &Arc<Content>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            SourceEvent::Send { mime_type, fd } => {
                let data = zeroize::Zeroizing::new(content.data(&mime_type));
                // The other program can take as long as it wants.
                let result = thread::Builder::new().name("paste".into()).spawn(move || {
                    // Fails if it does not want the rest, which is fine.
                    let _ = io::PipeWriter::from(fd).write_all(&data);
                });
                if let Err(error) = result {
                    eprintln!("rillway: could not paste: {error}");
                }
            }
            SourceEvent::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Clipboard {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Clipboard: ExtDataControlManagerV1);
delegate_noop!(Clipboard: ignore WlSeat);

/// What the pointer does in the window. The rows are the visible ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ClipboardEvent {
    Copy(usize),
    Point(usize),
    Remove(usize),
    Scroll(i32),
    Clear,
}

struct Remembered {
    entry: Entry,
    image: Option<Image>,
}

/// The entries and what the window shows of them.
#[derive(Default)]
pub(crate) struct Copies {
    /// The latest first.
    entries: VecDeque<Remembered>,
    query: String,
    /// The positions of the matching entries.
    results: Vec<usize>,
    selection: Selection,
}

impl Copies {
    pub(crate) fn add(&mut self, entry: Entry) {
        // The selected one stays selected, except for the first.
        let selected = self.selected().filter(|_| self.selection.position() > 0);
        self.entries
            .retain(|old| old.entry.content != entry.content);
        let image = entry.thumbnail.as_ref().map(|(width, height, pixels)| {
            let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pixels, *width, *height);
            Image::from_rgba8(pixels)
        });
        self.entries.push_front(Remembered { entry, image });
        self.entries.truncate(MAX_ENTRIES);
        let size = |entries: &VecDeque<Remembered>| -> usize {
            entries.iter().map(|old| old.entry.content.size()).sum()
        };
        while self.entries.len() > 1 && size(&self.entries) > MAX_SIZE {
            self.entries.pop_back();
        }
        self.search();
        if let Some(selected) = selected
            && let Some(position) = self
                .results
                .iter()
                .position(|&index| Arc::ptr_eq(&self.entries[index].entry.content, &selected))
        {
            self.selection.select(position);
        }
    }

    pub(crate) fn reset(&mut self) {
        self.query.clear();
        self.search();
    }

    fn search(&mut self) {
        let query = self.query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.results = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, old)| words.iter().all(|word| old.entry.searched.contains(word)))
            .map(|(index, _)| index)
            .collect();
        self.selection = Selection::new(self.results.len());
    }

    fn selected(&self) -> Option<Arc<Content>> {
        let index = *self.results.get(self.selection.position())?;
        Some(self.entries.get(index)?.entry.content.clone())
    }

    /// Returns what has to be copied.
    pub(crate) fn handle(&mut self, event: ClipboardEvent) -> Option<Arc<Content>> {
        match event {
            ClipboardEvent::Copy(row) => {
                self.selection.select_row(row);
                return self.take();
            }
            ClipboardEvent::Point(row) => self.selection.select_row(row),
            ClipboardEvent::Remove(row) => {
                self.selection.select_row(row);
                self.remove();
            }
            ClipboardEvent::Scroll(rows) => self.selection.scroll(rows as isize),
            ClipboardEvent::Clear => {
                self.entries.clear();
                self.reset();
            }
        }
        None
    }

    /// The same for keys.
    pub(crate) fn press(&mut self, key: &Key) -> Option<Arc<Content>> {
        match key {
            Key::Launch => return self.take(),
            Key::Move(_) | Key::First | Key::Last => self.selection.handle(key),
            Key::Text(_) | Key::DeleteCharacter | Key::DeleteWord | Key::DeleteAll => {
                key.edit(&mut self.query);
                self.search();
            }
        }
        None
    }

    /// Moves the selected entry to the top, because it is the latest one then.
    fn take(&mut self) -> Option<Arc<Content>> {
        let index = *self.results.get(self.selection.position())?;
        let entry = self.entries.remove(index)?;
        let content = entry.entry.content.clone();
        self.entries.push_front(entry);
        self.search();
        Some(content)
    }

    /// Forgets the selected entry.
    pub(crate) fn remove(&mut self) {
        let position = self.selection.position();
        if let Some(&index) = self.results.get(position) {
            self.entries.remove(index);
            let first_visible = self.selection.first_visible();
            self.search();
            self.selection.restore(position, first_visible);
        }
    }

    pub(crate) fn show(&self, window: &AppLauncher) {
        let rows = self
            .selection
            .visible()
            .map(|position| {
                let old = &self.entries[self.results[position]];
                LauncherRow {
                    name: old.entry.name.as_str().into(),
                    detail: old.entry.detail.as_str().into(),
                    has_icon: old.image.is_some(),
                    icon: old.image.clone().unwrap_or_default(),
                    is_file: matches!(*old.entry.content, Content::Files(_)),
                    selected: position == self.selection.position(),
                }
            })
            .collect();
        window.set_rows(models::update(window.get_rows(), rows));
        window.set_query(self.query.as_str().into());
        self.selection.show(window);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn text(text: &str) -> Entry {
        Entry::new(Content::Text(text.into())).unwrap()
    }

    pub(crate) fn history(texts: &[&str]) -> Copies {
        let mut history = Copies::default();
        for entry in texts {
            history.add(text(entry));
        }
        history
    }

    fn names(history: &Copies) -> Vec<&str> {
        history
            .results
            .iter()
            .map(|&index| history.entries[index].entry.name.as_str())
            .collect()
    }

    pub(crate) fn picture() -> Content {
        let mut data = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(200, 100, image::Rgba([0, 200, 220, 255]))
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        Content::Image("image/png", data.into_inner())
    }

    fn choose(types: &[&str]) -> Option<Format> {
        Format::choose(&types.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn the_best_format_is_read() {
        assert_eq!(
            choose(&["text/html", "STRING", "text/plain"]),
            Some(Format::Text("text/plain"))
        );
        assert_eq!(
            choose(&["image/png", "text/plain"]),
            Some(Format::Text("text/plain"))
        );
        assert_eq!(choose(&["text/plain", URI_LIST]), Some(Format::Files));
        assert_eq!(
            choose(&["text/html", "image/jpeg"]),
            Some(Format::Image("image/jpeg"))
        );
        assert_eq!(choose(&["application/x-color"]), None);
    }

    #[test]
    fn passwords_and_own_entries_are_not_read() {
        assert_eq!(choose(&["text/plain", SECRET]), None);
        assert_eq!(choose(&["text/plain", OWN]), None);
    }

    #[test]
    fn entries_describe_their_content() {
        let entry = text("\n  let a  =\t1;\nlet b = 2;\n");
        assert_eq!(entry.name, "let a = 1;");
        assert_eq!(entry.detail, "3 LINES / 26 CHARACTERS");
        assert_eq!(text("a").detail, "1 CHARACTER");
        assert!(Entry::new(Content::Text(" \n\t".into())).is_none());

        let list = "# comment\r\nfile:///tmp/My%20File.txt\r\nfile:///home/a/\r\n";
        let files = Content::Files(list.into());
        assert_eq!(files.data("text/plain"), b"/tmp/My File.txt\n/home/a/");
        assert_eq!(files.data(URI_LIST), list.as_bytes());
        let entry = Entry::new(files).unwrap();
        assert_eq!(
            (entry.name.as_str(), entry.detail.as_str()),
            ("My File.txt, a", "2 FILES")
        );

        let entry = Entry::new(picture()).unwrap();
        assert_eq!(entry.name, "Image 200 × 100");
        assert!(matches!(entry.thumbnail, Some((56, 28, _))));
        assert!(Entry::new(Content::Image("image/png", vec![1, 2, 3])).is_none());
    }

    #[test]
    fn copying_again_moves_an_entry_to_the_top() {
        let mut history = history(&["one", "two", "three", "one"]);
        assert_eq!(names(&history), ["one", "three", "two"]);
        let copied = history.handle(ClipboardEvent::Copy(2)).unwrap();
        assert_eq!(*copied, Content::Text("two".into()));
        assert_eq!(names(&history), ["two", "one", "three"]);
    }

    #[test]
    fn entries_can_be_searched_and_removed() {
        let mut history = history(&["Red apple", "green apple", "red car"]);
        history.press(&Key::Text("RED".into()));
        assert_eq!(names(&history), ["red car", "Red apple"]);
        history.press(&Key::Text(" app".into()));
        assert_eq!(names(&history), ["Red apple"]);
        history.remove();
        assert_eq!(names(&history), [""; 0]);
        assert_eq!(history.press(&Key::Launch), None);
        history.press(&Key::DeleteAll);
        assert_eq!(names(&history), ["red car", "green apple"]);
        // The next one is selected afterwards, or the last.
        history.press(&Key::Last);
        history.remove();
        assert_eq!(history.selection.position(), 0);
        history.handle(ClipboardEvent::Clear);
        assert_eq!(names(&history), [""; 0]);
    }

    #[test]
    fn new_entries_do_not_move_the_selection() {
        let mut history = history(&["one", "two", "three"]);
        history.press(&Key::Move(1));
        history.add(text("four"));
        assert_eq!(*history.selected().unwrap(), Content::Text("two".into()));
    }

    #[test]
    fn the_history_is_limited() {
        let mut history = Copies::default();
        for number in 0..MAX_ENTRIES + 5 {
            history.add(text(&number.to_string()));
        }
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        for number in 0..5 {
            let mut entry = text(&format!("large {number}"));
            entry.content = Arc::new(Content::Image("image/png", vec![number; MAX_IMAGE]));
            history.add(entry);
        }
        assert_eq!(history.entries.len(), 4);
    }

    #[test]
    fn reading_ends_at_the_limit_and_for_programs_that_hang() {
        let read = |sent: &[u8], limit, keeps_open: bool| {
            let (mut reader, mut writer) = io::pipe().unwrap();
            writer.write_all(sent).unwrap();
            let kept = keeps_open.then_some(writer);
            let result = read_all(&mut reader, limit, Duration::from_millis(50));
            drop(kept);
            result.map_err(|error| error.kind())
        };
        assert_eq!(read(b"text", 4, false), Ok(b"text".to_vec()));
        assert_eq!(read(b"text", 3, false), Err(io::ErrorKind::Other));
        assert_eq!(read(b"text", 4, true), Err(io::ErrorKind::TimedOut));
    }
}
