//! Tray icons and their menus, using the StatusNotifierItem and dbusmenu protocols.

use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use zbus::{
    Connection, MessageStream, OwnedVariant, Proxy, Variant, block_on,
    connection::Builder,
    fdo::{DBusProxy, RequestNameFlags},
    message::{Header, Type},
    object_server::SignalEmitter,
};

use crate::{
    bus::{self, Incoming},
    icons::IconFinder,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
/// An entry's ID, properties and children.
type MenuLayout = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

/// Applications often change several properties at once.
const REFRESH_DELAY: Duration = Duration::from_millis(50);
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    /// Bus name directly followed by the object path.
    pub(crate) address: String,
    /// Stays the same when the application restarts.
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) icon: Option<Icon>,
    pub(crate) attention: bool,
    menu: Option<String>,
}

#[cfg(test)]
impl Item {
    pub(crate) fn for_test(index: usize) -> Self {
        Self {
            address: format!("app{index}/item"),
            id: format!("app{index}"),
            title: format!("App {index}"),
            icon: None,
            attention: false,
            menu: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Icon {
    File(PathBuf),
    Pixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Menu {
    pub(crate) address: String,
    pub(crate) title: String,
    pub(crate) entries: Vec<MenuEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MenuEntry {
    Separator,
    Action {
        id: i32,
        label: String,
        enabled: bool,
        /// `None` for entries that cannot be checked.
        checked: Option<bool>,
        children: Vec<MenuEntry>,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    Items(Vec<Item>),
    Menu(Menu),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    Activate(String),
    ActivateSecondary(String),
    OpenMenu(String),
    SelectEntry {
        address: String,
        id: i32,
    },
    /// An item or the list of items changed.
    Refresh,
    NameLost(String),
}

/// Follows the tray on its own threads until `publish` returns false.
pub(crate) fn start(
    publish: impl FnMut(Update) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, receiver) = mpsc::channel();
    let events = sender.clone();
    thread::Builder::new().name("tray".into()).spawn(move || {
        if let Err(error) = run(publish, &events, &receiver) {
            eprintln!("rillway: the tray is unavailable: {error}");
        }
    })?;
    Ok(sender)
}

fn run(
    mut publish: impl FnMut(Update) -> bool,
    events: &Sender<Request>,
    requests: &Receiver<Request>,
) -> zbus::Result<()> {
    let registry = Registry::default();
    let connection = Builder::session().method_timeout(CALL_TIMEOUT).serve_at(
        WATCHER_PATH,
        Watcher {
            registry: registry.clone(),
            events: events.clone(),
        },
    );
    let connection = block_on(connection.build())?;
    listen(&connection, events.clone())?;
    let mut tray = Tray {
        hosting: claim_watcher(&connection),
        connection,
        registry,
        icons: IconFinder::new(),
        items: Vec::new(),
    };
    tray.register_host();

    let mut refresh_at = Some(Instant::now());
    loop {
        let request = match refresh_at {
            Some(at) => match requests.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Timeout) => {
                    refresh_at = None;
                    if tray.refresh() && !publish(Update::Items(tray.items.clone())) {
                        return Ok(());
                    }
                    continue;
                }
                result => result.ok(),
            },
            None => requests.recv().ok(),
        };
        let Some(request) = request else {
            return Ok(());
        };
        let menu = match request {
            Request::Refresh => {
                refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_DELAY);
                continue;
            }
            Request::NameLost(name) => {
                if tray.name_lost(&name) {
                    refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_DELAY);
                }
                continue;
            }
            Request::Activate(address) => tray.activate(&address),
            Request::ActivateSecondary(address) => {
                tray.call_item(&address, "SecondaryActivate").map(|()| None)
            }
            Request::OpenMenu(address) => tray.open_menu(&address),
            Request::SelectEntry { address, id } => tray.select_entry(&address, id).map(|()| None),
        };
        match menu {
            Ok(None) => {}
            Ok(Some(menu)) => {
                if !publish(Update::Menu(menu)) {
                    return Ok(());
                }
            }
            Err(error) => eprintln!("rillway: a tray icon did not respond: {error}"),
        }
    }
}

/// Becomes the tray service unless another shell already provides it.
fn claim_watcher(connection: &Connection) -> bool {
    let request = connection.request_name_with_flags(WATCHER, RequestNameFlags::DO_NOT_QUEUE);
    match block_on(request) {
        Ok(_) => true,
        Err(zbus::Error::NameTaken) => false,
        Err(error) => {
            eprintln!("rillway: could not provide the tray service: {error}");
            false
        }
    }
}

fn listen(connection: &Connection, events: Sender<Request>) -> zbus::Result<()> {
    let messages = Incoming(MessageStream::from(connection));
    let rules = [
        format!("type='signal',interface='{ITEM}'"),
        format!("type='signal',interface='{WATCHER}'"),
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged'".into(),
    ];
    bus::add_match_rules(connection, &rules)?;
    thread::Builder::new()
        .name("tray-signals".into())
        .spawn(move || {
            for message in messages.flatten() {
                if message.message_type() != Type::Signal {
                    continue;
                }
                let header = message.header();
                let request = match header.interface().map(|name| name.as_str()) {
                    Some(ITEM | WATCHER) => Request::Refresh,
                    Some("org.freedesktop.DBus") => {
                        match message.body().deserialize::<(String, String, String)>() {
                            Ok((name, _, owner)) if owner.is_empty() => Request::NameLost(name),
                            Ok((name, ..)) if name == WATCHER => Request::Refresh,
                            _ => continue,
                        }
                    }
                    _ => continue,
                };
                if events.send(request).is_err() {
                    return;
                }
            }
        })?;
    Ok(())
}

struct Tray {
    connection: Connection,
    /// Whether this process provides the tray service.
    hosting: bool,
    registry: Registry,
    icons: IconFinder,
    items: Vec<Item>,
}

impl Tray {
    /// Applications may hide their icons while no host is registered.
    fn register_host(&self) {
        if self.hosting {
            return;
        }
        let name = format!("org.kde.StatusNotifierHost-{}-rillway", std::process::id());
        let result = block_on(async {
            self.connection.request_name(name.as_str()).await?;
            let watcher = self.watcher().await?;
            let arguments = (name.as_str(),);
            watcher
                .call::<_, _, ()>("RegisterStatusNotifierHost", &arguments)
                .await
        });
        if let Err(error) = result {
            eprintln!("rillway: could not register with the tray service: {error}");
        }
    }

