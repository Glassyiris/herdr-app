use super::{apply_loops, Behavior, Loop, MotionProperty, CHECKING};
use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, StyleRefinement, TestAppContext, Window, div};
use std::{cell::{Cell, RefCell}, rc::Rc, time::Duration};

struct Frames {
    behavior: Behavior,
    shown: Rc<RefCell<Vec<String>>>,
}

impl Frames {
    fn new(ms: f64) -> Self {
        Self { behavior: Behavior { frames: Some((ms, ["A", "B", "C"].map(String::from).into())), ..Default::default() }, shown: Default::default() }
    }
}

impl Render for Frames {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = apply_loops(&self.behavior, &mut StyleRefinement::default(), w, cx)
            .map(|(i, list)| list[i].clone()).unwrap_or_default();
        self.shown.borrow_mut().push(current.clone());
        div().child(current)
    }
}

fn advance(cx: &TestAppContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.dispatcher.run_until_parked();
}

#[gpui::test]
fn loop_clock_replacing_a_late_deadline_does_not_wake_twice(cx: &mut TestAppContext) {
    let win = cx.add_window(|_, _| Frames::new(90.));
    advance(cx, 0);
    let view = win.root(cx).unwrap();
    let notifications = Rc::new(Cell::new(0));
    let seen = notifications.clone();
    let _sub = cx.update(|cx| cx.observe(&view, move |_, _| seen.set(seen.get() + 1)));
    // Replace the long frame with a shorter one before it comes due.
    advance(cx, 5);
    view.update(cx, |v, cx| { v.behavior.frames.as_mut().unwrap().0 = 16.; cx.notify(); });
    advance(cx, 0);
    let before = notifications.get();
    advance(cx, 16);
    assert_eq!(notifications.get(), before + 1, "the shorter frame must arrive first");
    view.update(cx, |v, cx| { v.behavior.frames = None; cx.notify(); });
    // No view is asking for another frame: neither the already-replaced 90 ms timer,
    // nor the 32 ms timer of the now-removed animation, may notify this live view.
    let settled = notifications.get();
    advance(cx, 100);
    assert_eq!(notifications.get(), settled, "no stale animation wake");
}

#[gpui::test]
fn loop_clock_keeps_90ms_text_frames_and_cancels_on_release(cx: &mut TestAppContext) {
    let win = cx.add_window(|_, _| Frames::new(90.));
    let view = win.root(cx).unwrap();
    let shown = cx.read(|cx| view.read(cx).shown.clone());
    advance(cx, 0);
    let first = shown.borrow().len();
    for text in ["B", "C", "A"] {
        advance(cx, 89);
        assert_ne!(shown.borrow().last().unwrap(), text);
        advance(cx, 1);
        assert_eq!(shown.borrow().last().unwrap(), text);
    }
    assert_eq!(shown.borrow().len(), first + 3);
    let released = view.downgrade();
    drop(view);
    win.update(cx, |_, w, cx| { w.replace_root(cx, |_, _| gpui::Empty); }).unwrap();
    cx.update(|_| ()); // Flush entities released by the replacement draw.
    assert!(!released.is_upgradable());
    cx.update(|cx| {
        let clock = cx.global::<super::LoopClock>();
        assert!(clock.pending.is_empty() && clock.timer.is_none(), "no live animation means no armed timer");
    });
}

#[gpui::test]
fn loop_clock_closing_one_window_keeps_the_shared_view_animating(cx: &mut TestAppContext) {
    let a = cx.add_window(|_, _| Frames::new(90.));
    advance(cx, 0);
    let view = a.root(cx).unwrap();
    let shown = cx.read(|cx| view.read(cx).shown.clone());
    let count_a = shown.borrow().len();
    let b = cx.update(|cx| cx.open_window(Default::default(), |_, _| view.clone())).unwrap();
    advance(cx, 0);
    assert!(shown.borrow().len() > count_a, "the second window rendered the same entity");
    b.update(cx, |_, window, _| window.remove_window()).unwrap();
    advance(cx, 0);
    let before = shown.borrow().len();
    advance(cx, 89);
    assert_eq!(shown.borrow().len(), before);
    advance(cx, 1);
    advance(cx, 90);
    assert_eq!(&shown.borrow()[before..], &["B", "C"], "the first window keeps its own wake");
    a.update(cx, |_, window, _| window.remove_window()).unwrap();
    advance(cx, 0);
    cx.read(|cx| {
        let clock = cx.global::<super::LoopClock>();
        assert!(clock.pending.is_empty() && clock.timer.is_none(), "closing the last window withdraws its wake");
    });
}

#[gpui::test]
fn loop_clock_staggered_views_draw_together(cx: &mut TestAppContext) {
    struct Pair(Entity<Frames>, Option<Entity<Frames>>, Rc<Cell<usize>>);
    impl Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.2.set(self.2.get() + 1);
            div().child(self.0.clone()).children(self.1.clone())
        }
    }
    let pulse = || Frames { behavior: Behavior { loops: [Loop { property: MotionProperty::Opacity, from: 0., to: 1., period: 900., easing: "linear".into() }].into_iter().collect(), ..Default::default() }, shown: Default::default() };
    let draws = Rc::new(Cell::new(0));
    let win = cx.add_window(|_, cx| Pair(cx.new(|_| pulse()), None, draws.clone()));
    let root = win.root(cx).unwrap();
    advance(cx, 8);
    root.update(cx, |p, cx| { p.1 = Some(cx.new(|_| pulse())); cx.notify(); });
    advance(cx, 0);
    let before = draws.get();
    advance(cx, 26); // cross the common ~33 ms boundary
    assert_eq!(draws.get(), before + 1);
    advance(cx, 9); // the second view's old independent timer would fire here
    assert_eq!(draws.get(), before + 1, "staggered loops share the window frame");
}

#[gpui::test]
fn loop_clock_checking_has_no_timer_and_apps_have_separate_epochs(cx: &mut TestAppContext) {
    CHECKING.with(|c| c.set(true));
    let checked = cx.add_window(|_, _| Frames::new(16.));
    CHECKING.with(|c| c.set(false));
    assert!(!cx.read(|cx| cx.has_global::<super::LoopClock>()));
    let view = checked.root(cx).unwrap();
    let shown = cx.read(|cx| view.read(cx).shown.clone());
    let before = shown.borrow().len();
    advance(cx, 100);
    assert_eq!(shown.borrow().len(), before);
    let first = cx.add_window(|_, _| Frames::new(90.)).root(cx).unwrap();
    advance(cx, 0);
    advance(cx, 90);
    let mut other = cx.new_app();
    let second = other.add_window(|_, _| Frames::new(90.)).root(&mut other).unwrap();
    cx.read(|cx| assert_eq!(first.read(cx).shown.borrow().last().unwrap(), "B"));
    other.read(|cx| assert_eq!(second.read(cx).shown.borrow().last().unwrap(), "A"));
    other.quit();
}
