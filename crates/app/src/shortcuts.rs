//! Shortcuts that work in any app, through the desktop's GlobalShortcuts portal (GNOME 48 or
//! later, KDE Plasma). The desktop asks you to confirm the keys the first time, keeps them for
//! Vinile, and can show its own page for changing them.
//!
//! The portal is spoken to over its own D-Bus connection: an app that isn't sandboxed says who
//! it is (`org.freedesktop.host.portal.Registry`) before its first portal call on a connection,
//! which a fresh connection guarantees.

use std::cell::Cell;

use gtk::gio;
use gtk::glib::variant::ObjectPath;
use gtk::glib::prelude::*;
use gtk::glib::{Variant, VariantDict, VariantTy};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";

/// (id, what it does, the keys suggested the first time: free on GNOME and KDE; empty: none).
pub const SHORTCUTS: [(&str, &str, &str); 5] = [
    ("play-pause", "Play or pause", "CTRL+ALT+space"),
    ("previous", "Previous track", "CTRL+ALT+Page_Up"),
    ("next", "Next track", "CTRL+ALT+Page_Down"),
    ("like", "Like or unlike the playing track", ""),
    ("show", "Show Vinile", ""),
];

/// Each shortcut's keys as the desktop describes them ("Ctrl+Alt+Space"), by id; empty: none.
pub type Keys = Vec<(String, String)>;

pub struct Session {
    conn: gio::DBusConnection,
    handle: String,
    /// The desktop can show its own page for changing the keys (portal version 2).
    pub can_configure: bool,
    _signals: Vec<gio::SignalSubscription>,
}

impl Session {
    /// Open the desktop's page for changing the keys.
    pub fn configure(&self) {
        let Ok(handle) = ObjectPath::try_from(self.handle.clone()) else { return };
        let args = configure_args(&handle);
        self.conn.call(Some(PORTAL), PATH, IFACE, "ConfigureShortcuts", Some(&args), None, gio::DBusCallFlags::NONE, -1, None::<&gio::Cancellable>, |r| {
            if let Err(e) = r {
                tracing::warn!("shortcuts: could not open the desktop's settings: {e}");
            }
        });
    }

    /// End the session: the keys stop reaching Vinile (the desktop still remembers them).
    pub fn close(&self) {
        self.conn.call(Some(PORTAL), &self.handle, "org.freedesktop.portal.Session", "Close", None, None, gio::DBusCallFlags::NONE, -1, None::<&gio::Cancellable>, |_| {});
    }
}

// The portal's arguments. Every `a{sv}` goes in as a dictionary of its own: a `Variant` inside a
// Rust tuple would be boxed (`v`), which the portal refuses ("Type of message, “(sv)”, does not
// match expected type “(sa{sv})”").

/// `Register(s app_id, a{sv} options)`.
fn register_args(app_id: &str) -> Variant {
    Variant::tuple_from_iter([app_id.to_variant(), VariantDict::new(None).end()])
}

/// `CreateSession(a{sv} options)`.
fn create_session_args(token: &str) -> Variant {
    let o = VariantDict::new(None);
    o.insert("handle_token", token);
    o.insert("session_handle_token", token);
    Variant::tuple_from_iter([o.end()])
}

/// `BindShortcuts(o session_handle, a(sa{sv}) shortcuts, s parent_window, a{sv} options)`.
fn bind_args(session: &ObjectPath, token: &str) -> Variant {
    let wanted = SHORTCUTS.iter().map(|(id, what, keys)| {
        let d = VariantDict::new(None);
        d.insert("description", *what);
        if !keys.is_empty() {
            d.insert("preferred_trigger", *keys);
        }
        Variant::tuple_from_iter([id.to_variant(), d.end()])
    });
    let wanted = Variant::array_from_iter_with_type(VariantTy::new("(sa{sv})").expect("type"), wanted);
    let o = VariantDict::new(None);
    o.insert("handle_token", token);
    Variant::tuple_from_iter([session.to_variant(), wanted, "".to_variant(), o.end()])
}

/// `ConfigureShortcuts(o session_handle, s parent_window, a{sv} options)`.
fn configure_args(session: &ObjectPath) -> Variant {
    Variant::tuple_from_iter([session.to_variant(), "".to_variant(), VariantDict::new(None).end()])
}

/// What a D-Bus error says, without its `GDBus.Error:…:` prefix.
fn said(mut e: gtk::glib::Error) -> String {
    gio::DBusError::strip_remote_error(&mut e);
    e.message().to_string()
}

fn keys(v: Option<Variant>) -> Keys {
    let list: Vec<(String, VariantDict)> = v.and_then(|v| v.get()).unwrap_or_default();
    list.into_iter().map(|(id, d)| (id, d.lookup::<String>("trigger_description").ok().flatten().unwrap_or_default())).collect()
}

