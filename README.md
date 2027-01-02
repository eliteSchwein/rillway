# Rillway

Rillway is a Wayland desktop shell in Rust and Slint. Its cyberpunk top bar hangs from the screen edge in three groups without a background in between and shows the local clock, date, and live CPU, memory and graphics card usage, Wi-Fi, Bluetooth, and audio status.

Each part of a usage line is a fifth. Lines turn yellow at 85%. Every graphics card gets its own line, starting with the one used for booting:

- NVIDIA: needs `nvidia-smi`
- AMD: read from the `amdgpu` driver
- Intel: the share of time in which the graphics unit was not idle, because the exact usage is only available to root

A sleeping card shows `OFF` and is not woken up. Lines that do not fit next to the tray and the clock are left out.

Laptops also get a battery line at the right edge of the System element, with a bolt while it charges. It turns yellow at 20% and has priority over the other lines. Several batteries, as in some ThinkPads, are added up by their size when their capacities are available.

On outputs at least 700 pixels wide, the status section on the right shows:

- Privacy filter: a lit, crossed-out eye while screen-share privacy is on, and a dim eye while it is off or the rule is unavailable
- Idle inhibitor: a cup while Rillway keeps the computer awake
- VPN: a lock while a VPN is connected, whichever program started it. Recognizes WireGuard and TUN interfaces, as used by OpenVPN and Tailscale
- Ethernet: lit when a wired connection is up. Only shown while there is a port, including plugged-in USB adapters
- Wi-Fi: signal strength when connected; the symbol is crossed out when it is turned off
- Bluetooth: number of open connections, if there are any; the symbol is crossed out when it is turned off
- Audio: default output volume, or `MUTE`. Scroll over it to change the volume

While there is something to tell, one more section appears to the right of it. It is left out if there is not enough room:

- red symbols for a microphone, a camera or the screen while an application uses them
- the number of available package updates

The optional KDE Connect element sits between System usage and Control Center. Turn it on in Bar settings when KDE Connect is installed (`kdeconnect-cli`). It shows a battery meter for the connected device. The popup shows paired devices, battery and charging status, cellular signal and network, and notification counts when the device reports them. Ring, Ping, Send Clipboard, Browse Files and Share File appear for connected devices with the corresponding plugins enabled. Browse Files opens Dolphin. Share File opens the system file chooser. Use Add Device to look for nearby devices and pair from the popup.

Bluetooth status needs BlueZ and `busctl`; audio needs WirePlumber's `wpctl`. A dash means the status is unavailable.

## Desktops

Under Hyprland with a Lua configuration, the left group shows the virtual desktops of its output. Click one to switch to it. Every output owns ten workspaces (1 to 10, 11 to 20, and so on). Desktops 1 to 5 are always shown, 6 to 10 while they are active or have windows. Desktops with windows are cyan. Right-click them for an overview with one row for each desktop, which shows all outputs side by side. Click a row to switch to it. Rest the pointer on one that is not active to see it in miniature. The pictures of its windows need `hyprland-toplevel-export-v1`; without it, and for windows with the `no_screen_share` rule, they appear as locked.

Next to them are the icon and title of the focused window. The icon comes from the application's desktop entry. They only appear on the output that has the focus. Both need an output at least 700 pixels wide.

## Tray

The section left of the CPU shows the tray icons of running applications on outputs at least 700 pixels wide. The eye in the menu of an icon (right click) hides it. Hidden icons, and those without enough room, are behind the arrow that then appears on the right of the others; the eye in their menu brings them back. Icons that need attention are underlined in yellow, and so is the arrow for hidden ones.

- Left click: open the application, or its menu if it only has one
- Right click: open the menu
- Middle click: the application's secondary action

If another shell already provides the tray service (`org.kde.StatusNotifierWatcher`), Rillway uses it. Otherwise Rillway provides it. Icons come from the application or the icon theme set in GNOME's `org.gnome.desktop.interface icon-theme` setting. The windowed preview has no tray.

