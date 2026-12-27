//! Interned X11 atoms used by the surface windows and XDND.

use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// All atoms interned once at surface host startup.
#[derive(Debug, Clone, Copy)]
pub(super) struct Atoms {
    pub wm_protocols: u32,
    pub wm_delete_window: u32,
    pub net_wm_name: u32,
    pub utf8_string: u32,
    pub net_wm_pid: u32,
    pub net_wm_window_type: u32,
    pub net_wm_window_type_normal: u32,
    pub net_wm_window_type_dialog: u32,
    pub net_wm_window_type_utility: u32,
    pub net_active_window: u32,
    pub motif_wm_hints: u32,
    pub xdnd_aware: u32,
    pub xdnd_enter: u32,
    pub xdnd_position: u32,
    pub xdnd_status: u32,
    pub xdnd_drop: u32,
    pub xdnd_finished: u32,
    pub xdnd_leave: u32,
    pub xdnd_selection: u32,
    pub xdnd_type_list: u32,
    pub xdnd_action_copy: u32,
    pub text_uri_list: u32,
    pub incr: u32,
    pub xdnd_data: u32,
}

const NAMES: [&str; 20] = [
    "_NET_WM_NAME",
    "UTF8_STRING",
    "_NET_WM_PID",
    "_NET_WM_WINDOW_TYPE",
    "_NET_WM_WINDOW_TYPE_NORMAL",
    "_NET_WM_WINDOW_TYPE_DIALOG",
    "_NET_WM_WINDOW_TYPE_UTILITY",
    "_NET_ACTIVE_WINDOW",
    "_MOTIF_WM_HINTS",
    "XdndAware",
    "XdndEnter",
    "XdndPosition",
    "XdndStatus",
    "XdndDrop",
    "XdndFinished",
    "XdndLeave",
    "XdndSelection",
    "XdndTypeList",
    "XdndActionCopy",
    "text/uri-list",
];

impl Atoms {
    /// Interns every atom this backend uses.
    pub(super) fn intern(conn: &RustConnection) -> Result<Self, String> {
        let mut atoms = Vec::with_capacity(NAMES.len());
        for name in NAMES {
            atoms.push(
                intern(conn, name.as_bytes())
                    .ok_or_else(|| format!("could not intern the X11 atom named {name}"))?,
            );
        }
        let xdnd_data = intern(conn, b"REIMS_STUDIO_XDND_DATA")
            .ok_or_else(|| String::from("could not intern the X11 XDND data atom"))?;
        let wm_protocols = intern(conn, b"WM_PROTOCOLS")
            .ok_or_else(|| String::from("could not intern WM_PROTOCOLS"))?;
        let wm_delete_window = intern(conn, b"WM_DELETE_WINDOW")
            .ok_or_else(|| String::from("could not intern WM_DELETE_WINDOW"))?;
        Ok(Self {
            wm_protocols,
            wm_delete_window,
            net_wm_name: atoms[0],
            utf8_string: atoms[1],
            net_wm_pid: atoms[2],
            net_wm_window_type: atoms[3],
            net_wm_window_type_normal: atoms[4],
            net_wm_window_type_dialog: atoms[5],
            net_wm_window_type_utility: atoms[6],
            net_active_window: atoms[7],
            motif_wm_hints: atoms[8],
            xdnd_aware: atoms[9],
            xdnd_enter: atoms[10],
            xdnd_position: atoms[11],
            xdnd_status: atoms[12],
            xdnd_drop: atoms[13],
            xdnd_finished: atoms[14],
            xdnd_leave: atoms[15],
            xdnd_selection: atoms[16],
            xdnd_type_list: atoms[17],
            xdnd_action_copy: atoms[18],
            text_uri_list: atoms[19],
            incr: intern(conn, b"INCR")
                .ok_or_else(|| String::from("could not intern the X11 INCR atom"))?,
            xdnd_data,
        })
    }
}

/// Interns one atom, returning `None` when the server rejects the request.
pub(super) fn intern(conn: &RustConnection, name: &[u8]) -> Option<u32> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|reply| reply.atom)
}

/// The subset of atoms needed by the separate drag-out source connection.
#[derive(Debug, Clone, Copy)]
pub(super) struct DragAtoms {
    pub xdnd_aware: u32,
    pub xdnd_enter: u32,
    pub xdnd_position: u32,
    pub xdnd_status: u32,
    pub xdnd_drop: u32,
    pub xdnd_finished: u32,
    pub xdnd_leave: u32,
    pub xdnd_selection: u32,
    pub xdnd_action_copy: u32,
    pub text_uri_list: u32,
    pub targets: u32,
    pub timestamp: u32,
}

impl DragAtoms {
    /// Interns the atoms used by the XDND drag source.
    pub(super) fn intern(conn: &RustConnection) -> Result<Self, String> {
        let intern = |name: &[u8]| {
            intern(conn, name)
                .ok_or_else(|| format!("could not intern atom {}", String::from_utf8_lossy(name)))
        };
        Ok(Self {
            xdnd_aware: intern(b"XdndAware")?,
            xdnd_enter: intern(b"XdndEnter")?,
            xdnd_position: intern(b"XdndPosition")?,
            xdnd_status: intern(b"XdndStatus")?,
            xdnd_drop: intern(b"XdndDrop")?,
            xdnd_finished: intern(b"XdndFinished")?,
            xdnd_leave: intern(b"XdndLeave")?,
            xdnd_selection: intern(b"XdndSelection")?,
            xdnd_action_copy: intern(b"XdndActionCopy")?,
            text_uri_list: intern(b"text/uri-list")?,
            targets: intern(b"TARGETS")?,
            timestamp: intern(b"TIMESTAMP")?,
        })
    }
}