    async fn watcher(&self) -> zbus::Result<Proxy<'static>> {
        Proxy::new(&self.connection, WATCHER, WATCHER_PATH, WATCHER).await
    }

    /// Returns whether the items need to be read again.
    fn name_lost(&mut self, name: &str) -> bool {
        if name == WATCHER {
            self.hosting = claim_watcher(&self.connection);
            return true;
        }
        for address in self.registry.remove_service(name) {
            let result = block_on(self.connection.emit_signal(
                None::<&str>,
                WATCHER_PATH,
                WATCHER,
                "StatusNotifierItemUnregistered",
                &(address,),
            ));
            if let Err(error) = result {
                eprintln!("rillway: could not announce a closed tray icon: {error}");
            }
        }
        self.items
            .iter()
            .any(|item| split_address(&item.address).0 == name)
    }

    /// Returns whether anything visible changed.
    fn refresh(&mut self) -> bool {
        let addresses = if self.hosting {
            self.registry.addresses()
        } else {
            block_on(async {
                let watcher = self.watcher().await?;
                watcher.get_property("RegisteredStatusNotifierItems").await
            })
            .unwrap_or_default()
        };
        let items: Vec<Item> = addresses
            .into_iter()
            // An application can quit between being listed and being read.
            .filter_map(|address| self.read_item(&address).ok().flatten())
            .collect();
        let changed = items != self.items;
        self.items = items;
        changed
    }

    fn read_item(&self, address: &str) -> zbus::Result<Option<Item>> {
        let (service, path) = split_address(address);
        let properties: bus::Properties = bus::call(
            &self.connection,
            service,
            &path.try_into()?,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            &(ITEM,),
        )?;
        let text = |key: &str| {
            properties
                .get(key)
                .and_then(|value| text(value))
                .filter(|text| !text.is_empty())
        };
        let status = text("Status");
        if status == Some("Passive") {
            return Ok(None);
        }
        let attention = status == Some("NeedsAttention");
        let icon = |prefix: &str| {
            text(&format!("{prefix}IconName"))
                .and_then(|name| self.icons.find(name, text("IconThemePath")))
                .map(Icon::File)
                .or_else(|| parse_pixmaps(properties.get(&format!("{prefix}IconPixmap"))?))
        };
        let icon = attention
            .then(|| icon("Attention"))
            .flatten()
            .or_else(|| icon(""));
        // All Electron applications count their icons with the same names.
        let id = match text("Id") {
            Some(id) if !id.starts_with("chrome_status_icon") => id.to_owned(),
            _ => self.process_name(service).unwrap_or_default(),
        };
        Ok(Some(Item {
            id,
            title: text("Title").or(text("Id")).unwrap_or("Tray").to_owned(),
            menu: text("Menu")
                .filter(|path| *path != "/" && *path != "/NO_DBUSMENU")
                .map(str::to_owned),
            icon,
            attention,
            address: address.to_owned(),
        }))
    }

