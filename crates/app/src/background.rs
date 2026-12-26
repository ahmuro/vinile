//! Work off the main thread whose result comes back to it.

use gtk::{gio, glib};

/// Run `work` on a thread; `done` gets its result on the main loop. It always gets one, or
/// whoever waits for it ("Restoring…") would wait for ever: a panic in `work` is an error too.
pub fn run<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(anyhow::Result<T>) + 'static) {
    glib::spawn_future_local(async move {
        // (GLib's own result is an error only for a panic, which `contained` takes first.)
        let r = gio::spawn_blocking(move || vinile_library::contained(work)).await;
        done(r.unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside Vinile"))));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn the_result_always_comes_back() {
        let ctx = glib::MainContext::new();
        let got = Rc::new(RefCell::new(Vec::new()));
        ctx.with_thread_default(|| {
            let works: [fn() -> anyhow::Result<i32>; 3] = [|| Ok(3), || anyhow::bail!("no"), || panic!("a damaged file")];
            for (i, w) in works.into_iter().enumerate() {
                let g = got.clone();
                run(w, move |r| g.borrow_mut().push((i, r.ok())));
            }
            while got.borrow().len() < 3 {
                ctx.iteration(true);
            }
        })
        .unwrap();
        got.borrow_mut().sort();
        assert_eq!(*got.borrow(), [(0, Some(3)), (1, None), (2, None)]);
    }
}
