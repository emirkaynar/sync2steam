use std::{io::Cursor, sync::Arc};

use super::detail_control;
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::{WindowExt, skeleton::Skeleton};
use gpui_kit::{
    AppContext, Context, Div, IntoElement, ObjectFit, ParentElement, Pixels, RenderImage, Size,
    Styled, StyledImage, Window, div, img, px, size,
};
use image::ImageReader;

use crate::{
    artwork::ArtworkCandidate,
    desktop::{
        Desktop,
        design::{CONTROL, Tokens, hint},
        shell::notice,
    },
};

use super::super::image_preview::render_artwork_image;

pub(super) struct CandidatePreview {
    revision: u64,
    image: Option<Result<Arc<RenderImage>, String>>,
}

impl Desktop {
    pub(super) fn open_candidate_preview(
        &mut self,
        asset: ArtworkCandidate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let revision = self.open_artwork_lightbox(None, window, cx);
        let settings = self.settings.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = cx
                .background_spawn(async move {
                    let bytes = workspace.preview_artwork_image(&settings, &asset)?;
                    render_artwork_image(ImageReader::new(Cursor::new(bytes)), 2048)
                })
                .await;
            let _ = view.update_in(cx, |this, _, cx| {
                if let Some(preview) = &mut this.artwork.preview
                    && preview.revision == revision
                {
                    preview.image = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_artwork_lightbox(
        &mut self,
        rendered: Option<(&'static str, Arc<RenderImage>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.artwork.preview_revision = self.artwork.preview_revision.wrapping_add(1);
        let revision = self.artwork.preview_revision;
        let title = rendered.as_ref().map(|(title, _)| *title);
        self.artwork.preview = Some(CandidatePreview {
            revision,
            image: rendered.map(|(_, image)| Ok(image)),
        });
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let Some(view) = view.upgrade() else {
                return dialog;
            };
            let _design_frame =
                crate::desktop::design::begin_frame(window, view.read(cx).high_contrast, cx);
            let (extent, content) = view.update(cx, |this, cx| {
                this.preview_contents(window.viewport_size(), title, cx)
            });
            let cancel = view.downgrade();
            dialog
                .width(extent.width)
                .h(extent.height)
                .min_h_0()
                .p_0()
                .border_0()
                .rounded(px(CONTROL))
                .bg(gpui_kit::transparent_black())
                .centered()
                .close_button(false)
                .overlay_closable(true)
                .on_ok(|_, _, _| false)
                .on_close(move |_, _, cx| {
                    let _ = cancel.update(cx, |this, cx| {
                        this.artwork.preview = None;
                        cx.notify();
                    });
                })
                .child(content)
        });
        revision
    }

    fn preview_contents(
        &self,
        viewport: Size<Pixels>,
        title: Option<&'static str>,
        cx: &Context<Self>,
    ) -> (Size<Pixels>, Div) {
        // The upper-right corner can contain the very badge being inspected.
        let header = if title.is_some() { px(44.) } else { px(0.) };
        let frame = size(
            (viewport.width - px(64.)).max(px(1.)),
            (viewport.height - px(64.) - header).max(px(1.)),
        );
        let ready = self
            .artwork
            .preview
            .as_ref()
            .and_then(|preview| preview.image.as_ref());
        let (extent, image) = match ready {
            Some(Ok(image)) => {
                let dimensions = image
                    .size(0)
                    .map(|dimension| px(i32::from(dimension) as f32));
                let fitted = fit_artwork(dimensions, frame);
                (
                    fitted,
                    img(image.clone())
                        .size_full()
                        .rounded(px(CONTROL))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                )
            }
            Some(Err(error)) => (
                size(frame.width.min(px(360.)), frame.height.min(px(96.))),
                notice(error.clone(), true, cx).into_any_element(),
            ),
            None => (
                size(frame.width.min(px(240.)), frame.height.min(px(96.))),
                Skeleton::new()
                    .size_full()
                    .rounded(gpui_kit::px(crate::desktop::design::CONTROL))
                    .into_any_element(),
            ),
        };
        let close = detail_control("close-artwork-preview", "Close artwork preview", false, cx)
            .bg(Tokens::read(cx).pill)
            .child(Icon::new(IconName::X).size(px(16.)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.artwork.preview = None;
                window.close_dialog(cx);
                cx.notify();
            }));
        let content = div()
            .relative()
            .size_full()
            .rounded(px(CONTROL))
            .overflow_hidden()
            .bg(Tokens::read(cx).island)
            .pt(header)
            .children(title.map(|label| {
                div()
                    .absolute()
                    .top_0()
                    .left_3()
                    .h(header)
                    .flex()
                    .items_center()
                    .child(label)
            }))
            .child(image)
            .child(div().absolute().top_2().right_2().child(hint(
                close,
                "Close artwork preview",
                cx,
            )));
        (size(extent.width, extent.height + header), content)
    }
}

fn fit_artwork(image: Size<Pixels>, frame: Size<Pixels>) -> Size<Pixels> {
    let scale = (frame.width / image.width).min(frame.height / image.height);
    size(image.width * scale, image.height * scale)
}

#[cfg(test)]
mod tests {
    use super::{fit_artwork, px, size};

    #[test]
    fn lightbox_fits_portrait_and_landscape_without_cropping() {
        let frame = size(px(800.), px(600.));
        assert_eq!(
            fit_artwork(size(px(600.), px(900.)), frame),
            size(px(400.), px(600.))
        );
        assert_eq!(
            fit_artwork(size(px(1600.), px(800.)), frame),
            size(px(800.), px(400.))
        );
    }
}