    fn process_name(&self, service: &str) -> Option<String> {
        let name = service.try_into().ok()?;
        let bus = block_on(DBusProxy::new(&self.connection)).ok()?;
        let process = block_on(bus.get_connection_unix_process_id(name)).ok()?;
        let name = std::fs::read_to_string(format!("/proc/{process}/comm")).ok()?;
        Some(name.trim_end().to_owned())
    }

    fn activate(&self, address: &str) -> zbus::Result<Option<Menu>> {
        // Ayatana items only have a menu, although they may accept the call and ignore it.
        if address.contains("/org/ayatana/") || self.call_item(address, "Activate").is_err() {
            return self.open_menu(address);
        }
        Ok(None)
    }

    fn call_item(&self, address: &str, method: &str) -> zbus::Result<()> {
        let (service, path) = split_address(address);
        // Wayland clients cannot know global coordinates, so there are none to pass on.
        bus::call(
            &self.connection,
            service,
            &path.try_into()?,
            ITEM,
            method,
            &(0, 0),
        )
    }

    fn open_menu(&self, address: &str) -> zbus::Result<Option<Menu>> {
        let Some(item) = self.items.iter().find(|item| item.address == address) else {
            return Ok(None);
        };
        let Some(proxy) = self.menu_proxy(item)? else {
            // The application draws its own menu, which `select_entry` opens.
            return Ok(Some(Menu {
                address: address.to_owned(),
                title: item.title.clone(),
                entries: vec![MenuEntry::Action {
                    id: 0,
                    label: "Open menu".into(),
                    enabled: true,
                    checked: None,
                    children: Vec::new(),
                }],
            }));
        };
        // Optional: lets applications fill the menu just in time.
        let _ = block_on(proxy.call::<_, _, bool>("AboutToShow", &(0,)));
        let (_, (_, _, children)): (u32, MenuLayout) =
            block_on(proxy.call("GetLayout", &(0, -1, Vec::<&str>::new())))?;
        let entries = parse_entries(children.iter().map(|child| &**child));
        Ok(Some(Menu {
            address: address.to_owned(),
            title: item.title.clone(),
            entries,
        }))
    }

    fn select_entry(&self, address: &str, id: i32) -> zbus::Result<()> {
        let Some(item) = self.items.iter().find(|item| item.address == address) else {
            return Ok(());
        };
        match self.menu_proxy(item)? {
            Some(proxy) => block_on(proxy.call("Event", &(id, "clicked", Variant::from(0), 0_u32))),
            None => self.call_item(address, "ContextMenu"),
        }
    }

    fn menu_proxy(&self, item: &Item) -> zbus::Result<Option<Proxy<'static>>> {
        let Some(path) = item.menu.clone() else {
            return Ok(None);
        };
        let service = split_address(&item.address).0.to_owned();
        block_on(Proxy::new(&self.connection, service, path, MENU)).map(Some)
    }
}

/// Items registered with this process while it provides the tray service.
#[derive(Clone, Default)]
struct Registry(Arc<Mutex<Vec<String>>>);

impl Registry {
    fn addresses(&self) -> Vec<String> {
        self.lock().clone()
    }

    /// Returns false if the item was already registered.
    fn add(&self, address: &str) -> bool {
        let mut addresses = self.lock();
        let is_new = !addresses.iter().any(|known| known == address);
        if is_new {
            addresses.push(address.to_owned());
        }
        is_new
    }

    fn remove_service(&self, service: &str) -> Vec<String> {
        self.lock()
            .extract_if(.., |address| split_address(address).0 == service)
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        // The list stays valid even if a thread panicked while holding the lock.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Watcher {
    registry: Registry,
    events: Sender<Request>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .map(|name| name.as_str())
            .unwrap_or_default();
        let address = item_address(service, sender);
        if self.registry.add(&address) {
            Self::status_notifier_item_registered(&emitter, &address).await?;
        }
        // Fails only while the tray is shutting down.
        let _ = self.events.send(Request::Refresh);
        Ok(())
    }