## Notifications

The bell between the menu icon and the desktops shows the number of notifications on outputs at least 900 pixels wide and lights up for new ones. Click it to open the notification center, which keeps the last 50 until Rillway stops. Critical ones are marked in yellow.

The `DND` switch turns on "do not disturb". Rillway keeps collecting notifications, and the bell is red and crossed out. It is off again after a restart.

New notifications appear at the top left of the focused monitor, below the bell, up to four at a time, and stay for six seconds or as long as the application asks. The line at the bottom shows the remaining time. It stops while the pointer is on one of them. Critical ones stay until they are closed. While `DND` is on, only critical ones appear.

Click a notification to run its default action, which usually opens the application, or use the buttons for its other actions. If the application accepts answers, its button opens a text field: Enter sends the text, and Escape or a click elsewhere cancels. All of this also works later in the notification center. The cross dismisses a notification.

Rillway provides the notification service (`org.freedesktop.Notifications`). If another shell already does and does not give it up, Rillway takes over as soon as that shell quits. Until then it reads along on the session bus: the notification center shows the same notifications, but without their buttons, because applications only accept actions from the program that provides the service. To prevent that, start Rillway first. Dismissing a notification does not affect the other shell.

## Media

While a media player with MPRIS support is running, such as a browser or Spotify, the right group starts with the current title and buttons for the previous title, play or pause, and the next title. Players that are playing come first, unless another one was chosen in the radio. While it is playing, `cava` drives a small visualizer in front of the title, which only reacts to the sound of this player. This needs PipeWire with `pw-dump` and `pw-link`; without `cava`, a note is shown instead.

Click the visualizer or the title to open the radio, where every player is a station with its own frequency:

- the cover, and next to it the title and artist in front of a large visualizer; a slider for the position; live streams show `LIVE` instead of their length
- shuffle, previous, play or pause, next and repeat, as far as the player supports them
- the volume inside the player, so that both always show the same. For browsers and players that do not offer this, it is the volume of their sound, through `pactl`, which is unavailable while they have none. A click on the speaker mutes the sound
- all running players; choosing one, in the list or on the dial, only changes which one is shown and controlled. All of them keep playing

Covers with an `https` address, as sent by streaming services, are downloaded with `curl` while the radio is open. The section is left out if there is not enough room next to the tray.

## Control center

Click the status section or run `rillway control-center`:

- Network, Bluetooth, audio output, microphone and VPN: the block with the symbol turns Wi-Fi or Bluetooth on or off, or mutes the sound. For VPNs, it disconnects all of them, or connects the one that was used last. The rest of the button opens a menu below it:
  - Network: the wired connection and Wi-Fi networks. Click one to connect or disconnect. Rillway looks for networks every 15 seconds while the control center is open, and right away with `SCAN`. New networks ask for their password, which NetworkManager saves if it was right. Networks that also need a user name have to be set up elsewhere. The bin of a saved network deletes its settings and password after a second click
  - Bluetooth: connect or disconnect paired devices. Opening the menu searches for new devices that are in pairing mode for 30 seconds, and `SCAN` searches again. Closing it ends the search. Click a device to pair and connect it. If there is a code, the menu asks to compare or type it. The bin of a paired device ends the pairing after a second click
  - Output and microphone: choose the device to use. Every device has its own volume, also while it is not in use. Needs `pactl`
  - VPN: connect or disconnect the VPNs that are set up in NetworkManager
- Night light: warm colors at 3500 K, needs a running `hyprsunset`
- Idle inhibitor: keeps programs such as `hypridle` from locking the screen or suspending, until it is turned off or Rillway ends
- Privacy filter: toggles the Hyprland screen-share rule exposed as `screensharePrivacy` by `configs.rules`
- Background blur: toggles Hyprland's window blur from the Control Center
- Color picker: freezes all monitors and enlarges what is under the pointer. A click copies the color as `#RRGGBB`, a right click or Escape cancels. The last color stays visible in the button
- The volume of the audio output and the microphone
- Lock, log out, suspend, restart and shut down. Logging out, restarting and shutting down need a second click within three seconds

