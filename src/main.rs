mod activity;
mod activity_ui;
mod agenda;
mod apps;
mod auth;
mod avatar;
mod bar_layout;
mod battery;
mod bluetooth;
mod bus;
mod calendar_ui;
mod capture;
mod center;
mod center_ui;
mod clipboard;
mod color_picker;
mod config;
mod controls;
mod dashboard;
mod displays;
mod displays_ui;
mod emojis;
mod file_dialog;
mod fingerprint;
mod focus;
mod fonts;
mod games;
mod games_ui;
mod gpu;
mod grid;
mod guard;
mod history;
mod hyprland;
mod icons;
mod ipc;
mod kde_connect;
mod launcher;
mod lock;
mod lock_gl;
mod lock_scene;
mod lock_ui;
mod logind;
mod look;
mod media;
mod models;
mod monitor;
mod monitor_ui;
mod network;
mod notifications;
mod pairing;
mod palette;
mod panel;
mod pipewire;
mod power;
mod preview;
mod radio;
mod settings_ui;
mod share_picker;
mod snapshot;
mod sounds;
mod status;
mod streams;
mod system;
mod theme;
mod thumbnails;
mod toasts;
mod traffic;
mod tray;
mod tray_ui;
mod updates;
mod vdf;
mod visualizer;
mod wallpaper;
mod wallpaper_gl;
mod wallpaper_ui;

use std::{error::Error, path::Path, process::ExitCode, time::Duration};

use status::Status;

slint::include_modules!();

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rillway: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_default();
    let arguments: Vec<String> = arguments.collect();
    if Path::new(&program).ends_with(share_picker::PROGRAM) {
        return share_picker::run(&arguments);
    }
    match arguments.first().map(String::as_str) {
        None => panel::run(),
        Some("--preview") => preview(),
        Some("lock") if arguments.len() == 1 => lock::run(),
        Some("share-picker") => share_picker::run(&arguments[1..]),
        // Only used by the lock screen itself.
        Some(lock::SCREEN_ARGUMENT) => lock::run_screen(
            arguments
                .get(1)
                .is_some_and(|again| again == lock::AGAIN_ARGUMENT),
        ),
        Some("--help" | "-h") => {
            println!("{}", ipc::HELP);
            Ok(())
        }
        Some(_) => {
            let reply = ipc::send(ipc::parse(&arguments)?)?;
            if !reply.is_empty() {
                println!("{reply}");
            }
            Ok(())
        }
    }
}

fn preview() -> Result<(), Box<dyn Error>> {
    let bar = TopBar::new()?;
    fonts::prefer_colored_emojis();
    fonts::Fonts::default().apply(&bar.global::<Theme>());
    bar_layout::Arrangement::connect(&bar);
    let overlay = Overlay::new()?;
    let mut status = Status::default();
    status.read();
    status.show(&bar);

    let actions = system::start({
        let bar = bar.as_weak();
        move |snapshot| {
            bar.upgrade_in_event_loop(move |bar| controls::show(&bar, &snapshot))
                .is_ok()
        }
    })?;
    controls::connect(&bar, actions);
    let toggle = {
        let overlay = overlay.as_weak();
        move |title: &str| {
            let Some(overlay) = overlay.upgrade() else {
                return;
            };
            let is_open = overlay.window().is_visible() && overlay.get_overlay_title() == title;
            overlay.set_overlay_title(title.into());
            overlay.set_mirrored(title == panel::APPS);
            let result = if is_open {
                overlay.hide()
            } else {
                overlay.show()
            };
            if let Err(error) = result {
                eprintln!("rillway: could not change the overlay window: {error}");
            }
        }
    };
    bar.on_toggle_apps({
        let toggle = toggle.clone();
        move || toggle(panel::APPS)
    });
    bar.on_toggle_control_center({
        let toggle = toggle.clone();
        move || toggle(panel::CONTROL_CENTER)
    });
    bar.on_toggle_system({
        let toggle = toggle.clone();
        move || toggle(panel::SYSTEM)
    });
    bar.on_toggle_calendar(move || toggle(panel::CALENDAR));

    let timer = slint::Timer::default();
    let weak_bar = bar.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            if let Some(bar) = weak_bar.upgrade() {
                status.read();
                status.show(&bar);
            }
        },
    );
    bar.run()?;
    Ok(())
}
