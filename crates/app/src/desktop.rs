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
pub(crate) mod footer_status;
pub(crate) mod material;
pub(crate) mod notices;
pub(crate) mod shell;
pub(crate) use shell::Desktop;

#[cfg(target_arch = "wasm32")]
pub(crate) fn open_preview(font: Vec<u8>, stores: u8, cx: &mut gpui_kit::App) {
    use gpui_kit::AppContext;

    cx.text_system()
        .add_fonts(vec![Cow::Owned(font)])
        .expect("Load the preview font");
    gpui_kit::init(cx);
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
    [LayoutGrid, List, Settings, Download, Pencil, ImageOff, X]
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

impl AssetSource for DesktopAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        match DesktopIcons.load(path)? {
            Some(asset) => Ok(Some(asset)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut icons = Assets.list(path)?;
        icons.extend(DesktopIcons.list(path)?);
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
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1120.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(540.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Sync2Steam".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            if let Err(error) = cx.open_window(options, |window, cx| {
                let desktop = cx.new(|cx| Desktop::new(window, cx));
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

    #[test]
    fn desktop_asset_source_includes_view_controls_and_component_icons() {
        for icon in [
            IconName::LayoutGrid,
            IconName::List,
            IconName::Settings,
            IconName::Download,
            IconName::RefreshCw,
            IconName::Pencil,
            IconName::ImageOff,
            IconName::X,
        ] {
            let path = icon.path();
            assert!(DesktopAssets.load(&path).unwrap().is_some(), "{path}");
        }
    }
}
