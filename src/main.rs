
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ahead;
mod api;
mod assets;
mod auth;
mod client;
mod config;
mod decode;
mod discord;
mod eq;
mod fade;
mod flac;
mod gui;
mod history;
mod i18n;
mod images;
mod landing;
mod net;
mod output;
mod palette;
mod player;
mod save;
mod secret;
#[cfg(windows)]
mod smtc;
mod stream;
#[path = "sys/windows.rs"]
mod sys;
mod tags;
#[cfg(windows)]
mod thumbbar;
#[cfg(windows)]
mod tray;
mod update;
mod vibe;
mod ynison;

fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        config::log(format!("паника в потоке «{}»: {}", thread.name().unwrap_or("без имени"), info.to_string().replace('\n', " ")));
        default(info);
    }));
}

fn main() -> Result<(), slint::PlatformError> {
    log_panics();
    #[cfg(windows)]
    smtc::register_app_id();
    let after_update = std::env::args().any(|a| a == update::AFTER_UPDATE);
    let mut claimed = sys::claim_instance();
    for _ in 0..60 {
        if claimed || !after_update {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        claimed = sys::claim_instance();
    }
    if !claimed {
        sys::wake_existing();
        return Ok(());
    }
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("skia-software".into()).select()?;
    update::cleanup();
    sys::refresh_autostart();
    let start_hidden = cfg!(windows) && std::env::args().any(|a| a == "--tray");
    gui::run(start_hidden)
}
