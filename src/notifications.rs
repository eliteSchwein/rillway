//! Provides the notification service, and collects the notifications of all applications, also
//! while another shell shows them.

use std::{
    collections::HashMap,
    io,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

use chrono::{DateTime, Local};
use slint::{Image, Model, ModelRc, SharedString};
use zbus::{
    Connection, MessageStream, OwnedVariant, Str, Structure, Variant, block_on,
    connection::Builder,
    fdo::{DBusProxy, MonitoringProxy, RequestNameFlags},
    message::{Message, Type},
    object_server::SignalEmitter,
};

use crate::{
    NotificationCenter, NotificationRow, apps::AppIcons, bus::Incoming, icons, launcher, models,
    tray::Icon,
};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Matches the icon size in `notification-center.slint`.
const ICON_SIZE: u32 = 32;
/// Older ones are dropped.
const MAX_ENTRIES: usize = 50;
/// Calls that are never answered would otherwise pile up.
const MAX_PENDING: usize = 32;

/// Reasons why a notification was closed, as defined by the protocol.
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;
const CLOSED_BY_APPLICATION: u32 = 3;

/// The arguments of `Notify`: application, replaced ID, icon, summary, body, actions, hints
/// and timeout.
type NotifyArguments = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, OwnedVariant>,
    i32,
);

/// The action for a click on the notification itself.
const DEFAULT_ACTION: &str = "default";
/// Asks for a text. An extension by KDE that many applications use.
const REPLY_ACTION: &str = "inline-reply";

/// Unless the application asks for another time.
const NORMAL_TIMEOUT: Duration = Duration::from_secs(6);
const LOW_TIMEOUT: Duration = Duration::from_secs(4);
/// Nobody could read them any faster.
const MIN_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a notification stays on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Timeout {
    Never,
    After(Duration),
}

/// Identifies a notification. Every service counts on its own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Key {
    /// The unique bus name of the service that shows it.
    service: String,
    id: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notification {
    application: String,
    icon: Option<Icon>,
    summary: String,
    body: String,
    critical: bool,
    /// Whether a click on the notification itself does something.
    has_default_action: bool,
    /// The other ones.
    actions: Vec<Action>,
    /// Stays after an action was used.
    resident: bool,
    /// Only shown when it arrives, but not kept.
    transient: bool,
    timeout: Timeout,
    /// Shown while the answer is empty.
    reply_hint: String,
    time: DateTime<Local>,
}

#[derive(Clone, Debug, PartialEq)]
struct Action {
    identifier: String,
    label: String,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    Shown(Key, Notification),
    Closed(Key),
    /// The unique bus name of the service whose actions can be used, which is only Rillway's own.
    Invokable(Option<String>),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    /// Tells the application that its notification was dismissed.
    Dismissed(Key),
    /// Contains the identifier of the action.
    Invoke {
        key: Key,
        action: String,
        resident: bool,
    },
    Reply {
        key: Key,
        text: String,
        resident: bool,
    },
    /// The notification was only meant for the screen, and its time is up.
    Expired(Key),
    /// Checks again which program provides the service.
    Refresh,
}

/// Follows all notifications until `publish` returns false.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Clone + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    // Started first, so that it also sees what the service receives right away.
    let publish_notification = publish.clone();
    thread::Builder::new()
        .name("notifications".into())
        .spawn(move || {
            if let Err(error) = watch(publish_notification) {
                eprintln!("rillway: notifications are unavailable: {error}");
            }
        })?;
    thread::Builder::new()
        .name("notification-service".into())
        .spawn(move || {
            if let Err(error) = serve(&requests, publish) {
                eprintln!("rillway: could not provide the notification service: {error}");
            }
        })?;
    let refresh = sender.clone();
    thread::Builder::new()
        .name("notification-owner".into())
        .spawn(move || {
            if let Err(error) = follow_owner(&refresh) {
                eprintln!("rillway: cannot tell who provides notifications: {error}");
            }
        })?;
    Ok(sender)
}

