# Rillway

Rillway is a Wayland desktop shell in Rust and Slint. Its cyberpunk top bar hangs from the screen edge in three groups without a background in between and shows the local clock, date, and live CPU, memory and graphics card usage, Wi-Fi, Bluetooth, and audio status.

Each part of a usage line is a fifth. Lines turn yellow at 85%. Every graphics card gets its own line, starting with the one used for booting:

- NVIDIA: needs `nvidia-smi`
- AMD: read from the `amdgpu` driver
- Intel: the share of time in which the graphics unit was not idle, because the exact usage is only available to root

A sleeping card shows `OFF` and is not woken up. Lines that do not fit next to the tray and the clock are left out.

On outputs at least 700 pixels wide, the status section on the right shows:

- Ethernet: the icon is lit when a wired connection is up
- Wi-Fi: signal strength when connected, `ON` when disconnected, or `OFF`
- Bluetooth: number of open connections, `ON` when there are none, or `OFF`
- Audio: default output volume, or `MUTE`. Scroll over it to change the volume

Bluetooth status needs BlueZ and `busctl`; audio needs WirePlumber's `wpctl`. A dash means the status is unavailable.

## Desktops

Under Hyprland with a Lua configuration, the left group shows the virtual desktops of its output. Click one to switch to it. Every output owns ten workspaces (1 to 10, 11 to 20, and so on). Desktops 1 to 5 are always shown, 6 to 10 while they are active or have windows. Desktops with windows are cyan. Right-click them for an overview with one row for each desktop, which shows all outputs side by side. Click a row to switch to it. Rest the pointer on one that is not active to see it in miniature. The pictures of its windows need `hyprland-toplevel-export-v1`; without it, and for windows with the `no_screen_share` rule, they appear as locked.

Next to them are the icon and title of the focused window. The icon comes from the application's desktop entry. They only appear on the output that has the focus. Both need an output at least 700 pixels wide.

## Tray

The section left of the CPU shows the tray icons of running applications on outputs at least 700 pixels wide. If there is not enough room, the last slot counts the hidden icons. Icons that need attention are underlined in yellow.

- Left click: open the application, or its menu if it only has one
- Right click: open the menu
- Middle click: the application's secondary action

If another shell already provides the tray service (`org.kde.StatusNotifierWatcher`), Rillway uses it. Otherwise Rillway provides it. Icons come from the application or the icon theme set in GNOME's `org.gnome.desktop.interface icon-theme` setting. The windowed preview has no tray.

## Notifications

The bell between the menu icon and the desktops shows the number of notifications on outputs at least 900 pixels wide and lights up for new ones. Click it to open the notification center, which keeps the last 50 until Rillway stops. Critical ones are marked in yellow.

The `DND` switch turns on "do not disturb". While DankMaterialShell is running, this switches its setting, which silences its popups. Rillway keeps collecting notifications either way.

If another shell already provides the notification service (`org.freedesktop.Notifications`), Rillway reads along on the session bus and shows the same notifications. Dismissing one in Rillway does not affect the other shell. Otherwise Rillway provides the service. It does not show notifications on the screen when they arrive.

Click a notification to run its default action, which usually opens the application, or use the buttons for its other actions. Applications only accept this from the program that provides the service, so next to DankMaterialShell it needs the plugin in `dms-plugin`. Without the plugin, the actions are hidden.

```sh
mkdir -p ~/.config/dms/plugins
cp -r dms-plugin ~/.config/dms/plugins/rillway
dms ipc call plugin-scan scan
dms ipc call plugins enable rillway
```

## Media

While a media player with MPRIS support is running, such as a browser or Spotify, the right group starts with the current title and buttons for the previous title, play or pause, and the next title. Players that are playing come first. While something is playing, `cava` drives a small visualizer in front of the title; without it, a note is shown instead.

Click the visualizer or the title to open the radio, where every player is a station with its own frequency:

- the cover, title and artist, and a slider for the position; live streams show `LIVE` instead of their length
- shuffle, previous, play or pause, next and repeat, as far as the player supports them
- the volume of the default audio output
- all running players; choosing one, in the list or on the dial, pauses the current one and continues the other

Covers with an `https` address, as sent by streaming services, are downloaded with `curl` while the radio is open. The section is left out if there is not enough room next to the tray.

## Overlays

Click a section to open its overlay: the menu icon on the left opens the future app launcher, the clock opens the calendar, the usage lines open the system overlay, and the status section opens the control center. It opens on the output that was clicked. Click the section again, click outside on any output, or press Escape to close it. Overlays and tray menus unfold from the bar and fold back up when closed. The overlays are currently empty.

## Run

Use Rust 1.95 or newer and a Linux Wayland compositor with layer-shell support, such as Hyprland or Sway.

```sh
cargo run --locked
```

Every output gets its own 34-pixel bar at the top, which reserves that space. Bars appear and disappear as outputs are connected and disconnected. Stop Rillway with Ctrl+C in the terminal that launched it.

## Windowed preview

```sh
cargo run --locked -- --preview
```

The panel uses Slint's software renderer. The preview uses the Winit backend with Skia, which tries Vulkan first and then OpenGL. To force OpenGL for the preview:

```sh
SLINT_BACKEND=winit-skia-opengl cargo run --locked -- --preview
```

## Font

The interface uses [Rajdhani](https://fonts.google.com/specimen/Rajdhani), bundled in `ui/fonts` under the [SIL Open Font License](ui/fonts/OFL.txt).
