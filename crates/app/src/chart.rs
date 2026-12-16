//! Column charts for Insights, drawn natively so they match the theme: one hue (the accent,
//! from the widget's CSS colour), thin columns with rounded tops and a 2 px gap, a faint
//! baseline, sparse labels under it, and a tooltip plus highlight for the column under the
//! pointer.

use std::cell::{Cell, RefCell};

use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Columns {
        pub values: RefCell<Vec<f64>>,
        /// Top of the scale (0: the largest value), so strips can share one.
        pub max: Cell<f64>,
        pub labels: RefCell<Vec<(usize, String)>>,
        pub tips: RefCell<Vec<String>>,
        pub hover: Cell<Option<usize>>,
        pub height: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Columns {
        const NAME: &'static str = "SnColumns";
        type Type = super::Columns;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Columns {}

    impl WidgetImpl for Columns {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (120, 480, -1, -1),
                _ => (self.height.get(), self.height.get(), -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let values = self.values.borrow();
            if values.is_empty() || w <= 0.0 {
                return;
            }
            let labels = self.labels.borrow();
            let label_h = if labels.is_empty() { 0.0 } else { 18.0 };
            let plot_h = (h - label_h).max(1.0);
            let n = values.len() as f32;
            let slot = w / n;
            let gap = if slot >= 6.0 { 2.0 } else { 1.0 };
            // Thin marks: a column never gets wider than 28 px, centred in its slot.
            let bar_w = (slot - gap).clamp(1.0, 28.0);
            let max = if self.max.get() > 0.0 { self.max.get() } else { values.iter().cloned().fold(0.0, f64::max) };
            let accent = widget.color();
            let hover = self.hover.get();
            for (i, &v) in values.iter().enumerate() {
                if v <= 0.0 || max <= 0.0 {
                    continue;
                }
                let bh = ((v / max) as f32 * (plot_h - 1.0)).max(2.0);
                let rect = graphene::Rect::new(i as f32 * slot + (slot - bar_w) / 2.0, plot_h - bh, bar_w, bh);
                let r = 4.0_f32.min(bar_w / 2.0).min(bh);
                let corner = graphene::Size::new(r, r);
                let flat = graphene::Size::new(0.0, 0.0);
                let alpha = match hover {
                    Some(x) if x != i => 0.45,
                    _ => 1.0,
                };
                let color = gdk::RGBA::new(accent.red(), accent.green(), accent.blue(), accent.alpha() * alpha);
                snapshot.push_rounded_clip(&gsk::RoundedRect::new(rect, corner, corner, flat, flat));
                snapshot.append_color(&color, &rect);
                snapshot.pop();
            }
            let faint = gdk::RGBA::new(1.0, 1.0, 1.0, 0.12);
            snapshot.append_color(&faint, &graphene::Rect::new(0.0, plot_h, w, 1.0));
            let ink = gdk::RGBA::new(1.0, 1.0, 1.0, 0.4);
            for (i, text) in labels.iter() {
                let layout = widget.create_pango_layout(Some(text));
                let (lw, _) = layout.pixel_size();
                let x = (*i as f32 * slot + slot / 2.0 - lw as f32 / 2.0).clamp(0.0, (w - lw as f32).max(0.0));
                snapshot.save();
                snapshot.translate(&graphene::Point::new(x, plot_h + 3.0));
                snapshot.append_layout(&layout, &ink);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct Columns(ObjectSubclass<imp::Columns>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Columns {
    /// `labels`: (column, text) under the axis; `tips`: one per column.
    pub fn new(values: Vec<f64>, labels: Vec<(usize, String)>, tips: Vec<String>, height: i32) -> Self {
        let obj: Self = glib::Object::new();
        obj.add_css_class("sn-chart");
        let imp = obj.imp();
        imp.height.set(height + if labels.is_empty() { 0 } else { 18 });
        *imp.values.borrow_mut() = values;
        *imp.labels.borrow_mut() = labels;
        *imp.tips.borrow_mut() = tips;
        obj.set_has_tooltip(true);
        let column = |c: &Columns, x: f64| -> Option<usize> {
            let n = c.imp().values.borrow().len();
            let w = c.width() as f64;
            (n > 0 && w > 0.0 && x >= 0.0).then(|| ((x / w * n as f64) as usize).min(n - 1))
        };
        obj.connect_query_tooltip(move |c, x, _y, _kb, tip| {
            let Some(i) = column(c, x as f64) else { return false };
            let tips = c.imp().tips.borrow();
            match tips.get(i) {
                Some(t) if !t.is_empty() => {
                    tip.set_text(Some(t));
                    true
                }
                _ => false,
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let weak = obj.downgrade();
        motion.connect_motion(move |_, x, _| {
            if let Some(c) = weak.upgrade() {
                let i = column(&c, x);
                if c.imp().hover.replace(i) != i {
                    c.queue_draw();
                }
            }
        });
        let weak = obj.downgrade();
        motion.connect_leave(move |_| {
            if let Some(c) = weak.upgrade()
                && c.imp().hover.replace(None).is_some()
            {
                c.queue_draw();
            }
        });
        obj.add_controller(motion);
        obj
    }

    /// Use this top of scale instead of the largest value (strips that share a scale).
    pub fn with_max(self, max: f64) -> Self {
        self.imp().max.set(max);
        self
    }
}