/// Asks to check the owner of the service again whenever it changes. Needs a connection of its
/// own, because dbus-broker does not pass these signals on to monitors.
fn follow_owner(requests: &Sender<Request>) -> zbus::Result<()> {
    let connection = block_on(Connection::session())?;
    let bus = block_on(DBusProxy::new(&connection))?;
    let changes = block_on(bus.receive_name_owner_changed_with_args(&[(0, SERVICE)]))?;
    // It may have changed before.
    if requests.send(Request::Refresh).is_err() {
        return Ok(());
    }
    for _ in Incoming(changes) {
        if requests.send(Request::Refresh).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

/// Reads along on the bus, which works no matter which program provides the service.
fn watch(publish: impl Fn(Update) -> bool) -> zbus::Result<()> {
    let connection = block_on(Connection::session())?;
    let messages = Incoming(MessageStream::from(&connection));
    let rules = [
        format!("type='method_call',interface='{SERVICE}',member='Notify'"),
        // The answers contain the IDs.
        format!("type='method_return',sender='{SERVICE}'"),
        format!("type='signal',interface='{SERVICE}',member='NotificationClosed'"),
    ];
    let rules = rules
        .iter()
        .map(|rule| rule.as_str().try_into())
        .collect::<zbus::Result<Vec<_>>>()?;
    let monitoring = block_on(MonitoringProxy::new(&connection))?;
    block_on(monitoring.become_monitor(&rules, 0))?;

    let mut watcher = Watcher {
        icons: AppIcons::new(),
        pending: Vec::new(),
    };
    for message in messages {
        if let Some(update) = watcher.handle(&message?)
            && !publish(update)
        {
            return Ok(());
        }
    }
    Ok(())
}

struct Watcher {
    icons: AppIcons,
    /// Calls without an answer: the caller, the serial number and the contents.
    pending: Vec<(String, u32, Notification)>,
}

impl Watcher {
    fn handle(&mut self, message: &Message) -> Option<Update> {
        let header = message.header();
        let sender = header.sender()?.to_string();
        match message.message_type() {
            Type::MethodCall => {
                let arguments = message.body().deserialize::<NotifyArguments>().ok()?;
                let notification = self.read(arguments);
                if self.pending.len() == MAX_PENDING {
                    self.pending.remove(0);
                }
                let serial = message.primary_header().serial_num().get();
                self.pending.push((sender, serial, notification));
                None
            }
            Type::MethodReturn => {
                let caller = header.destination()?.to_string();
                let serial = header.reply_serial()?.get();
                let index = self
                    .pending
                    .iter()
                    .position(|(sender, call, _)| *sender == caller && *call == serial)?;
                let (.., notification) = self.pending.remove(index);
                let id = message.body().deserialize::<u32>().ok()?;
                Some(Update::Shown(
                    Key {
                        service: sender,
                        id,
                    },
                    notification,
                ))
            }
            Type::Signal => {
                let (id, reason) = message.body().deserialize::<(u32, u32)>().ok()?;
                // Those that only timed out stay in the list.
                [DISMISSED, CLOSED_BY_APPLICATION]
                    .contains(&reason)
                    .then_some(Update::Closed(Key {
                        service: sender,
                        id,
                    }))
            }
            Type::Error => None,
        }
    }

    fn read(&mut self, arguments: NotifyArguments) -> Notification {
        let (application, _, icon, summary, body, actions, hints, timeout) = arguments;
        let text = |key| hint::<Str>(&hints, key).map(|text| text.to_string());
        let icon = ["image-data", "image_data", "icon_data"]
            .into_iter()
            .find_map(|key| parse_image(hints.get(key)?))
            .or_else(|| {
                [text("image-path"), text("image_path"), Some(icon)]
                    .into_iter()
                    .flatten()
                    .chain(text("desktop-entry").and_then(|entry| self.app_icon(&entry)))
                    .chain(self.app_icon(&application))
                    .find_map(|name| self.icons.find_name(name.trim_start_matches("file://")))
                    .map(Icon::File)
            });
        let (has_default_action, actions) = parse_actions(&actions);
        let urgency = hint::<u8>(&hints, "urgency");
        Notification {
            application,
            icon,
            summary: plain_text(&summary),
            body: plain_text(&body),
            critical: urgency == Some(2),
            has_default_action,
            actions,
            resident: hint(&hints, "resident") == Some(true),
            transient: hint(&hints, "transient") == Some(true),
            timeout: read_timeout(timeout, urgency),
            reply_hint: text("x-kde-reply-placeholder-text")
                .unwrap_or_else(|| "Write an answer".into()),
            time: Local::now(),
        }
    }

    fn app_icon(&mut self, application: &str) -> Option<String> {
        let path = self.icons.find(application)?;
        Some(path.to_str()?.to_owned())
    }
}

/// `milliseconds` is negative if the application leaves it to the service, and zero for never.
fn read_timeout(milliseconds: i32, urgency: Option<u8>) -> Timeout {
    match (urgency, u64::try_from(milliseconds)) {
        (Some(2), _) | (_, Ok(0)) => Timeout::Never,
        (_, Ok(time)) => Timeout::After(Duration::from_millis(time).max(MIN_TIMEOUT)),
        (Some(0), Err(_)) => Timeout::After(LOW_TIMEOUT),
        (_, Err(_)) => Timeout::After(NORMAL_TIMEOUT),
    }
}

fn hint<'a, T: TryFrom<&'a Variant<'a>>>(
    hints: &'a HashMap<String, OwnedVariant>,
    key: &str,
) -> Option<T> {
    T::try_from(hints.get(key)?).ok()
}

/// Identifiers and labels alternate. Returns whether there is a default action, and the others.
fn parse_actions(actions: &[String]) -> (bool, Vec<Action>) {
    let (pairs, _) = actions.as_chunks::<2>();
    let others = pairs
        .iter()
        .filter(|[identifier, _]| identifier != DEFAULT_ACTION)
        .map(|[identifier, label]| Action {
            identifier: identifier.clone(),
            label: if label.trim().is_empty() {
                if identifier == REPLY_ACTION {
                    "Reply".into()
                } else {
                    identifier.clone()
                }
            } else {
                label.trim().to_owned()
            },
        })
        .collect();
    let has_default = pairs
        .iter()
        .any(|[identifier, _]| identifier == DEFAULT_ACTION);
    (has_default, others)
}

/// Reads an image that was sent as raw pixels.
fn parse_image(value: &Variant<'_>) -> Option<Icon> {
    let image: Structure<'_> = value.try_clone().ok()?.try_into().ok()?;
    let (width, height, stride, _, depth, channels, bytes) =
        <(i32, i32, i32, bool, i32, i32, Vec<u8>)>::try_from(image).ok()?;
    let [width, height, stride, channels] =
        [width, height, stride, channels].map(|number| usize::try_from(number).unwrap_or(0));
    if depth != 8 || !(3..=4).contains(&channels) || width == 0 || height == 0 {
        return None;
    }
    let row_length = width.checked_mul(channels)?;
    // The last row may lack the padding.
    let needed = stride.checked_mul(height - 1)?.checked_add(row_length)?;
    if stride < row_length || bytes.len() < needed {
        return None;
    }
    let rgba = bytes
        .chunks(stride)
        .take(height)
        .flat_map(|row| row[..row_length].chunks_exact(channels))
        .flat_map(|pixel| {
            [
                pixel[0],
                pixel[1],
                pixel[2],
                pixel.get(3).copied().unwrap_or(255),
            ]
        })
        .collect();
    Some(Icon::Pixels {
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        rgba,
    })
}

/// Removes the markup that the protocol allows. Anything else in angle brackets is text.
fn plain_text(text: &str) -> String {
    const TAGS: [&str; 6] = ["b", "i", "u", "a", "img", "br"];
    let mut plain = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let (before, tagged) = rest.split_at(start);
        plain.push_str(before);
        let tag = tagged.find('>').map(|end| &tagged[1..end]).filter(|tag| {
            let name = tag.trim_start_matches('/');
            let end = name.find([' ', '/']).unwrap_or(name.len());
            TAGS.iter()
                .any(|known| name[..end].eq_ignore_ascii_case(known))
        });
        if let Some(tag) = tag {
            if tag.to_ascii_lowercase().starts_with("br") {
                plain.push('\n');
            }
            rest = &tagged[tag.len() + 2..];
        } else {
            plain.push('<');
            rest = &tagged[1..];
        }
    }
    plain.push_str(rest);
    // The ampersand comes last, so that nothing is replaced twice.
    [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ]
    .into_iter()
    .fold(plain, |text, (entity, character)| {
        text.replace(entity, character)
    })
    .trim()
    .to_owned()
}