    fn register_status_notifier_host(&self, _service: &str) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry.addresses()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        address: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        address: &str,
    ) -> zbus::Result<()>;
}

/// Applications register with a bus name, an object path, or both.
fn item_address(service: &str, sender: &str) -> String {
    if service.starts_with('/') {
        format!("{sender}{service}")
    } else if service.contains('/') {
        service.to_owned()
    } else {
        format!("{service}/StatusNotifierItem")
    }
}

fn split_address(address: &str) -> (&str, &str) {
    match address.find('/') {
        Some(index) => address.split_at(index),
        None => (address, "/StatusNotifierItem"),
    }
}

fn text<'a>(value: &'a Variant<'_>) -> Option<&'a str> {
    match value {
        Variant::Str(text) => Some(text.as_str()),
        Variant::ObjectPath(path) => Some(path.as_str()),
        Variant::Variant(value) => text(value),
        _ => None,
    }
}

/// Picks the smallest icon that does not have to be enlarged.
fn parse_pixmaps(value: &Variant<'_>) -> Option<Icon> {
    const WANTED_SIZE: i32 = 32;
    let Variant::Array(pixmaps) = value else {
        return None;
    };
    let mut candidates: Vec<(i32, i32, Vec<u8>)> = pixmaps
        .iter()
        .filter_map(|pixmap| {
            let Variant::Structure(pixmap) = pixmap else {
                return None;
            };
            let [
                Variant::I32(width),
                Variant::I32(height),
                Variant::Array(bytes),
            ] = pixmap.fields()
            else {
                return None;
            };
            let expected = usize::try_from(*width)
                .ok()?
                .checked_mul(usize::try_from(*height).ok()?)?
                .checked_mul(4)?;
            if expected == 0 || bytes.len() != expected {
                return None;
            }
            // Pixels are ARGB in network byte order.
            let argb: Vec<u8> = bytes
                .iter()
                .filter_map(|byte| match byte {
                    Variant::U8(byte) => Some(*byte),
                    _ => None,
                })
                .collect();
            let rgba = argb
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[a, r, g, b]| [*r, *g, *b, *a])
                .collect();
            Some((*width, *height, rgba))
        })
        .collect();
    candidates.sort_by_key(|(width, ..)| (*width < WANTED_SIZE, (width - WANTED_SIZE).abs()));
    let (width, height, rgba) = candidates.into_iter().next()?;
    Some(Icon::Pixels {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

fn parse_entries<'a>(values: impl Iterator<Item = &'a Variant<'a>>) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = Vec::new();
    for entry in values.filter_map(parse_entry) {
        // Hidden entries can leave separators without anything to separate.
        let redundant = matches!(entries.last(), None | Some(MenuEntry::Separator));
        if entry != MenuEntry::Separator || !redundant {
            entries.push(entry);
        }
    }
    if entries.last() == Some(&MenuEntry::Separator) {
        entries.pop();
    }
    entries
}

fn parse_entry(value: &Variant<'_>) -> Option<MenuEntry> {
    let structure = match value {
        Variant::Variant(value) => return parse_entry(value),
        Variant::Structure(structure) => structure,
        _ => return None,
    };
    let [
        Variant::I32(id),
        Variant::Dict(properties),
        Variant::Array(children),
    ] = structure.fields()
    else {
        return None;
    };
    let property = |name: &str| {
        properties
            .iter()
            .find(|(key, _)| text(key) == Some(name))
            .map(|(_, value)| match value {
                Variant::Variant(value) => &**value,
                value => value,
            })
    };
    let flag = |name| !matches!(property(name), Some(Variant::Bool(false)));
    if !flag("visible") {
        return None;
    }
    if property("type").and_then(text) == Some("separator") {
        return Some(MenuEntry::Separator);
    }
    let checkable = property("toggle-type")
        .and_then(text)
        .is_some_and(|kind| !kind.is_empty());
    Some(MenuEntry::Action {
        id: *id,
        label: strip_mnemonic(property("label").and_then(text).unwrap_or_default()),
        enabled: flag("enabled"),
        checked: checkable.then(|| matches!(property("toggle-state"), Some(Variant::I32(1)))),
        children: parse_entries(children.iter()),
    })
}

/// A single underscore marks the keyboard shortcut; a double one is a real underscore.
fn strip_mnemonic(label: &str) -> String {
    let mut result = String::with_capacity(label.len());
    let mut characters = label.chars();
    while let Some(character) = characters.next() {
        if character == '_' {
            result.extend(characters.next());
        } else {
            result.push(character);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use zbus::{Structure, wire::StructureBuilder};

    use super::*;

    fn entry(
        id: i32,
        properties: &[(&str, Variant<'static>)],
        children: Vec<Variant<'static>>,
    ) -> Variant<'static> {
        let properties: HashMap<String, Variant<'static>> = properties
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.try_clone().unwrap()))
            .collect();
        let structure: Structure<'static> = StructureBuilder::new()
            .add_field(id)
            .add_field(properties)
            .add_field(children)
            .build()
            .unwrap();
        Variant::Structure(structure)
    }

    fn action(id: i32, label: &str) -> MenuEntry {
        MenuEntry::Action {
            id,
            label: label.into(),
            enabled: true,
            checked: None,
            children: Vec::new(),
        }
    }

    #[test]
    fn addresses_accept_every_registration_style() {
        assert_eq!(item_address("/a/b", ":1.5"), ":1.5/a/b");
        assert_eq!(
            item_address("org.app", ":1.5"),
            "org.app/StatusNotifierItem"
        );
        assert_eq!(item_address(":1.9/x", ":1.5"), ":1.9/x");
        assert_eq!(split_address(":1.5/a/b"), (":1.5", "/a/b"));
        assert_eq!(split_address("org.app"), ("org.app", "/StatusNotifierItem"));
    }

    #[test]
    fn registry_drops_all_items_of_a_closed_application() {
        let registry = Registry::default();
        assert!(registry.add(":1.5/a"));
        assert!(!registry.add(":1.5/a"));
        assert!(registry.add(":1.5/b"));
        assert!(registry.add(":1.50/a"));
        assert_eq!(registry.remove_service(":1.5"), [":1.5/a", ":1.5/b"]);
        assert_eq!(registry.addresses(), [":1.50/a"]);
    }

    #[test]
    fn menus_keep_structure_and_skip_hidden_entries() {
        let separator = || entry(9, &[("type", "separator".into())], vec![]);
        let menu = [
            separator(),
            entry(
                1,
                &[("label", "_Open".into())],
                vec![entry(4, &[("label", "Sub".into())], vec![])],
            ),
            separator(),
            entry(
                2,
                &[("label", "Gone".into()), ("visible", false.into())],
                vec![],
            ),
            separator(),
            entry(
                3,
                &[
                    ("label", "Mute".into()),
                    ("enabled", false.into()),
                    ("toggle-type", "checkmark".into()),
                    ("toggle-state", 1.into()),
                ],
                vec![],
            ),
            separator(),
        ];
        let MenuEntry::Action {
            id,
            label,
            enabled,
            checked,
            ..
        } = action(1, "Open")
        else {
            unreachable!()
        };
        assert_eq!(
            parse_entries(menu.iter()),
            [
                MenuEntry::Action {
                    id,
                    label,
                    enabled,
                    checked,
                    children: vec![action(4, "Sub")]
                },
                MenuEntry::Separator,
                MenuEntry::Action {
                    id: 3,
                    label: "Mute".into(),
                    enabled: false,
                    checked: Some(true),
                    children: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn mnemonics_are_removed() {
        assert_eq!(strip_mnemonic("_Quit"), "Quit");
        assert_eq!(strip_mnemonic("a__b_"), "a_b");
    }

    #[test]
    fn pixmaps_are_converted_and_broken_ones_skipped() {
        let pixmaps = Variant::from(vec![
            (1_i32, 1_i32, vec![1_u8, 2, 3, 4]),
            (40, 1, vec![0; 160]),
            (32, 32, vec![0; 3]),
            (-1, 1, vec![]),
        ]);
        let Some(Icon::Pixels { width, .. }) = parse_pixmaps(&pixmaps) else {
            panic!("no icon was found");
        };
        assert_eq!(width, 40);
        assert_eq!(
            parse_pixmaps(&Variant::from(vec![(1_i32, 1_i32, vec![1_u8, 2, 3, 4])])),
            Some(Icon::Pixels {
                width: 1,
                height: 1,
                rgba: vec![2, 3, 4, 1]
            })
        );
    }
}
