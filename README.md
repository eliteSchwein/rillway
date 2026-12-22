# Rillway

Rillway is a Wayland desktop shell in Rust and Slint. Its cyberpunk top bar hangs from the screen edge without a background and shows the local clock, date, and live CPU and memory usage, Wi-Fi, Bluetooth, and audio status.

The CPU graph shows the last 20 seconds. Each RAM cell is a tenth of the memory. Both turn yellow at 85%.

On outputs at least 1300 pixels wide, the right-hand plate shows:

- Network: `LAN` when a wired connection is up. Otherwise Wi-Fi: signal strength when connected, `ON` when disconnected, or `OFF`
- Bluetooth: number of open connections, `ON` when there are none, or `OFF`
- Audio: default output volume, or `MUTE`. Scroll over it to change the volume

Bluetooth status needs BlueZ and `busctl`; audio needs WirePlumber's `wpctl`. A dash means the status is unavailable.

## Tray

The plate left of the CPU shows the tray icons of running applications on outputs at least 860 pixels wide. If there is not enough room, the last slot counts the hidden icons. Icons that need attention are underlined in yellow.

- Left click: open the application, or its menu if it only has one
- Right click: open the menu
- Middle click: the application's secondary action

If another shell already provides the tray service (`org.kde.StatusNotifierWatcher`), Rillway uses it. Otherwise Rillway provides it. Icons come from the application or the icon theme set in GNOME's `org.gnome.desktop.interface icon-theme` setting. The windowed preview has no tray.

## Control center

Click the plates on the right to open the control center, or the clock on outputs narrower than 860 pixels. Click outside it or press Escape to close it. It is currently an empty window.

## Run

Use Rust 1.95 or newer and a Linux Wayland compositor with layer-shell support, such as Hyprland or Sway.

```sh
cargo run --locked
```

The compositor places the 34-pixel bar at the top of its chosen output and reserves that space for it. Stop the bar with Ctrl+C in the terminal that launched it.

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
