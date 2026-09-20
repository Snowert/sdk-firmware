use super::Scroller;

#[test]
fn scroller_pauses_clips_scrolls_and_loops() {
    let items = ["ok", "abcdef"];
    let mut scroller = Scroller::new(&items, 3, 1);
    assert_eq!(scroller.current(), "ok");
    scroller.advance();
    assert_eq!(scroller.current(), "ok");
    scroller.advance();
    assert_eq!(scroller.current(), "abc");
    scroller.advance();
    assert_eq!(scroller.current(), "abc");
    scroller.advance();
    assert_eq!(scroller.current(), "abc");
    scroller.advance();
    assert_eq!(scroller.current(), "bcd");
    scroller.advance();
    assert_eq!(scroller.current(), "cde");
    scroller.advance();
    assert_eq!(scroller.current(), "def");
    scroller.advance();
    assert_eq!(scroller.current(), "ok");
}

#[test]
#[should_panic]
fn scroller_rejects_empty_items() {
    let items: [&str; 0] = [];
    let _ = Scroller::new(&items, 3, 0);
}

#[test]
#[should_panic]
fn scroller_rejects_zero_width() {
    let items = ["text"];
    let _ = Scroller::new(&items, 0, 0);
}
