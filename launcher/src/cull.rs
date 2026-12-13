//! Variable-height lists in the page's scroll area. Only nearby rows build elements;
//! unseen rows use estimated heights and consecutive hidden rows share one spacer.
use gpui::{
    div, point, px, size, AnyElement, App, Bounds, Div, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId, ParentElement,
    Pixels, ScrollHandle, Styled, Window,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const ESTIMATED_HEIGHT: f32 = 96.;
/// Until the enclosing scroll area completes its first layout.
const INITIAL_VIEW_HEIGHT: f32 = 800.;

#[derive(Clone, Default)]
pub struct Cull(Rc<RefCell<Drawn>>);

#[derive(Default)]
struct Drawn {
    heights: Vec<Pixels>,
    top: Pixels,
    offset: Pixels,
    width: Pixels,
    /// An unmeasured row's height without its gap; `ESTIMATED_HEIGHT` when unset.
    estimate: Option<f32>,
    /// Key describing the current list items; a change drops cached row heights.
    items: Option<u64>,
    /// The row that currently contains keyboard focus, if any.
    focused: Option<usize>,
    /// Persistent non-tab-stop focus handles for currently rendered rows so
    /// `FocusHandle::contains_focused` can detect keyboard focus inside a row.
    row_handles: HashMap<usize, FocusHandle>,
}

#[derive(Debug)]
enum Span {
    Row(usize),
    /// Hidden rows, this tall together.
    Space(Pixels),
}

impl Cull {
    /// A list whose unmeasured rows count as `height` tall (without their gap): rows of a line
    /// or two, so that the scrollbar is about right before they are drawn.
    pub fn estimated(height: f32) -> Cull {
        Cull(Rc::new(RefCell::new(Drawn {
            estimate: Some(height),
            ..Drawn::default()
        })))
    }

    /// Invalidate measurements when filtering, ordering or collection identity changes.
    pub fn reset(&self) {
        let mut drawn = self.0.borrow_mut();
        *drawn = Drawn {
            estimate: drawn.estimate,
            ..Drawn::default()
        };
    }

    /// Invalidate cached row heights when the list's items change (for example, when an archive
    /// is swapped at the same row index).
    pub fn items(&self, key: u64) {
        let mut drawn = self.0.borrow_mut();
        if drawn.items != Some(key) {
            let estimate = drawn.estimate;
            *drawn = Drawn {
                estimate,
                items: Some(key),
                ..Drawn::default()
            };
        }
    }

    /// Render nearby rows plus those retained by `keep` (such as active confirmations) and the
    /// keyboard-focused row with its nearby neighbors. `gap` is the bottom margin already supplied
    /// by each row.
    pub fn column<E: IntoElement>(
        &self,
        handle: &ScrollHandle,
        rows: usize,
        gap: f32,
        keep: impl Fn(usize) -> bool,
        mut row: impl FnMut(usize) -> E,
    ) -> Div {
        let max = handle.max_offset().y;
        if max > px(0.)
            && handle.offset().y <= -max + px(0.5)
            && self.0.borrow().heights.len() == rows
        {
            // Measuring taller rows at the end must keep the final row in view. Appending
            // results deliberately leaves the current viewport in place instead.
            handle.scroll_to_bottom();
        }
        let spans = self
            .0
            .borrow_mut()
            .plan(handle.bounds(), handle.offset().y, rows, gap, keep);
        let state = self.0.clone();
        let children = spans
            .iter()
            .map(|span| match span {
                // The wrapper supplies the row's gap as bottom padding and tracks whether
                // keyboard focus sits inside this row.
                Span::Row(index) => {
                    let mut d = div().flex().flex_col().flex_none();
                    if gap > 0. {
                        d = d.pb(px(gap));
                    }
                    RowFocus::new(*index, d.child(row(*index)), state.clone()).into_any_element()
                }
                Span::Space(height) => div().flex_none().h(*height).into_any_element(),
            })
            .collect::<Vec<_>>();
        let scroll = handle.clone();
        div()
            .flex()
            .flex_col()
            .children(children)
            .on_children_prepainted(move |bounds, window, cx| {
                let mut drawn = state.borrow_mut();
                let focused = spans.iter().find_map(|span| match span {
                    Span::Row(index) => drawn
                        .row_handles
                        .get(index)
                        .is_some_and(|handle| handle.contains_focused(window, cx))
                        .then_some(*index),
                    Span::Space(_) => None,
                });
                drawn.row_handles.retain(|index, _| {
                    spans
                        .iter()
                        .any(|span| matches!(span, Span::Row(i) if i == index))
                });
                if drawn.record(&spans, &bounds, scroll.bounds(), scroll.offset().y, focused) {
                    window.refresh();
                }
            })
    }
}

/// Wraps a rendered row's `Div` with a persistent non-tab-stop `FocusHandle` so `Cull` can tell
/// which row currently holds keyboard focus without adding extra tab stops.
struct RowFocus {
    index: usize,
    div: Option<Div>,
    child: Option<AnyElement>,
    state: Rc<RefCell<Drawn>>,
}

impl RowFocus {
    fn new(index: usize, div: Div, state: Rc<RefCell<Drawn>>) -> Self {
        Self {
            index,
            div: Some(div),
            child: None,
            state,
        }
    }
}

impl IntoElement for RowFocus {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for RowFocus {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let handle = self
            .state
            .borrow_mut()
            .row_handles
            .entry(self.index)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let mut child = self
            .div
            .take()
            .expect("RowFocus::request_layout called once")
            .track_focus(&handle)
            .into_any_element();
        let layout_id = child.request_layout(window, cx);
        self.child = Some(child);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = &mut self.child {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = &mut self.child {
            child.paint(window, cx);
        }
    }
}

impl Drawn {
    fn plan(
        &mut self,
        mut view: Bounds<Pixels>,
        offset: Pixels,
        rows: usize,
        gap: f32,
        keep: impl Fn(usize) -> bool,
    ) -> Vec<Span> {
        let estimate = px(self.estimate.unwrap_or(ESTIMATED_HEIGHT) + gap);
        if self.width != view.size.width {
            // A resize changes wrapping, including in rows currently off screen.
            self.heights.fill(estimate);
        }
        self.heights.resize(rows, estimate);
        if view.size.height <= px(0.) {
            view.size.height = px(INITIAL_VIEW_HEIGHT);
        }
        let mut top = self.top + offset - self.offset;
        let mut spans = Vec::new();
        for (index, height) in self.heights.iter().copied().enumerate() {
            let bounds = Bounds::new(point(view.left(), top), size(view.size.width, height));
            if !away(bounds, view) || retain_for_focus(index, self.focused) || keep(index) {
                spans.push(Span::Row(index));
            } else if let Some(Span::Space(total)) = spans.last_mut() {
                *total += height;
            } else {
                spans.push(Span::Space(height));
            }
            top += height;
        }
        spans
    }

    /// A moved header or scrollbar jump can expose a spacer: request another frame when
    /// measurements, focus retention, or the estimated visible range need correcting.
    fn record(
        &mut self,
        spans: &[Span],
        bounds: &[Bounds<Pixels>],
        view: Bounds<Pixels>,
        offset: Pixels,
        focused: Option<usize>,
    ) -> bool {
        let mut changed = self.focused != focused;
        self.focused = focused;
        for (span, bounds) in spans.iter().zip(bounds) {
            match span {
                Span::Row(index) => {
                    let height = &mut self.heights[*index];
                    changed |= (*height - bounds.size.height).abs() > px(0.5);
                    *height = bounds.size.height;
                }
                Span::Space(_) => changed |= !away(*bounds, view),
            }
        }
        self.top = bounds.first().map_or(view.top(), Bounds::top);
        self.offset = offset;
        self.width = view.size.width;
        changed
    }
}

/// Keep the keyboard-focused row and its neighbors within 2 indices built so `Tab` and
/// `Shift+Tab` can step to adjacent rows (including across a 1-row heading or gap) after a
/// scroll jump instead of skipping over an off-screen spacer.
fn retain_for_focus(index: usize, focused: Option<usize>) -> bool {
    focused.is_some_and(|focused| index.abs_diff(focused) <= 2)
}

/// One viewport of overdraw above and below the visible area.
fn away(row: Bounds<Pixels>, view: Bounds<Pixels>) -> bool {
    row.bottom() < view.top() - view.size.height || row.top() > view.bottom() + view.size.height
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(top: f32, height: f32, width: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(top)), size(px(width), px(height)))
    }

    fn rendered(spans: &[Span]) -> Vec<usize> {
        spans
            .iter()
            .filter_map(|span| match span {
                Span::Row(index) => Some(*index),
                Span::Space(_) => None,
            })
            .collect()
    }

    #[test]
    fn ten_thousand_rows_build_only_nearby_elements_on_the_first_frame() {
        let list = Cull::default();
        let mut count = 0;
        list.column(
            &ScrollHandle::new(),
            10_000,
            8.,
            |_| false,
            |_| {
                count += 1;
                div().h(px(96.)).mb(px(8.))
            },
        );
        assert!(count <= 17, "built {count} rows before the first layout");
        let spans = list
            .0
            .borrow_mut()
            .plan(at(0., 800., 600.), px(0.), 10_000, 8., |_| false);
        assert!(spans.len() <= count + 1, "hidden rows share one spacer");
    }

    #[test]
    fn large_scroll_jumps_reach_the_last_rows_and_return_to_the_first() {
        let mut state = Drawn::default();
        let view = at(0., 500., 600.);
        state.plan(view, px(0.), 10_000, 8., |_| false);
        state.width = view.size.width;
        let end = state.plan(view, px(-1_039_500.), 10_000, 8., |_| false);
        assert!(rendered(&end).contains(&9_999));
        assert!(rendered(&end).len() < 20);
        assert_eq!(
            rendered(&state.plan(view, px(0.), 10_000, 8., |_| false))[0],
            0
        );
    }

    #[test]
    fn short_rows_reserve_their_estimate_until_measured_and_after_a_reset() {
        let list = Cull::estimated(30.);
        let height = |list: &Cull| -> f32 {
            let spans = list
                .0
                .borrow_mut()
                .plan(at(0., 500., 600.), px(0.), 1_500, 6., |_| false);
            let rows = rendered(&spans).len() as f32;
            let spaces: f32 = spans
                .iter()
                .map(|span| match span {
                    Span::Space(height) => f32::from(*height),
                    Span::Row(_) => 0.,
                })
                .sum();
            rows * 36. + spaces
        };
        // 1,500 lines of notes are about 54,000 px, not the 153,000 of 96 px rows.
        assert_eq!(height(&list), 54_000.);
        list.reset();
        assert_eq!(height(&list), 54_000.);
    }

    #[test]
    fn resizing_and_appending_keep_render_work_bounded_and_retained_rows_available() {
        let mut state = Drawn::default();
        let view = at(0., 500., 600.);
        state.plan(view, px(0.), 5_000, 8., |_| false);
        state.width = view.size.width;
        state.heights[100] = px(900.);
        let spans = state.plan(at(0., 500., 300.), px(0.), 10_000, 8., |index| {
            index == 9_000
        });
        assert_eq!(state.heights[100], px(104.));
        assert!(rendered(&spans).contains(&9_000));
        assert!(spans.len() < 20);
        assert_eq!(state.heights.len(), 10_000);
    }

    #[test]
    fn measurements_include_wrapping_and_reveal_spacers_after_headers_move() {
        let mut state = Drawn::default();
        let view = at(0., 500., 600.);
        state.plan(view, px(0.), 100, 8., |_| false);
        let spans = vec![Span::Row(0), Span::Space(px(10_296.))];
        assert!(state.record(
            &spans,
            &[at(0., 240., 600.), at(240., 10_296., 600.)],
            view,
            px(0.),
            None,
        ));
        assert_eq!(state.heights[0], px(240.));
        assert!(rendered(&state.plan(view, px(0.), 100, 8., |_| false)).contains(&1));
        let list = Cull::default();
        list.0.borrow_mut().heights = vec![px(400.); 100];
        list.reset();
        assert!(list.0.borrow().heights.is_empty());
    }

    #[test]
    fn focused_row_keeps_adjacent_rows_built_across_spacers_after_scroll_jump() {
        let mut state = Drawn::default();
        let view = at(0., 500., 600.);
        state.plan(view, px(0.), 10_000, 8., |_| false);
        state.width = view.size.width;
        state.focused = Some(9_000);

        let spans = state.plan(view, px(0.), 10_000, 8., |_| false);
        let built = rendered(&spans);
        for index in 8_998..=9_002 {
            assert!(
                built.contains(&index),
                "expected focused row or neighbor {index} to stay built: {built:?}"
            );
        }
        assert!(!built.contains(&8_997));
        assert!(!built.contains(&9_003));
        assert!(spans.len() < 30, "unexpectedly many spans: {}", spans.len());
    }

    #[test]
    fn items_key_change_drops_stale_row_heights_and_same_key_keeps_them() {
        let list = Cull::default();
        let view = at(0., 500., 600.);
        list.items(1);
        list.0.borrow_mut().plan(view, px(0.), 10, 8., |_| false);
        list.0.borrow_mut().heights[0] = px(240.);

        // Same key preserves measured row heights.
        list.items(1);
        assert_eq!(list.0.borrow().heights[0], px(240.));

        // A different key (e.g., archive swapped at the same index) drops stale heights.
        list.items(2);
        assert!(list.0.borrow().heights.is_empty());
        list.0.borrow_mut().plan(view, px(0.), 10, 8., |_| false);
        assert_eq!(list.0.borrow().heights[0], px(ESTIMATED_HEIGHT + 8.));
    }

    #[gpui::test]
    fn gpui_focused_row_and_neighbors_stay_built_after_scroll_jump(cx: &mut gpui::TestAppContext) {
        use gpui::{prelude::*, Context, Render};

        struct TestList {
            list: Cull,
            scroll: ScrollHandle,
            row_focus: HashMap<usize, FocusHandle>,
            rendered: Vec<usize>,
        }

        impl Render for TestList {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.rendered.clear();
                let rows = self.list.column(
                    &self.scroll,
                    500,
                    8.,
                    |_| false,
                    |index| {
                        self.rendered.push(index);
                        let focus = self
                            .row_focus
                            .entry(index)
                            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
                            .clone();
                        div()
                            .id(gpui::SharedString::from(format!("row-{index}")))
                            .track_focus(&focus)
                            .h(px(96.))
                    },
                );
                div()
                    .id("viewport")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(rows)
            }
        }

        let (view, visual) = cx.add_window_view(|_, _| TestList {
            list: Cull::default(),
            scroll: ScrollHandle::new(),
            row_focus: HashMap::new(),
            rendered: Vec::new(),
        });

        // Initial draw so row 2 is built and gets a FocusHandle.
        visual.update_entity(&view, |_, cx| cx.notify());
        visual.run_until_parked();

        // Focus row 2 and draw so Cull records focused == Some(2).
        visual.update(|window, cx| {
            let handle = view
                .read(cx)
                .row_focus
                .get(&2)
                .expect("row 2 built")
                .clone();
            window.focus(&handle, cx);
            view.update(cx, |_, cx| cx.notify());
        });
        visual.run_until_parked();

        // Jump the scroll viewport far away from row 2.
        visual.update_entity(&view, |view, cx| {
            view.scroll.set_offset(point(px(0.), px(-40_000.)));
            cx.notify();
        });
        visual.run_until_parked();

        visual.read_entity(&view, |view, _| {
            assert_eq!(view.list.0.borrow().focused, Some(2));
            for index in 0..=4 {
                assert!(
                    view.rendered.contains(&index),
                    "expected row {index} to stay built after scroll jump: {:?}",
                    view.rendered
                );
            }
        });

        // Tab and Shift+Tab step to the adjacent rows rather than skipping across spacers.
        visual.update(|window, cx| {
            window.focus_next(cx);
            let row3 = view.read(cx).row_focus.get(&3).expect("row 3 built");
            assert!(row3.is_focused(window), "Tab should move focus to row 3");
            window.focus_prev(cx);
            let row2 = view.read(cx).row_focus.get(&2).expect("row 2 built");
            assert!(
                row2.is_focused(window),
                "Shift+Tab should move focus back to row 2"
            );
            window.focus_prev(cx);
            let row1 = view.read(cx).row_focus.get(&1).expect("row 1 built");
            assert!(
                row1.is_focused(window),
                "Shift+Tab should move focus to row 1"
            );
        });
    }
}