/// A portal request: call `method` of portal interface `iface`, then wait for its `Response`
/// (which may take as long as you spend in the desktop's dialog). `args` gets the token to pass
/// as `handle_token`.
pub async fn request(conn: &gio::DBusConnection, iface: &str, method: &str, args: impl FnOnce(&str) -> Variant) -> Result<VariantDict, String> {
    thread_local! {
        static N: Cell<u32> = const { Cell::new(0) };
    }
    let token = format!("vinile{}", N.with(|n| {
        n.set(n.get() + 1);
        n.get()
    }));
    let sender = conn.unique_name().ok_or("not connected to the session bus")?;
    let path = format!("{PATH}/request/{}/{token}", sender.trim_start_matches(':').replace('.', "_"));
    let (tx, rx) = async_channel::bounded::<(u32, VariantDict)>(1);
    // Listen before asking, so the answer can't come first.
    let _answer = conn.subscribe_to_signal(Some(PORTAL), Some("org.freedesktop.portal.Request"), Some("Response"), Some(&path), None, gio::DBusSignalFlags::NONE, move |s| {
        if let Some(r) = s.parameters.get::<(u32, VariantDict)>() {
            let _ = tx.try_send(r);
        }
    });
    conn.call_future(Some(PORTAL), PATH, iface, method, Some(&args(&token)), None, gio::DBusCallFlags::NONE, -1)
        .await
        .map_err(said)?;
    match rx.recv().await.map_err(|_| "the desktop didn't answer")? {
        (0, results) => Ok(results),
        (1, _) => Err("not confirmed".into()),
        _ => Err("the desktop refused".into()),
    }
}

/// Start a session and bind the shortcuts. `activated` gets a shortcut's id each time its keys
/// are pressed, `changed` the keys whenever the desktop says they changed.
pub async fn start(app_id: &str, activated: impl Fn(&str) + 'static, changed: impl Fn(Keys) + 'static) -> Result<(Session, Keys), String> {
    let addr = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, None::<&gio::Cancellable>).map_err(|e| e.message().to_string())?;
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    let conn = gio::DBusConnection::for_address_future(&addr, flags, None).await.map_err(|e| e.message().to_string())?;
    // Say who we are first (only possible, and only needed, outside a sandbox). Older portals
    // don't have the registry: they go by how the app was started.
    // The desktop knows an app by its launcher entry (`<app id>.desktop`), which a package
    // installs: running from the build folder, it has none.
    let id = register_args(app_id);
    let unknown = match conn.call_future(Some(PORTAL), PATH, "org.freedesktop.host.portal.Registry", "Register", Some(&id), None, gio::DBusCallFlags::NONE, 5000).await {
        Ok(_) => false,
        Err(e) => {
            let e = said(e);
            tracing::info!("shortcuts: the portal registry said: {e}");
            e.contains("not found")
        }
    };
    let not_installed = |e: String| {
        if unknown { "your desktop only gives shortcuts to installed apps, and this Vinile isn't installed (it has no launcher entry)".to_string() } else { e }
    };
    let version = conn
        .call_future(Some(PORTAL), PATH, "org.freedesktop.DBus.Properties", "Get", Some(&(IFACE, "version").to_variant()), None, gio::DBusCallFlags::NONE, 5000)
        .await
        .ok()
        .and_then(|v| v.child_value(0).as_variant())
        .and_then(|v| v.get::<u32>())
        .ok_or("your desktop doesn't offer shortcuts to apps (GNOME 48 or later and KDE Plasma do)")?;

    let created = request(&conn, IFACE, "CreateSession", create_session_args)
    .await
    .map_err(not_installed)?;
    let handle = created
        .lookup_value("session_handle", None)
        .and_then(|v| v.str().map(String::from).or_else(|| v.get::<ObjectPath>().map(|p| p.as_str().to_string())))
        .ok_or("the desktop didn't start a session")?;
    let session_path = ObjectPath::try_from(handle.clone()).map_err(|_| "the desktop gave a bad session")?;

    let bound = request(&conn, IFACE, "BindShortcuts", |token| bind_args(&session_path, token)).await?;

    let mine = handle.clone();
    let on_key = conn.subscribe_to_signal(Some(PORTAL), Some(IFACE), Some("Activated"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |s| {
        if let Some((session, id, _, _)) = s.parameters.get::<(ObjectPath, String, u64, VariantDict)>()
            && session.as_str() == mine
        {
            activated(&id);
        }
    });
    let mine = handle.clone();
    let on_change = conn.subscribe_to_signal(Some(PORTAL), Some(IFACE), Some("ShortcutsChanged"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |s| {
        if s.parameters.child_value(0).str() == Some(mine.as_str()) {
            changed(keys(Some(s.parameters.child_value(1))));
        }
    });
    let keys = keys(bound.lookup_value("shortcuts", None));
    Ok((Session { conn, handle, can_configure: version >= 2, _signals: vec![on_key, on_change] }, keys))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signatures the portal publishes (`gdbus introspect` on org.freedesktop.portal.Desktop).
    #[test]
    fn arguments_have_the_portals_types() {
        let session = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/1_2/vinile1".to_string()).unwrap();
        assert_eq!(register_args("io.github.ahmuro.Vinile").type_().as_str(), "(sa{sv})");
        assert_eq!(create_session_args("vinile1").type_().as_str(), "(a{sv})");
        assert_eq!(bind_args(&session, "vinile2").type_().as_str(), "(oa(sa{sv})sa{sv})");
        assert_eq!(configure_args(&session).type_().as_str(), "(osa{sv})");
    }

    #[test]
    fn every_shortcut_is_offered_with_its_description() {
        let session = ObjectPath::try_from("/s/1".to_string()).unwrap();
        let wanted = bind_args(&session, "t").child_value(1);
        assert_eq!(wanted.n_children(), SHORTCUTS.len());
        let (id, d) = wanted.child_value(0).get::<(String, VariantDict)>().unwrap();
        assert_eq!(id, "play-pause");
        assert_eq!(d.lookup::<String>("description").unwrap().as_deref(), Some("Play or pause"));
        assert_eq!(d.lookup::<String>("preferred_trigger").unwrap().as_deref(), Some("CTRL+ALT+space"));
        let (_, like) = wanted.child_value(3).get::<(String, VariantDict)>().unwrap();
        assert!(!like.contains("preferred_trigger"));
    }
}
