//! Decorative background layer: draws a texture scaled to cover its allocation, at a given
//! opacity. It measures as 0×0 so it never influences layout (heroes size to their content).

use std::cell::{Cell, RefCell};

use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Backdrop {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub opacity: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Backdrop {
        const NAME: &'static str = "SnBackdrop";
        type Type = super::Backdrop;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Backdrop {}

    impl WidgetImpl for Backdrop {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let Some(tex) = self.texture.borrow().clone() else { return };
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let (tw, th) = (tex.width() as f32, tex.height() as f32);
            let scale = (w / tw).max(h / th);
            let (dw, dh) = (tw * scale, th * scale);
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, w, h));
            snapshot.push_opacity(self.opacity.get());
            snapshot.append_texture(&tex, &graphene::Rect::new((w - dw) / 2.0, (h - dh) / 2.0, dw, dh));
            snapshot.pop();
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Backdrop(ObjectSubclass<imp::Backdrop>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Backdrop {
    pub fn new(texture: &gdk::Texture, opacity: f64) -> Self {
        let obj: Self = glib::Object::new();
        *obj.imp().texture.borrow_mut() = Some(texture.clone());
        obj.imp().opacity.set(opacity);
        obj
    }
}
