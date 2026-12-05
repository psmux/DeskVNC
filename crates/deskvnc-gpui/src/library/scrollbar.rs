use std::cell::Cell;

use gpui::{
    canvas, div, fill, point, prelude::*, px, rgba, size, Bounds, Div, DragMoveEvent, EmptyView,
    Pixels, ScrollHandle, Stateful, Window,
};

struct ScrollThumb {
    top: Pixels,
    height: Pixels,
    travel: Pixels,
    range: Pixels,
}

impl ScrollThumb {
    fn measure(scroll: &ScrollHandle, height: Pixels) -> Option<Self> {
        let range = scroll.max_offset().height;
        if range <= px(0.) || height <= px(0.) {
            return None;
        }
        let minimum = px(24.).min(height * 0.75);
        let thumb_height = (height * (height / (height + range))).max(minimum);
        let travel = height - thumb_height;
        if travel <= px(0.) {
            return None;
        }
        Some(Self {
            top: travel * (-scroll.offset().y / range).clamp(0., 1.),
            height: thumb_height,
            travel,
            range,
        })
    }

    fn scroll_to(&self, top: Pixels, scroll: &ScrollHandle, window: &mut Window) {
        let offset = self.range * (top / self.travel).clamp(0., 1.);
        scroll.set_offset(point(scroll.offset().x, -offset));
        window.refresh();
    }
}

struct ScrollDrag(Cell<Option<Pixels>>);

pub(super) fn vertical_scrollbar(scroll: &ScrollHandle, color: u32) -> Stateful<Div> {
    let paint = scroll.clone();
    let click = scroll.clone();
    let grab = scroll.clone();
    let drag = scroll.clone();

    div()
        .id("vertical-scrollbar")
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .w(px(14.))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if let Some(thumb) = ScrollThumb::measure(&paint, bounds.size.height) {
                        let mut quad = fill(
                            Bounds::new(
                                point(bounds.left() + px(5.), bounds.top() + thumb.top + px(2.)),
                                size(px(4.), (thumb.height - px(4.)).max(px(1.))),
                            ),
                            rgba((color << 8) | 0x85),
                        );
                        quad.corner_radii = 2.0.into();
                        window.paint_quad(quad);
                    }
                },
            )
            .size_full(),
        )
        .on_click(move |event, window, _| {
            let bounds = click.bounds();
            if let Some(thumb) = ScrollThumb::measure(&click, bounds.size.height) {
                let y = event.position().y - bounds.top();
                if y < thumb.top || y > thumb.top + thumb.height {
                    thumb.scroll_to(y - thumb.height / 2., &click, window);
                }
            }
        })
        .on_drag(ScrollDrag(Cell::new(None)), move |drag, offset, _, cx| {
            let height = grab.bounds().size.height;
            drag.0.set(
                ScrollThumb::measure(&grab, height)
                    .map(|thumb| (offset.y - thumb.top).clamp(px(0.), thumb.height)),
            );
            cx.new(|_| EmptyView)
        })
        .on_drag_move(move |event: &DragMoveEvent<ScrollDrag>, window, cx| {
            if let Some(grabbed_at) = event.drag(cx).0.get() {
                if let Some(thumb) = ScrollThumb::measure(&drag, event.bounds.size.height) {
                    let y = event.event.position.y - event.bounds.top();
                    thumb.scroll_to(y - grabbed_at, &drag, window);
                }
            }
        })
}
