use std::borrow::Cow;
#[cfg(windows)]
use std::{cell::Cell, rc::Rc};

#[cfg(windows)]
use gpui_kit::assets::Assets;
use gpui_kit::assets::icon_assets;
#[cfg(windows)]
use gpui_kit::{
    AppContext, Bounds, Styled, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_kit::{AssetSource, SharedString};

pub(crate) mod appearance;
pub(crate) mod controls;
pub(crate) mod design;
#[cfg(all(windows, test, debug_assertions))]
mod fixture;
pub(crate) mod footer_status;
pub(crate) mod material;
pub(crate) mod notices;
pub(crate) mod pills;
pub(crate) mod shell;
pub(crate) mod tooltips;
pub(crate) use shell::Desktop;

#[cfg(all(windows, test, debug_assertions))]
thread_local! {
    static NATIVE_FIXTURE: Cell<bool> = const { Cell::new(false) };
}

// The ignored GUI test owns its UI thread. Normal application entry points,
// including a debug executable started from the shell, never enter this mode.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn fixture_enabled() -> bool {
    #[cfg(all(windows, test, debug_assertions))]
    {
        NATIVE_FIXTURE.get()
    }
    #[cfg(not(all(windows, test, debug_assertions)))]
    {
        false
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn open_preview(font: Vec<u8>, stores: u8, cx: &mut gpui_kit::App) {
    use gpui_kit::AppContext;

    cx.text_system()
        .add_fonts(vec![Cow::Owned(font)])
        .expect("Load the preview font");
    gpui_kit::init(cx);
    tooltips::install(cx);
    gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
        cx.new(|cx| {
            let mut desktop = Desktop::new(window, cx);
            desktop.fixture_stores = stores;
            desktop.load_fixture(window, cx);
            desktop
        })
    })
    .expect("Open the Sync2Steam preview");
    cx.activate(true);
}

icon_assets!(
    DesktopIcons,
    [
        LayoutGrid,
        List,
        Settings,
        Download,
        Pencil,
        ImageOff,
        X,
        CirclePlus,
        CircleMinus,
        Gamepad2,
        LibraryBig,
        Minus,
        Plus,
        Image,
        Store,
        Link,
        Unlink,
        Trash,
        Tags,
        Shuffle
    ]
);

// The browser preview serves no third-party assets at runtime.
#[cfg(target_arch = "wasm32")]
icon_assets!(
    Assets,
    [
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronsUpDown,
        CircleAlert,
        CircleCheck,
        Close,
        Ellipsis,
        Eye,
        EyeOff,
        FolderOpen,
        GalleryVerticalEnd,
        HardDrive,
        Inbox,
        Info,
        Loader,
        LoaderCircle,
        Palette,
        RefreshCw,
        Search,
        Settings2,
        TriangleAlert
    ]
);

pub(crate) struct DesktopAssets;

pub(crate) const BRAND_ASSET: &str = "sync2steam-brand.png";

impl AssetSource for DesktopAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if path == BRAND_ASSET {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/brand.png"))));
        }
        match DesktopIcons.load(path)? {
            Some(asset) => Ok(Some(asset)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut icons = Assets.list(path)?;
        icons.extend(DesktopIcons.list(path)?);
        if BRAND_ASSET.starts_with(path) {
            icons.push(BRAND_ASSET.into());
        }
        Ok(icons)
    }
}

#[cfg(windows)]
pub fn run() -> bool {
    let failed = Rc::new(Cell::new(false));
    let window_failed = failed.clone();
    gpui_kit::application()
        .with_assets(DesktopAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            tooltips::install(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(shell::MIN_WINDOW_WIDTH), px(600.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Sync2Steam".into()),
                    appears_transparent: false,
                    ..Default::default()
                }),
                ..Default::default()
            };
            if let Err(error) = cx.open_window(options, |window, cx| {
                let desktop = cx.new(|cx| Desktop::new(window, cx));
                #[cfg(all(test, debug_assertions))]
                if fixture_enabled() {
                    let fixture = desktop.read(cx);
                    assert!(fixture.workspace.is_none(), "Fixture acquired a workspace");
                    assert!(fixture.snapshot.is_some(), "Fixture library was not seeded");
                }
                // Kit's Root normally fills the whole window. The views provide
                // their own fills so only the chrome can reveal the system backdrop.
                cx.new(|cx| {
                    gpui_kit::base::Root::new(desktop, window, cx).bg(gpui_kit::transparent_black())
                })
            }) {
                eprintln!("Cannot open the Sync2Steam window: {error}");
                window_failed.set(true);
                cx.quit();
            }
        });
    !failed.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::assets::IconName;

    // Run this test alone on an interactive Windows desktop. Set
    // SYNC2STEAM_FIXTURE_COUNT=2000 to exercise a larger library, and close
    // its window to finish. Call the runner directly to skip workspace logging
    // in the executable entry point.
    #[cfg(all(windows, debug_assertions))]
    #[test]
    #[ignore = "opens a native fixture window and waits for it to close"]
    fn open_native_fixture() {
        NATIVE_FIXTURE.set(true);
        let opened = run();
        NATIVE_FIXTURE.set(false);
        assert!(opened, "Could not open the native fixture window");
    }

    #[test]
    fn desktop_asset_source_includes_view_controls_and_component_icons() {
        for icon in [
            IconName::LayoutGrid,
            IconName::List,
            IconName::Settings,
            IconName::Download,
            IconName::RefreshCw,
            IconName::Tags,
            IconName::Shuffle,
            IconName::Pencil,
            IconName::ImageOff,
            IconName::CirclePlus,
            IconName::CircleMinus,
            IconName::Gamepad2,
            IconName::LibraryBig,
            IconName::Minus,
            IconName::Plus,
            IconName::Image,
            IconName::Store,
            IconName::Link,
            IconName::Unlink,
            IconName::Trash,
            IconName::Eye,
            IconName::EyeOff,
            IconName::Info,
            IconName::Ellipsis,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::X,
        ] {
            let path = icon.path();
            assert!(DesktopAssets.load(&path).unwrap().is_some(), "{path}");
        }
    }

    #[test]
    fn desktop_asset_source_loads_the_about_logo() {
        let bytes = DesktopAssets.load(BRAND_ASSET).unwrap().unwrap();
        let logo = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
        assert_eq!((logo.width(), logo.height()), (256, 256));
    }
}