/// Provides the service as soon as no other program does, and handles requests.
fn serve(requests: &Receiver<Request>, publish: impl Fn(Update) -> bool) -> zbus::Result<()> {
    let connection = Builder::session().serve_at(PATH, Service::default());
    let connection = block_on(connection.build())?;
    // Takes over from other shells that allow it, or else waits in line until they quit.
    block_on(connection.request_name_with_flags(SERVICE, RequestNameFlags::REPLACE_EXISTING))?;
    let own_name = connection.unique_name().map(ToString::to_string);
    let bus = block_on(DBusProxy::new(&connection))?;
    let owner = || {
        let owner = block_on(bus.get_name_owner(SERVICE.try_into().ok()?)).ok()?;
        Some(owner.to_string())
    };
    let publish_invokable = || {
        publish(Update::Invokable(
            owner().filter(|owner| Some(owner) == own_name.as_ref()),
        ))
    };
    if !publish_invokable() {
        return Ok(());
    }
    let emit_closed = |id: u32, reason: u32| {
        block_on(connection.emit_signal(
            None::<&str>,
            PATH,
            SERVICE,
            "NotificationClosed",
            &(id, reason),
        ))
    };
    for request in requests {
        match request {
            // Other services manage their notifications themselves.
            Request::Dismissed(key) => {
                if Some(&key.service) == own_name.as_ref() {
                    emit_closed(key.id, DISMISSED)?;
                }
            }
            Request::Expired(key) => {
                if Some(&key.service) == own_name.as_ref() {
                    emit_closed(key.id, EXPIRED)?;
                }
            }
            Request::Reply {
                key,
                text,
                resident,
            } => {
                if Some(&key.service) == own_name.as_ref() && owner() == own_name {
                    block_on(connection.emit_signal(
                        None::<&str>,
                        PATH,
                        SERVICE,
                        "NotificationReplied",
                        &(key.id, text),
                    ))?;
                    if !resident {
                        emit_closed(key.id, DISMISSED)?;
                    }
                } else {
                    eprintln!("rillway: the notification belongs to another service");
                }
            }
            Request::Invoke {
                key,
                action,
                resident,
            } => {
                // Applications ignore actions from any other program.
                if Some(&key.service) == own_name.as_ref() && owner() == own_name {
                    block_on(connection.emit_signal(
                        None::<&str>,
                        PATH,
                        SERVICE,
                        "ActionInvoked",
                        &(key.id, action),
                    ))?;
                    if !resident {
                        emit_closed(key.id, DISMISSED)?;
                    }
                } else {
                    eprintln!("rillway: the notification belongs to another service");
                }
            }
            Request::Refresh => {
                if !publish_invokable() {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// Only hands out IDs, because the contents are read from the bus in any case.
#[derive(Default)]
struct Service {
    last_id: u32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Service {
    #[expect(
        clippy::too_many_arguments,
        reason = "they are defined by the protocol"
    )]
    fn notify(
        &mut self,
        _application: &str,
        replaced: u32,
        _icon: &str,
        _summary: &str,
        _body: &str,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedVariant>,
        _timeout: i32,
    ) -> u32 {
        if replaced > 0 {
            return replaced;
        }
        // Zero is not a valid ID.
        self.last_id = self.last_id.checked_add(1).unwrap_or(1);
        self.last_id
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        Self::notification_closed(&emitter, id, CLOSED_BY_APPLICATION).await?;
        Ok(())
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "icon-static",
            "inline-reply",
            "persistence",
        ]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("Rillway", "Rillway", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn notification_replied(
        emitter: &SignalEmitter<'_>,
        id: u32,
        text: &str,
    ) -> zbus::Result<()>;
}

/// The list in the notification center, newest first.
#[derive(Default)]
pub(crate) struct History {
    entries: Vec<Rc<Entry>>,
    unread: usize,
    /// How many are marked as new, which they stay until the center is opened again.
    marked: usize,
    /// The service whose actions can be used.
    invokable: Option<String>,
}

/// A notification that is ready to be shown.
pub(crate) struct Entry {
    pub(crate) key: Key,
    notification: Notification,
    image: Option<Image>,
}

/// What happens after an action was chosen.
#[derive(Debug, PartialEq)]
pub(crate) enum Invocation {
    /// Tells the application.
    Request(Request),
    /// Asks the user for a text first.
    Reply,
}

impl Entry {
    pub(crate) fn is_critical(&self) -> bool {
        self.notification.critical
    }

    pub(crate) fn is_transient(&self) -> bool {
        self.notification.transient
    }

    pub(crate) fn is_resident(&self) -> bool {
        self.notification.resident
    }

    pub(crate) fn timeout(&self) -> Timeout {
        self.notification.timeout
    }

    #[cfg(test)]
    pub(crate) fn summary(&self) -> &str {
        &self.notification.summary
    }

    /// Runs an action, or the default action for `None`.
    pub(crate) fn invoke(&self, action: Option<usize>) -> Option<Invocation> {
        let action = match action {
            Some(action) => &self.notification.actions.get(action)?.identifier,
            None => DEFAULT_ACTION,
        };
        Some(if action == REPLY_ACTION {
            Invocation::Reply
        } else {
            Invocation::Request(Request::Invoke {
                key: self.key.clone(),
                action: action.to_owned(),
                resident: self.is_resident(),
            })
        })
    }
}

/// An answer that is being written.
pub(crate) struct Reply {
    entry: Rc<Entry>,
    text: String,
}

impl Reply {
    pub(crate) fn new(entry: Rc<Entry>) -> Self {
        Self {
            entry,
            text: String::new(),
        }
    }

    pub(crate) fn key(&self) -> &Key {
        &self.entry.key
    }

    pub(crate) fn edit(&mut self, key: &launcher::Key) {
        key.edit(&mut self.text);
    }

    /// Returns `None` while there is nothing to send.
    pub(crate) fn request(&self) -> Option<Request> {
        let text = self.text.trim();
        (!text.is_empty()).then(|| Request::Reply {
            key: self.key().clone(),
            text: text.to_owned(),
            resident: self.entry.is_resident(),
        })
    }
}

/// Returns the rows for a list of notifications, each with whether it is new. It reuses those
/// in `current`, so that they stay hovered.
pub(crate) fn update_rows<'a>(
    current: ModelRc<NotificationRow>,
    entries: impl Iterator<Item = (&'a Entry, bool)>,
    history: &History,
    reply: Option<&Reply>,
) -> ModelRc<NotificationRow> {
    let today = Local::now().date_naive();
    let rows = entries
        .enumerate()
        .map(|(index, (entry, is_new))| {
            let notification = &entry.notification;
            let format = if notification.time.date_naive() == today {
                "%H:%M"
            } else {
                "%d-%m %H:%M"
            };
            let can_invoke = history.is_own(entry);
            let actions = notification
                .actions
                .iter()
                .filter(|_| can_invoke)
                .map(|action| SharedString::from(action.label.to_uppercase()))
                .collect();
            let old = current.row_data(index).unwrap_or_default();
            let reply = reply.filter(|reply| *reply.key() == entry.key);
            NotificationRow {
                can_open: can_invoke && notification.has_default_action,
                actions: models::update(old.actions, actions),
                replying: reply.is_some(),
                draft: reply.map_or("", |reply| &reply.text).into(),
                reply_hint: notification.reply_hint.as_str().into(),
                application: notification.application.to_uppercase().into(),
                summary: notification.summary.as_str().into(),
                body: notification.body.as_str().into(),
                time: notification.time.format(format).to_string().into(),
                critical: notification.critical,
                is_new,
                has_icon: entry.image.is_some(),
                icon: entry.image.clone().unwrap_or_default(),
            }
        })
        .collect();
    models::update(current, rows)
}

impl History {
    /// Returns the notification if it was just sent. `scale` is the highest one of all outputs.
    pub(crate) fn apply(&mut self, update: Update, scale: u32) -> Option<Rc<Entry>> {
        match update {
            Update::Shown(key, notification) => {
                // Applications update their notifications by sending them again.
                self.remove(&key);
                let image = notification
                    .icon
                    .as_ref()
                    .and_then(|icon| icons::load(icon, ICON_SIZE * scale));
                let entry = Rc::new(Entry {
                    key,
                    notification,
                    image,
                });
                if entry.is_transient() {
                    return Some(entry);
                }
                self.entries.insert(0, entry.clone());
                self.entries.truncate(MAX_ENTRIES);
                self.unread = (self.unread + 1).min(self.entries.len());
                self.marked = (self.marked + 1).min(self.entries.len());
                return Some(entry);
            }
            Update::Closed(key) => self.remove(&key),
            Update::Invokable(service) => self.invokable = service,
        }
        None
    }

    /// Whether Rillway itself provides the service for this notification.
    pub(crate) fn is_own(&self, entry: &Entry) -> bool {
        self.invokable.as_ref() == Some(&entry.key.service)
    }

    pub(crate) fn get(&self, index: usize) -> Option<Rc<Entry>> {
        self.entries.get(index).cloned()
    }

    pub(crate) fn remove(&mut self, key: &Key) {
        if let Some(index) = self.entries.iter().position(|entry| entry.key == *key) {
            self.dismiss(index);
        }
    }

    /// Returns the key of the removed notification.
    pub(crate) fn dismiss(&mut self, index: usize) -> Option<Key> {
        if index >= self.entries.len() {
            return None;
        }
        // Those are always the newest.
        for count in [&mut self.unread, &mut self.marked] {
            if index < *count {
                *count -= 1;
            }
        }
        Some(self.entries.remove(index).key.clone())
    }

    /// Returns the keys of the removed notifications.
    pub(crate) fn clear(&mut self) -> Vec<Key> {
        self.unread = 0;
        self.marked = 0;
        self.entries
            .drain(..)
            .map(|entry| entry.key.clone())
            .collect()
    }

    /// Marks what has arrived since the last time. Called when the center opens.
    pub(crate) fn open(&mut self) {
        self.marked = self.unread;
        self.unread = 0;
    }

    /// Called for notifications that arrive while the center is open.
    pub(crate) fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub(crate) fn count(&self) -> i32 {
        // Limited by `MAX_ENTRIES`.
        self.entries.len() as i32
    }

    pub(crate) fn unread(&self) -> i32 {
        self.unread as i32
    }

    pub(crate) fn show(&self, center: &NotificationCenter, reply: Option<&Reply>) {
        // Limited by `MAX_ENTRIES`.
        center.set_new_count(self.marked as i32);
        let entries = self.entries.iter().enumerate();
        center.set_notifications(update_rows(
            center.get_notifications(),
            entries.map(|(index, entry)| (&**entry, index < self.marked)),
            self,
            reply,
        ));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn shown(id: u32, summary: &str) -> Update {
        Update::Shown(
            Key {
                service: ":1.5".into(),
                id,
            },
            Notification {
                application: "Mail".into(),
                icon: None,
                summary: summary.into(),
                body: "A longer text that needs more than one line to be shown completely".into(),
                critical: false,
                has_default_action: false,
                actions: Vec::new(),
                resident: false,
                transient: false,
                timeout: Timeout::Never,
                reply_hint: "Write an answer".into(),
                time: Local::now(),
            },
        )
    }

    pub(crate) fn entry(id: u32, summary: &str, timeout: Timeout) -> Rc<Entry> {
        let Update::Shown(key, mut notification) = shown(id, summary) else {
            unreachable!();
        };
        notification.timeout = timeout;
        Rc::new(Entry {
            key,
            notification,
            image: None,
        })
    }

    /// A notification with a default action and three others, which can be used. The last one
    /// is the answer.
    pub(crate) fn history_with_actions() -> History {
        let mut history = History::default();
        let Update::Shown(key, mut notification) = shown(7, "Hello") else {
            unreachable!();
        };
        history.apply(Update::Invokable(Some(key.service.clone())), 1);
        let actions = [
            "default",
            "Open",
            "yes",
            "Accept",
            "no",
            "Decline",
            REPLY_ACTION,
            "",
        ]
        .map(String::from);
        (notification.has_default_action, notification.actions) = parse_actions(&actions);
        history.apply(Update::Shown(key, notification), 1);
        history
    }

    fn summaries(history: &History) -> Vec<&str> {
        history
            .entries
            .iter()
            .map(|entry| entry.notification.summary.as_str())
            .collect()
    }

    fn watcher() -> Watcher {
        Watcher {
            icons: AppIcons::new(),
            pending: Vec::new(),
        }
    }

    fn arguments(hints: HashMap<String, OwnedVariant>) -> NotifyArguments {
        let text = String::from;
        (
            text("no such application"),
            0,
            String::new(),
            text("<b>Hi</b>"),
            text("1 &lt; 2"),
            Vec::new(),
            hints,
            -1,
        )
    }

    #[test]
    fn markup_is_removed_but_other_text_stays() {
        for (text, expected) in [
            ("<b>bold</b> and <a href=\"x\">link</a>", "bold and link"),
            ("I <3 this > that", "I <3 this > that"),
            ("one<br/>two", "one\ntwo"),
            ("&lt;b&gt; &amp;lt; &quot;", "<b> &lt; \""),
            ("<unknown> tag", "<unknown> tag"),
            ("open <b", "open <b"),
            (" ü<i>ö</i> ", "üö"),
        ] {
            assert_eq!(plain_text(text), expected);
        }
    }

    #[test]
    fn answers_supply_the_id() -> zbus::Result<()> {
        let mut watcher = watcher();
        let call = Message::method_call(PATH, "Notify")
            .sender(":1.7")
            .interface(SERVICE)
            .build(&arguments(HashMap::new()))?;
        assert_eq!(watcher.handle(&call), None);

        let other = Message::method_return(&call.header())
            .sender(":1.5")
            .destination(":1.8")
            .build(&3_u32)?;
        assert_eq!(watcher.handle(&other), None);

        let answer = Message::method_return(&call.header())
            .sender(":1.5")
            .build(&42_u32)?;
        let Some(Update::Shown(key, notification)) = watcher.handle(&answer) else {
            panic!("the notification is missing");
        };
        assert_eq!((key.service.as_str(), key.id), (":1.5", 42));
        assert_eq!(notification.summary, "Hi");
        assert_eq!(notification.body, "1 < 2");
        assert!(watcher.pending.is_empty());

        let closed = |reason: u32| -> zbus::Result<Message> {
            Message::signal(PATH, SERVICE, "NotificationClosed")
                .sender(":1.5")
                .build(&(42_u32, reason))
        };
        assert_eq!(watcher.handle(&closed(1)?), None);
        assert_eq!(watcher.handle(&closed(2)?), Some(Update::Closed(key)));
        Ok(())
    }

    #[test]
    fn actions_are_read() {
        let read = |actions: &[&str]| {
            let actions: Vec<_> = actions.iter().map(ToString::to_string).collect();
            let (has_default, others) = parse_actions(&actions);
            let labels: Vec<_> = others.into_iter().map(|action| action.label).collect();
            (has_default, labels)
        };
        assert_eq!(read(&[]), (false, vec![]));
        // The last one lacks its label.
        assert_eq!(
            read(&["a", " One ", "default", "", "b", "", "c"]),
            (true, vec!["One".into(), "b".into()])
        );
        assert_eq!(read(&["inline-reply", ""]), (false, vec!["Reply".into()]));
    }

    #[test]
    fn actions_belong_to_their_notification() {
        let history = history_with_actions();
        let entry = history.get(0).unwrap();
        let identifier = |action| match entry.invoke(action) {
            Some(Invocation::Request(Request::Invoke { key, action, .. })) => {
                Some((key.id, action))
            }
            _ => None,
        };
        assert_eq!(identifier(None), Some((7, "default".into())));
        assert_eq!(identifier(Some(1)), Some((7, "no".into())));
        assert_eq!(entry.invoke(Some(2)), Some(Invocation::Reply));
        assert_eq!(entry.invoke(Some(3)), None);
        assert!(history.get(1).is_none());
    }

    #[test]
    fn answers_are_edited_and_sent() {
        let history = history_with_actions();
        let mut reply = Reply::new(history.get(0).unwrap());
        assert_eq!(reply.request(), None);
        reply.edit(&launcher::Key::Text(" on my ways".into()));
        reply.edit(&launcher::Key::DeleteCharacter);
        assert_eq!(
            reply.request(),
            Some(Request::Reply {
                key: reply.key().clone(),
                text: "on my way".into(),
                resident: false,
            })
        );
        reply.edit(&launcher::Key::DeleteAll);
        assert_eq!(reply.request(), None);
    }

    #[test]
    fn applications_choose_how_long_they_are_shown() {
        let after = |seconds| Timeout::After(Duration::from_secs(seconds));
        for (time, urgency, expected) in [
            (-1, None, after(6)),
            (-1, Some(0), after(4)),
            (0, Some(1), Timeout::Never),
            (10_000, Some(1), after(10)),
            (100, None, after(2)),
            (10_000, Some(2), Timeout::Never),
        ] {
            assert_eq!(read_timeout(time, urgency), expected, "{time} {urgency:?}");
        }
    }

    #[test]
    fn transient_ones_are_not_kept() {
        let mut history = History::default();
        let Update::Shown(key, mut notification) = shown(1, "Volume") else {
            unreachable!();
        };
        notification.transient = true;
        assert!(history.apply(Update::Shown(key, notification), 1).is_some());
        assert_eq!((history.count(), history.unread()), (0, 0));
    }

    #[test]
    fn hints_are_respected() {
        let read = |key: &str, value: Variant<'_>| {
            let hints = HashMap::from([(key.to_owned(), value.try_to_owned().unwrap())]);
            watcher().read(arguments(hints))
        };
        assert!(read("transient", true.into()).transient);
        assert!(read("urgency", 2_u8.into()).critical);
        assert!(!read("urgency", 1_u8.into()).critical);

        // Two rows with one pixel each, and padding only after the first.
        let image = (1, 2, 4, false, 8, 3, vec![1_u8, 2, 3, 0, 4, 5, 6]);
        assert_eq!(
            read("image-data", Structure::from(image).into()).icon,
            Some(Icon::Pixels {
                width: 1,
                height: 2,
                rgba: vec![1, 2, 3, 255, 4, 5, 6, 255]
            })
        );
        let truncated = (1, 2, 4, false, 8, 3, vec![1_u8, 2, 3, 0, 4]);
        assert_eq!(
            read("image-data", Structure::from(truncated).into()).icon,
            None
        );
    }

    #[test]
    fn history_counts_what_was_not_seen() {
        let mut history = History::default();
        history.apply(shown(1, "one"), 1);
        history.apply(shown(2, "two"), 1);
        assert_eq!(summaries(&history), ["two", "one"]);
        assert_eq!(history.unread(), 2);

        history.open();
        assert_eq!((history.unread(), history.marked), (0, 2));
        history.apply(shown(1, "one again"), 1);
        assert_eq!(summaries(&history), ["one again", "two"]);
        assert_eq!((history.count(), history.unread()), (2, 1));
        // Opened again, only that one is new.
        history.open();
        assert_eq!((history.unread(), history.marked), (0, 1));
        history.apply(shown(1, "one more time"), 1);

        // Dismissing one that was seen does not change the number.
        assert_eq!(history.dismiss(1).map(|key| key.id), Some(2));
        assert_eq!(history.unread(), 1);
        assert_eq!(history.dismiss(5), None);
        history.apply(
            Update::Closed(Key {
                service: ":1.5".into(),
                id: 1,
            }),
            1,
        );
        assert_eq!((history.entries.len(), history.unread()), (0, 0));

        for id in 0..60 {
            history.apply(shown(id, "many"), 1);
        }
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        assert_eq!(history.clear().len(), MAX_ENTRIES);
        assert_eq!(history.unread(), 0);
    }
}