Networks need NetworkManager and Bluetooth needs BlueZ.

Open **Control Center → Network** and click the share symbol of a saved Wi-Fi network to display its QR code or copy the name, password, and connection details. Profiles outside the scan results appear under **Saved Wi-Fi**. Sharing supports open networks and WPA/WPA2/WPA3 Personal. NetworkManager must be able to return the saved password for a protected network. Rillway keeps copied Wi-Fi details out of its clipboard history.

## Lock screen

`loginctl lock-session`, the button in the control center and `rillway lock` lock all monitors. The desktop tilts and comes apart into its layers: the wallpaper, each window, and the bar. Unlocking puts it together again. Lights run along the grid behind them. The windows are shown as they were when the screen was locked. Those with the `no_screen_share` rule, or all of them with `window-pictures = false`, appear as locked. The picture next to your name is `~/.face` or the one from AccountsService. The page `Lock screen` in the settings, or `picture` in the configuration, replaces it with any JPEG, PNG or WebP image. Photos are cut to a square; images with transparency, such as logos, are shown as a whole.

- Enter checks the password, Escape or Ctrl+U deletes it. An empty one is not checked, so accounts without a password can only be unlocked with `loginctl`
- With a fingerprint reader that `fprintd` supports and a finger enrolled with `fprintd-enroll`, the field shows a fingerprint. Touch the reader at any time instead of typing the password; no PAM rules are needed for that. After five wrong fingers, only the password works. `fingerprint = false` turns it off
- `loginctl unlock-session` unlocks without a password, for example from another terminal (Ctrl+Alt+F3)
- While Rillway is running, it reacts to the signals of `loginctl` and locks before the computer sleeps, which waits until the desktop is hidden. `before-sleep = false` turns that off. Other programs see the state in the `LockedHint` of the session
- Locking and unlocking have a sound, played by `pw-play` from PipeWire. The page `Lock screen` in the settings switches between the short and quiet styles `LATCH` (a door latch), `NOTES` (soft notes), `POWER` (a hum that switches off and on), `SERVO` (a small motor), `GLASS` (glassy chimes), `PULSE` (plucks of a muted synth bass) and `HOLOGRAM` (a projection that collapses and powers up), and the long and loud ones `NEON` (dark analog synths), `HACKED` (a stuttering connection) and `STREET` (a distorted bass). It also changes the volume, and mutes them. `PLAY` lets you hear the current style. There is none if the computer locks because it goes to sleep. `scripts/make-sounds.py` creates the sounds and needs `numpy` and `ffmpeg`; building Rillway does not
- While something is playing, its title, artist and cover are below the password, also for others who see the screen. `music = false` or the switch `Music` in the settings hides that. Covers from the internet are downloaded with `curl`, as in the radio
- To lock after some time, use a program such as `hypridle` with `on-timeout = loginctl lock-session`

This needs a compositor with `ext-session-lock-v1`. The lock screen is a process of its own that does not depend on the bar. If it crashes, the compositor keeps everything hidden and the lock screen starts again; Hyprland only allows that with `misc:allow_session_lock_restore = true`.

Passwords are checked by PAM with the rules of `login`, or those in `/etc/pam.d/rillway` if that file exists. Building needs the development files of PAM on some distributions (`libpam0g-dev`, `pam-devel`).

## Wallpapers

Run `rillway wallpapers` or click `WALLPAPER` in the control center, then pick an image with a click, or with the arrow keys and Enter. It applies to all monitors or only to the one with the window. `rillway wallpaper <image>` and `rillway wallpaper random` work without the window.

