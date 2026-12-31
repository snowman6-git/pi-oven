//! Linux AppImage startup environment setup (Wayland/X11 backend, fcitx/IM modules, NVIDIA DMA-BUF).
//!
//! The AppImage brings its own GTK and WebKit, and with them its own list of input-method modules (no fcitx in it) and,
//! in older builds, its own libwayland. What it is started with is settled here, before GTK reads the environment.
//! A value the person set themselves always wins. Nothing changes outside the AppImage (the native build uses the
//! system's own GTK, modules and drivers).

use std::{env, path::Path};

pub struct Plan {
    pub backend: Option<&'static str>,
    pub im: Option<Option<&'static str>>,
    pub xmodifiers: Option<&'static str>,
    pub no_dmabuf: bool,
}

pub struct Seen<'a> {
    pub wayland_session: bool,
    /// The AppImage still carries libwayland: native Wayland would load it next to the system's Mesa and can crash.
    pub bundled_wayland: bool,
    pub backend: Option<&'a str>,
    pub im: Option<&'a str>,
    pub xmodifiers: Option<&'a str>,
    /// The IM module the person asked for is one the AppImage has.
    pub im_bundled: bool,
    pub nvidia: bool,
    pub dmabuf_set: bool,
}

pub fn plan(s: &Seen) -> Plan {
    // Native Wayland where it is safe: sharp on scaled screens, the GPU path WebKit expects, and the compositor's own
    // text input. X11 (XWayland) otherwise, with Wayland left as a fallback only when the session is Wayland.
    let backend = match s.backend {
        Some(_) => None,
        None if s.wayland_session && !s.bundled_wayland => Some("wayland,x11"),
        None => Some("x11"),
    };
    let on_wayland = match s.backend {
        Some(b) => b.starts_with("wayland"),
        None => s.wayland_session && !s.bundled_wayland,
    };
    // fcitx (fcitx5 included) has no module in the AppImage. Asking for it leaves GTK on its plain fallback: no
    // Korean, or text that is typed but never drawn. On Wayland the compositor carries the input method
    // (text-input), which fcitx5 and ibus both speak; on X11 fcitx5 answers XIM.
    let fcitx = s.im.is_some_and(|m| m.starts_with("fcitx")) || s.xmodifiers.is_some_and(|x| x.contains("fcitx"));
    let (im, xmodifiers) = if fcitx {
        if on_wayland {
            (Some(Some("wayland")), None)
        } else {
            (Some(Some("xim")), s.xmodifiers.is_none().then_some("@im=fcitx"))
        }
    } else if s.im.is_some_and(|m| !m.is_empty()) && !s.im_bundled {
        // another module the AppImage does not have: let GTK choose (Wayland's text input, or its default)
        (Some(on_wayland.then_some("wayland")), None)
    } else {
        (None, None)
    };
    // NVIDIA's driver is where WebKit's DMA-BUF renderer leaves a black window (after minimising, or from the start).
    // Elsewhere it stays on: it is the fast path.
    let no_dmabuf = s.nvidia && !s.dmabuf_set;
    Plan { backend, im, xmodifiers, no_dmabuf }
}

pub fn apply() {
    let Some(appdir) = env::var_os("APPDIR").filter(|_| env::var_os("APPIMAGE").is_some()) else { return };
    let appdir = Path::new(&appdir);
    let get = |k: &str| env::var(k).ok().filter(|v| !v.is_empty());
    let (backend, im, xmod) = (get("GDK_BACKEND"), get("GTK_IM_MODULE"), get("XMODIFIERS"));
    let im_bundled = im.as_deref().is_some_and(|m| {
        m.split(':').all(|m| appdir.join(format!("usr/lib/gtk-3.0/3.0.0/immodules/im-{m}.so")).exists())
    });
    let seen = Seen {
        // only a named Wayland display counts (a session type alone, as under sudo or ssh, has nothing to connect to)
        wayland_session: get("WAYLAND_DISPLAY").is_some(),
        bundled_wayland: appdir.join("usr/lib/libwayland-client.so.0").exists(),
        backend: backend.as_deref(),
        im: im.as_deref(),
        xmodifiers: xmod.as_deref(),
        im_bundled,
        nvidia: Path::new("/proc/driver/nvidia/version").exists(),
        dmabuf_set: env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_some(),
    };
    let p = plan(&seen);
    if let Some(b) = p.backend {
        env::set_var("GDK_BACKEND", b);
    }
    match p.im {
        Some(Some(m)) => env::set_var("GTK_IM_MODULE", m),
        Some(None) => env::remove_var("GTK_IM_MODULE"),
        None => {}
    }
    if let Some(x) = p.xmodifiers {
        env::set_var("XMODIFIERS", x);
    }
    if p.no_dmabuf {
        env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    if env::var_os("PI_OVEN_DEBUG_ENV").is_some() {
        eprintln!(
            "pi-oven env: GDK_BACKEND={:?} GTK_IM_MODULE={:?} XMODIFIERS={:?} WEBKIT_DISABLE_DMABUF_RENDERER={:?}",
            env::var("GDK_BACKEND").ok(),
            env::var("GTK_IM_MODULE").ok(),
            env::var("XMODIFIERS").ok(),
            env::var("WEBKIT_DISABLE_DMABUF_RENDERER").ok()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> Seen<'static> {
        Seen {
            wayland_session: true,
            bundled_wayland: false,
            backend: None,
            im: None,
            xmodifiers: None,
            im_bundled: false,
            nvidia: false,
            dmabuf_set: false,
        }
    }

    #[test]
    fn arch_wayland_with_fcitx5_goes_native_and_types_through_the_compositor() {
        let p = plan(&Seen { im: Some("fcitx"), xmodifiers: Some("@im=fcitx"), ..seen() });
        assert_eq!(p.backend, Some("wayland,x11"));
        assert_eq!(p.im, Some(Some("wayland")));
        assert!(!p.no_dmabuf, "the GPU path stays on away from NVIDIA");
    }

    #[test]
    fn an_old_appimage_with_its_own_libwayland_stays_on_x11_and_uses_xim_for_fcitx() {
        let p = plan(&Seen { bundled_wayland: true, im: Some("fcitx5"), ..seen() });
        assert_eq!(p.backend, Some("x11"));
        assert_eq!(p.im, Some(Some("xim")));
        assert_eq!(p.xmodifiers, Some("@im=fcitx"));
    }

    #[test]
    fn what_the_person_set_wins() {
        let p = plan(&Seen {
            backend: Some("x11"),
            im: Some("ibus"),
            im_bundled: true,
            dmabuf_set: true,
            nvidia: true,
            ..seen()
        });
        assert_eq!(p.backend, None);
        assert!(p.im.is_none() && p.xmodifiers.is_none());
        assert!(!p.no_dmabuf);
    }

    #[test]
    fn nvidia_turns_off_only_the_dmabuf_renderer() {
        assert!(plan(&Seen { nvidia: true, ..seen() }).no_dmabuf);
    }

    #[test]
    fn a_module_the_appimage_lacks_is_dropped() {
        assert_eq!(plan(&Seen { im: Some("uim"), ..seen() }).im, Some(Some("wayland")));
        assert_eq!(plan(&Seen { wayland_session: false, im: Some("uim"), ..seen() }).im, Some(None));
    }
}
