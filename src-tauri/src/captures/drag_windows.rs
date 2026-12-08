//! Windows: dragging a capture's PNG out of the quick access card into
//! another app (File Explorer, a chat, a mail). The webview can't hand a
//! file to an OLE drag, so the card asks for this when a drag starts on
//! its thumbnail: the shell's own data object for the file, and a drop
//! source that follows the left button. Runs on the UI thread, which
//! has OLE initialized (tao does it for file drops).

use std::path::Path;

use windows::core::{implement, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape_pressed: BOOL, key_state: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape_pressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if key_state.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Drags `path` (a copy) until the button is let go; must run on the UI
/// thread while the left button is down.
pub fn drag_file(path: &Path) -> Result<(), String> {
    // SAFETY: COM calls on the UI thread with live interfaces.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None).map_err(|error| error.to_string())?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject).map_err(|error| error.to_string())?;
        let source: IDropSource = Source.into();
        let mut effect = DROPEFFECT(0);
        let _ = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
    }
    Ok(())
}