The images come from the folder in the settings (JPEG, PNG and WebP). Small versions of them are kept in `~/.cache/rillway/thumbnails`. The graphics card draws the wallpaper with OpenGL ES 3: monitors that show the same image share one texture, nothing of it stays in the main memory, and nothing is drawn after the transition. Rillway only covers the background once an image is set. Other programs that draw a wallpaper should not run at the same time.

## Colors

With [matugen](https://github.com/InioX/matugen) 4, other applications get colors that fit to the wallpaper:

- GTK, Qt (`qt5ct` and `qt6ct`), KDE color schemes, Hyprland, kitty, Vencord and dgop. The files are the same ones that DankMaterialShell writes, so applications that were set up for it need no changes. Hyprland's are only written if `~/.config/hypr/dms` exists
- Your own templates in `~/.config/matugen/config.toml`, including their hooks

The settings choose the scheme, dark or light, the contrast, and which applications are colored. Rillway writes the files when the wallpaper or a setting changes, not at every start. It keeps its own colors unless `BAR COLORS` in the wallpaper window, or `colors` in the settings, is set to those of the wallpaper.

The templates in `matugen/` come from DankMaterialShell and have their own license, see `matugen/LICENSE`.

## Bar

The page `Bar` in the settings hides elements, and moves them within the left, center and right group. With a monitor chosen at the top, elements are only hidden there; the order is the same on all of them. Windows open below their element, and new notifications appear on the side of the bell. `DISABLE ALL`, or `DISABLE` for a single monitor, turns off whole bars and gives their space to the windows; everything returns as it was with `ENABLE`. `rillway bars` does the same for all monitors. `Background` sets how solid the bars are. If a monitor is too narrow, the bar leaves out what is less important. Everything that opens a window also works with the commands below while its element is hidden.

## Settings

Click the cog in the control center or run `rillway settings`. It is a normal window with the app ID `rillway-settings` that floats, can be moved at its title and resized, and closes with Escape. `GALLERY` on the page `Wallpaper` opens the wallpaper picker. `CHANGE` and `BROWSE` open the file dialog of the system through the desktop portal (`xdg-desktop-portal` with a backend such as `xdg-desktop-portal-gtk` or `-kde`). Type to search, or use the arrow keys to switch between the pages. `RESET` on the page `Config` returns everything except for the wallpaper to `deploy.cfg`.

Rillway reads two files in `~/.config/rillway`:

- `deploy.cfg` is yours, for example from your dotfiles. Rillway never writes to it. [deploy.example.cfg](deploy.example.cfg) explains all settings and contains the defaults
- `user.cfg` contains what you changed with Rillway, such as the wallpaper or "do not disturb", and takes precedence. Remove a line to return to `deploy.cfg`

Both use the TOML format, can be links, and are applied as soon as they change. If one contains a mistake, Rillway prints it and uses the other one.

### Monitors

The page `Monitors` arranges and sets up the monitors of Hyprland. It needs the Lua configuration.

- Drag a monitor on the map to move it. It snaps to the edges of the others. The lists below change the resolution, refresh rate, scale, rotation, mirroring and adaptive sync of the selected one, and the switch turns it off. One monitor always stays on
- `APPLY` only tries the changes. They are undone unless `KEEP` is clicked within 15 seconds, and also with Escape or when the window closes
- What was kept is in `~/.config/hypr/rillway/monitors.lua`. Monitors are recognized by their description, so they can change their connector, and those that are not connected keep their line

`hyprland.lua` has to load that file, below all other `hl.monitor` calls. If it does not, the page shows `FIX IT`, which adds these lines at the end:

```lua
if package.searchpath("rillway.monitors", package.path) then
    require("rillway.monitors")
end
```

The file only belongs to one computer, so exclude `.config/hypr/rillway` if you keep your configuration in a repository, for example in `.gitignore` and `.stow-local-ignore`.

## Calendar

Click the clock or run `rillway calendar`. The window shows the selected day with its week number, and a month whose weeks start on Monday. Turn the pages with the buttons, the mouse wheel, or Page Up and Page Down. Select a day with a click or the arrow keys; `TODAY` or Home returns to the current one.

If [khal](https://github.com/pimutils/khal) is set up, days with events are marked and the events of the selected day are listed. They are read when the window opens or shows another month.

## System

Click the usage lines or run `rillway system` to see how busy the computer is:

- Power profile: shows and switches the profile of `power-profiles-daemon`, and tells if the computer slows itself down. Hidden without that service
- Battery: the charge, power and charge history of each battery, and how long all together last or need to be full. While any battery is charging or discharging, only active batteries are listed. Hidden without batteries
- Processor: the usage in each of the last 61 seconds, the temperature and the clock of the fastest core
- Memory: RAM and swap
- Graphics: the usage of each card, and its temperature, power and memory as far as the driver reports them
- Drives: how full each one is, without the boot partition
- Network: the current speed of each physical connection, and the history of all together
- The five programs that use the processor the most. All processes of a program count together, and 100% are all cores

Processor and network histories cover the last 61 seconds. Battery history shows one charge reading per minute for the last hour, starting when Rillway launches. These histories are recorded even when the window and dashboards are closed.

## Font

The page `Font` in the settings lists the installed fonts, and typing filters them. `TEXT` and `CLOCKS` switch between the font of everything and the one of the clocks, which is Digital-7 at first. Emojis always come from the emoji font of the system, such as Noto Color Emoji. New fonts appear after a restart of Rillway.

## Dashboard

The page `Dashboard` in the settings turns a screen into a system monitor. It replaces that screen's wallpaper with a three-column layout for the processor, memory, graphics, programs, network, battery and drives. The clock, date and current track sit across the top. The frame of a section turns yellow with hazard stripes when something in it reaches 85 %, or when a battery is low. It takes no clicks and leaves room for the bar. With `cava` and PipeWire's `pw-dump` and `pw-link`, the audio spectrum follows the default output and shows playback from all apps routed to it.

In the configuration, it is a list of connectors:

```toml
[dashboard]
monitors = ["HDMI-A-1"]
```

## Activity

Click the section to the right of the status, or run `rillway activity`:

- In use: every application that records from a microphone, uses a camera, or receives the picture of the screen, and the name of the device. This needs PipeWire and `pw-dump`. Cameras that are used without PipeWire are found, too. Programs that take the picture directly from the compositor instead of the desktop portal, such as `wf-recorder`, are not
- Updates (Arch Linux): the installed and the available version of each package. This needs `checkupdates` from `pacman-contrib`, and `paru` or `yay` for the AUR. Rillway checks when it starts, every hour, after packages were installed, and with the `CHECK` button. It only looks and never installs anything; the package lists it downloads are kept in `~/.cache/rillway/packages`

## App launcher

Click the menu icon or run `rillway launcher`, then type to search names, descriptions and keywords. Several words narrow the search down, and abbreviations such as `ffx` work, too. Applications that were started more often come first; the counts are kept in `~/.local/state/rillway/launches.json`.

- Up, Down, Tab, Page Up, Page Down, Home, End: select
- Enter or a click: start
- Ctrl+Backspace deletes a word, Ctrl+U everything

With Hyprland, `rillway launcher` opens a larger window next to the pointer, on the monitor where the pointer is. The menu icon, and the command on other compositors, open the smaller one below the bar.

Applications come from the desktop entries, including newly installed ones. With systemd, each runs in its own scope and is not affected when Rillway stops.

## Games

`rillway games` opens the game center, which shows the installed games of all stores in one library, those played last first. Type to search, use the arrow keys or the mouse to select and Enter or a click to start. Tab switches between the stores. The selected game shows when and how long it was played, and its size, as far as the store knows; screens with less than about 600 free pixels in height only show the covers.

With Hyprland, it opens as a narrower window next to the pointer. On other compositors, the large one opens in the middle of the screen.

- Steam: all libraries, including the Flatpak version, and games from elsewhere that were added to Steam. Proton and the runtimes are left out. Covers that were chosen in Steam are used
- Epic: the games of the Epic Games Launcher for Linux. It only knows the addresses of the covers, so these are downloaded once with `curl`
- Other: desktop entries of the category `Game` that have a genre such as `ActionGame`, or that only exist in `~/.local/share/applications`, as for games that Lutris, Heroic or Bottles added there. Mod managers and other tools that were installed for all users are left out

Games start through their store, so it opens first if it is not running. Games from Epic and others only have a date once they were started from here; it is kept in `~/.local/state/rillway/played.json`.

## Clipboard history

`rillway clipboard` shows the last 100 texts, images and files that were copied. Type to search them.

- Enter or a click: copy it again, to paste it anywhere
- Delete or the cross: forget the entry. `CLEAR ALL` forgets everything

The history is only kept in memory, so it is empty after a restart. Passwords are left out if the password manager marks them, as KeePassXC does. Texts over 1 MiB and images over 32 MiB are left out, too. This needs a compositor with `ext-data-control-v1`.

## Emojis

`rillway emojis` opens a window next to the pointer to search emojis by name or keyword. Under other compositors than Hyprland, it opens below the bar.

- Enter or a click: copy the emoji and paste it into the focused window. Pasting needs `wtype`; without it, the emoji is only copied. It presses Ctrl+V, or Ctrl+Shift+V in known terminals
- Ctrl+Enter or a right click: collect several emojis. The next Enter or click pastes all of them together
- Tab and Shift+Tab: switch between the categories. The first one has the last 60 emojis that were used
- The dots next to the search choose the skin tone

The recent emojis and the skin tone are kept in `~/.local/state/rillway/emojis.json`. The pictures come from the emoji font of the system, such as `noto-fonts-emoji`. Names and keywords are in English. They come from Unicode and have their own license, see `emojis/LICENSE`; `scripts/make-emojis.py` creates the list.

## Screen sharing

Rillway can ask what a program may record, instead of the picker of `xdg-desktop-portal-hyprland`. Set this in `~/.config/hypr/xdph.conf`, and restart the portal with `systemctl --user restart xdg-desktop-portal-hyprland`:

```
screencopy {
  custom_picker_binary = rillway-share-picker
}
```

`rillway-share-picker` is a link to `rillway`, which `scripts/install.sh` creates because the portal cannot pass arguments.

- One click, or the arrow keys and Enter, shares a window or a whole monitor. Tab switches between the two, and typing searches the windows
- `SELECT REGION` darkens all monitors to drag a rectangle on one of them. Escape or a right click goes back
- Windows with the `no_screen_share` rule appear as locked. They can be chosen, but the compositor only shares a black picture while the rule applies
- Escape, `CANCEL` or a click elsewhere shares nothing
- `DON'T ASK AGAIN` lets the program share the same thing again later without asking, if it supports that. It is off at first, or on with `allow_token_by_default = true` in the same section of `xdph.conf`

Without a running bar, the picker of the portal opens instead.

## Commands

`rillway <command>` controls the running bar, for example from the key bindings of the compositor:

| Command | Effect |
|---|---|
| `launcher`, `notifications`, `radio`, `calendar`, `system`, `control-center`, `desktops`, `activity`, `clipboard`, `emojis`, `wallpapers`, `games`, `tray`, `settings` | toggle the window on the focused monitor, or the launcher, the emojis and the games next to the pointer; `open` or `close` can follow |
| `close` | close whichever window is open |
| `dnd [toggle\|on\|off\|status]` | "do not disturb"; prints the new state |
| `bars [toggle\|on\|off\|status]` | the bars of all monitors; prints the new state |
| `idle-inhibitor [toggle\|on\|off\|status]` | keep the computer awake; prints the new state |
| `color-picker` | pick a color from the screen and copy it |
| `volume up\|down [percent]`, `volume mute` | default audio output, 5% without a number |
| `mic mute` | default microphone |
| `brightness up\|down [percent]` | built-in screens, needs `brightnessctl` |
| `wallpaper <image>`, `wallpaper random` | change the wallpaper of all monitors |
| `media toggle\|next\|previous` | the player that is shown in the bar |
| `lock` | lock the screen and wait until it is unlocked; also works without the bar |
| `share-picker` | ask what to share; only for the desktop portal of Hyprland |

With Hyprland's Lua configuration:

```lua
hl.bind("SUPER + R", hl.dsp.exec_cmd("rillway launcher"))
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("rillway volume up 3"), { locked = true, repeating = true })
```

The commands use the socket `$XDG_RUNTIME_DIR/rillway-$WAYLAND_DISPLAY.sock`. They fail with a message and exit code 1 if the bar is not running.

## Overlays

Click a section to open its overlay: the menu icon on the left opens the app launcher, the clock opens the calendar, the usage lines open the system window, and the status section opens the control center. It opens on the output that was clicked. Click the section again, click outside on any output, or press Escape to close it. Overlays and tray menus unfold from the bar and fold back up when closed.

## Run

Use Rust 1.95 or newer and a Linux Wayland compositor with layer-shell support, such as Hyprland or Sway.

```sh
cargo run --locked
```

Every output gets its own 34-pixel bar at the top, which reserves that space. Bars appear and disappear as outputs are connected and disconnected. Stop Rillway with Ctrl+C in the terminal that launched it.

## Install

On Arch Linux, install [rillway-git](https://aur.archlinux.org/packages/rillway-git) from the AUR, for example with `paru -S rillway-git`. Everywhere else, or to try your own changes:

```sh
scripts/install.sh
systemctl --user enable --now rillway
```

The script builds the release version and asks for `sudo` to install `/usr/bin/rillway`, the link `/usr/bin/rillway-share-picker` and the user service `/usr/lib/systemd/user/rillway.service`. It neither enables nor starts the service. `PREFIX=/usr/local` installs below `/usr/local` instead, and `DESTDIR` is supported for packages. Run it again to update, followed by `systemctl --user restart rillway`.

These are the paths of the AUR package. If it is installed, the script replaces its files until the next update or reinstallation of the package. If it is not, delete the three files before installing the package, because pacman does not overwrite them. Files that earlier versions of the script left in `/usr/local` are removed, because they would take precedence.

The service starts with `graphical-session.target`, so the compositor has to be started through a session manager such as `uwsm`, and `WAYLAND_DISPLAY` has to be known to systemd. Stop other shells first, because only one can show notifications. `journalctl --user -u rillway` shows its messages.

To remove it, run `systemctl --user disable --now rillway` and delete the three files, or remove the package.

## Windowed preview

```sh
cargo run --locked -- --preview
```

The panel uses Slint's software renderer. The preview uses the Winit backend with Skia, which tries Vulkan first and then OpenGL. To force OpenGL for the preview:

```sh
SLINT_BACKEND=winit-skia-opengl cargo run --locked -- --preview
```

## Font

The interface uses a bolder and slightly larger version of [Share Tech](https://fonts.google.com/specimen/Share+Tech) by Carrois, bundled in `ui/fonts` under the [SIL Open Font License](ui/fonts/OFL.txt). It is called Rillway Tech, because the license reserves the original name. The settings can replace it with any installed font. Letters that it lacks, such as Cyrillic ones, come from the fonts of the system.

Unless the settings choose another font, the clocks of the bar, the dashboard and the lock screen use [Digital-7](http://www.styleseven.com) by Sizenko Alexander if `digital-7 (mono).ttf` is installed. It is only free for personal use, so it is not bundled.