#[cfg(all(test, target_os = "windows"))]
mod desktop_tests {
    use super::*;
    use gpui::{prelude::*, AppContext, Context, Render, Window, WindowBounds, WindowOptions};
    use std::time::Duration;

    struct ListWindow {
        list: Cull,
        scroll: ScrollHandle,
        rendered: Vec<usize>,
    }

    impl Render for ListWindow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.rendered.clear();
            let rows = self.list.column(
                &self.scroll,
                10_000,
                8.,
                |_| false,
                |index| {
                    self.rendered.push(index);
                    div()
                        .h(px(if index % 2 == 0 { 72. } else { 180. }))
                        .mb(px(8.))
                        .child(format!("Row {index}"))
                },
            );
            div()
                .id("viewport")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().pt(px(320.)).child(rows))
        }
    }

    #[test]
    #[ignore = "requires an interactive desktop and graphics adapter"]
    fn desktop_list_renders_the_viewport_after_scrollbar_jumps() {
        gpui_platform::application().run(|cx| {
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(600.), px(500.)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|_| ListWindow {
                            list: Cull::default(),
                            scroll: ScrollHandle::new(),
                            rendered: Vec::new(),
                        })
                    },
                )
                .unwrap();
            cx.spawn(async move |cx| {
                for step in 0..3 {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    window
                        .update(cx, |view, _, cx| {
                            assert!(
                                view.rendered.len() < 40,
                                "rendered {} rows",
                                view.rendered.len()
                            );
                            let wanted = if step == 1 { 9_999 } else { 0 };
                            assert!(
                                view.rendered.contains(&wanted),
                                "row {wanted} missing: {:?}",
                                view.rendered
                            );
                            let measured = view.list.0.borrow();
                            let mut top = measured.top;
                            for (index, height) in measured.heights.iter().enumerate() {
                                if top < view.scroll.bounds().bottom()
                                    && top + *height > view.scroll.bounds().top()
                                {
                                    assert!(
                                        view.rendered.contains(&index),
                                        "visible row {index} was a spacer"
                                    );
                                }
                                top += *height;
                            }
                            if step == 1 {
                                assert!(
                                    top <= view.scroll.bounds().bottom() + px(1.),
                                    "the last row stayed below the viewport by {:?}",
                                    top - view.scroll.bounds().bottom()
                                );
                            }
                            drop(measured);
                            let offset = if step == 0 {
                                -view.scroll.max_offset().y
                            } else {
                                px(0.)
                            };
                            view.scroll.set_offset(point(px(0.), offset));
                            cx.notify();
                        })
                        .unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    }
}
