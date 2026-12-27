use super::*;

#[test]
fn a_hovered_text_field_asks_for_the_i_beam() {
    let _ = take_cursor();
    text_cursor(false, true);
    assert_eq!(take_cursor(), Cursor::Arrow);
    text_cursor(true, true);
    assert_eq!(take_cursor(), Cursor::Ibeam);
    text_cursor(true, false);
    assert_eq!(take_cursor(), Cursor::NotAllowed);
}
#[test]
fn a_dragged_slider_asks_for_the_horizontal_resize_cursor() {
    let _ = take_cursor();
    slider_cursor(false, true, true);
    assert_eq!(take_cursor(), Cursor::Arrow);
    slider_cursor(true, true, true);
    assert_eq!(take_cursor(), Cursor::ResizeEw);
    slider_cursor(true, true, false);
    assert_eq!(take_cursor(), Cursor::PointingHand);
    slider_cursor(true, false, true);
    assert_eq!(take_cursor(), Cursor::NotAllowed);
}
#[test]
fn hovered_widgets_ask_for_the_hand_or_not_allowed() {
    let _ = take_cursor();
    widget_cursor(false, true);
    assert_eq!(take_cursor(), Cursor::Arrow);
    widget_cursor(true, true);
    assert_eq!(take_cursor(), Cursor::PointingHand);
    // Taken: the next frame starts from the arrow.
    assert_eq!(take_cursor(), Cursor::Arrow);
    widget_cursor(true, false);
    assert_eq!(take_cursor(), Cursor::NotAllowed);
    // The last request of a frame wins.
    widget_cursor(true, false);
    widget_cursor(false, true);
    widget_cursor(true, true);
    assert_eq!(take_cursor(), Cursor::PointingHand);
}
