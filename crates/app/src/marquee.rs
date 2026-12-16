//! A one-line label no wider than `max` pixels. Longer text waits, then scrolls slowly round
//! in a loop (a second copy follows a gap behind) until its start is back in place, and waits
//! again. It fades out at the edges where it is cut, and stays still while the desktop has
//! animations turned off.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

/// Pixels per second.
const SPEED: f64 = 30.0;
/// The pause with the start of the text in place, in milliseconds.
const REST: u32 = 2500;
/// The space between the end of the text and the copy that follows it.
const GAP: f64 = 48.0;
/// Width of the fade at a cut edge.
const FADE: f32 = 18.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Marquee {
        pub label: RefCell<Option<gtk::Label>>,
        pub max: Cell<i32>,
        /// How far the text is scrolled, in pixels.
        pub offset: Cell<f64>,
        /// How much wider the text is than the widget.
        pub overflow: Cell<f64>,
        /// The text's own width.
        pub span: Cell<f64>,
        /// Bumped to cancel the running cycle (new text, a new width, unmapped).
        pub turn: Cell<u64>,
        pub anim: RefCell<Option<adw::TimedAnimation>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Marquee {
        const NAME: &'static str = "SnMarquee";
        type Type = super::Marquee;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Marquee {
        fn dispose(&self) {
            if let Some(l) = self.label.borrow_mut().take() {
                l.unparent();
            }
        }
    }

    impl WidgetImpl for Marquee {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(l) = self.label.borrow().clone() else { return (0, 0, -1, -1) };
            match orientation {
                gtk::Orientation::Horizontal => {
                    let (_, nat, _, _) = l.measure(orientation, -1);
                    (0, nat.min(self.max.get()), -1, -1)
                }
                _ => l.measure(orientation, for_size),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(l) = self.label.borrow().clone() else { return };
            let (_, nat, _, _) = l.measure(gtk::Orientation::Horizontal, -1);
            l.allocate(nat.max(width), height, baseline, None);
            let overflow = (nat - width).max(0) as f64;
            if (overflow - self.overflow.get()).abs() > 0.5 || (nat as f64 - self.span.get()).abs() > 0.5 {
                self.overflow.set(overflow);
                self.span.set(nat as f64);
                // Not from inside the allocation: start over just after it.
                let w = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(m) = w.upgrade() {
                        m.restart();
                    }
                });
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let Some(l) = self.label.borrow().clone() else { return };
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let (offset, overflow) = (self.offset.get() as f32, self.overflow.get() as f32);
            let lap = (self.span.get() + GAP) as f32;
            if overflow <= 0.0 {
                obj.snapshot_child(&l, snapshot);
                return;
            }
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.push_clip(&bounds);
            // Fade where text is cut off: on the right always (the copy follows), on the left
            // while it moves.
            let f = (FADE / w).min(0.5);
            let left = if offset > 0.5 { 0.0 } else { 1.0 };
            let right = 0.0;
            let alpha = |a: f32| gtk::gdk::RGBA::new(0.0, 0.0, 0.0, a);
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w, 0.0),
                &[
                    gsk::ColorStop::new(0.0, alpha(left)),
                    gsk::ColorStop::new(f, alpha(1.0)),
                    gsk::ColorStop::new(1.0 - f, alpha(1.0)),
                    gsk::ColorStop::new(1.0, alpha(right)),
                ],
            );
            snapshot.pop();
            snapshot.translate(&graphene::Point::new(-offset, 0.0));
            obj.snapshot_child(&l, snapshot);
            if offset > 0.5 {
                snapshot.translate(&graphene::Point::new(lap, 0.0));
                obj.snapshot_child(&l, snapshot);
            }
            snapshot.pop();
            snapshot.pop();
        }

        fn map(&self) {
            self.parent_map();
            self.obj().restart();
        }

        fn unmap(&self) {
            self.obj().stop();
            self.parent_unmap();
        }
    }
}

glib::wrapper! {
    pub struct Marquee(ObjectSubclass<imp::Marquee>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Marquee {
    /// A label with this CSS class, at most `max` pixels wide.
    pub fn new(class: &str, max: i32) -> Self {
        let obj: Self = glib::Object::new();
        let l = gtk::Label::new(None);
        l.set_xalign(0.0);
        l.set_single_line_mode(true);
        if !class.is_empty() {
            l.add_css_class(class);
        }
        l.set_parent(&obj);
        let imp = obj.imp();
        *imp.label.borrow_mut() = Some(l);
        imp.max.set(max);
        obj.set_overflow(gtk::Overflow::Hidden);
        obj.set_accessible_role(gtk::AccessibleRole::Label);
        obj
    }

    fn label(&self) -> gtk::Label {
        self.imp().label.borrow().clone().expect("label")
    }

    pub fn text(&self) -> glib::GString {
        self.label().text()
    }

    pub fn set_text(&self, text: &str) {
        let l = self.label();
        if l.text() == text {
            return;
        }
        l.set_text(text);
        self.update_property(&[gtk::accessible::Property::Label(text)]);
        self.restart();
    }

    fn stop(&self) {
        let imp = self.imp();
        imp.turn.set(imp.turn.get() + 1);
        if let Some(a) = imp.anim.borrow_mut().take() {
            a.pause();
        }
    }

    /// Back to the start, then scroll if the text doesn't fit.
    fn restart(&self) {
        self.stop();
        self.imp().offset.set(0.0);
        self.queue_draw();
        if self.imp().overflow.get() > 0.0 && self.is_mapped() && self.settings().is_gtk_enable_animations() {
            self.rest();
        }
    }

    /// Wait with the start of the text in place, then go round once.
    fn rest(&self) {
        let turn = self.imp().turn.get();
        let w = self.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(REST as u64), move || {
            if let Some(m) = w.upgrade()
                && m.imp().turn.get() == turn
            {
                m.scroll();
            }
        });
    }

    /// One lap: the text moves left by its width and the gap, which brings the copy behind it
    /// to exactly where the text started.
    fn scroll(&self) {
        let imp = self.imp();
        let lap = imp.span.get() + GAP;
        let w = self.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |v| {
            if let Some(m) = w.upgrade() {
                m.imp().offset.set(v);
                m.queue_draw();
            }
        });
        let a = adw::TimedAnimation::new(self, 0.0, lap, ((lap / SPEED) * 1000.0) as u32, target);
        a.set_easing(adw::Easing::Linear);
        let (w, turn) = (self.downgrade(), imp.turn.get());
        a.connect_done(move |_| {
            if let Some(m) = w.upgrade()
                && m.imp().turn.get() == turn
            {
                // The copy now stands where the text began: swap back without a jump.
                m.imp().offset.set(0.0);
                m.queue_draw();
                m.rest();
            }
        });
        *imp.anim.borrow_mut() = Some(a.clone());
        a.play();
    }
}
