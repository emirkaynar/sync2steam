#![cfg(all(target_arch = "wasm32", feature = "web-preview"))]
#![allow(dead_code)] // The fixture compiles shared native features without invoking OS services.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{Application, ApplicationHandle, web::WebPlatform};
use wasm_bindgen::prelude::*;

mod artwork;
mod background_updates;
mod backups;
mod desktop;
mod diagnostics;
mod epic_source;
mod gog_source;
mod launch;
mod library;
mod platform;
mod settings;
mod state;
mod steam_sync;
mod title;
mod workspace;
mod xbox;

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

#[wasm_bindgen]
pub fn start(font: Vec<u8>, stores: u8) {
    console_error_panic_hook::set_once();
    gpui_kit::platform::web_init();
    // Keep the application alive as in the GPUI Kit v0.10.0 browser gallery.
    let application = Application::with_platform(Rc::new(WebPlatform::new(false)))
        .with_assets(desktop::DesktopAssets)
        .run_embedded(move |cx| desktop::open_preview(font, stores, cx));
    APPLICATION.with(|handle| handle.replace(Some(application)));
}
