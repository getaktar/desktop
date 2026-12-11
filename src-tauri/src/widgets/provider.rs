//! The Widgets Board's provider: aktar.exe started by COM with
//! `--widget-provider` (packaging/msix/AppxManifest.xml declares the class
//! and the `com.microsoft.windows.widgets` extension). The board asks it
//! for each widget's card (`IWidgetProvider`), drawn from the snapshot the
//! app wrote; the process exits once the board lets go of it. The app also
//! redraws every widget itself after writing a new snapshot
//! (`refresh_all`), so the provider doesn't have to be running for that.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, BOOL, GUID, HSTRING};
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_POINTER};
use windows::Win32::System::Com::{
    CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED,
    REGCLS_MULTIPLEUSE,
};

use super::bindings::Microsoft::Windows::Widgets::Providers::{
    IWidgetProvider, IWidgetProvider_Impl, WidgetActionInvokedArgs, WidgetContext, WidgetContextChangedArgs, WidgetManager,
    WidgetUpdateRequestOptions,
};
use super::bindings::Microsoft::Windows::Widgets::WidgetSize;
use super::cards::{self, Kind, Size};
use super::Snapshot;

/// What the manifest starts the COM server with.
pub const SERVER_FLAG: &str = "--widget-provider";

/// The class in packaging/msix/AppxManifest.xml (com:Class and the widget
/// extension's CreateInstance ClassId).
const PROVIDER_CLSID: GUID = GUID::from_u128(0x7d110bb7_3bf5_4ec1_bfe0_087af960087a);

/// How long a row says "Copied".
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Providers the board holds right now; the server exits once there are
/// none for a while.
static LIVE: AtomicUsize = AtomicUsize::new(0);
static ACTIVITY: Mutex<Option<Sender<()>>> = Mutex::new(None);
/// Per widget: the upload whose link was just copied, and when.
static COPIED: Mutex<Option<HashMap<String, (String, Instant)>>> = Mutex::new(None);

fn touch() {
    if let Some(sender) = ACTIVITY.lock().unwrap().as_ref() {
        let _ = sender.send(());
    }
}

fn size_of(size: WidgetSize) -> Size {
    match size {
        WidgetSize::Small => Size::Small,
        WidgetSize::Large => Size::Large,
        _ => Size::Medium,
    }
}

fn copied_in(widget_id: &str) -> Option<String> {
    let copied = COPIED.lock().unwrap();
    let (id, at) = copied.as_ref()?.get(widget_id)?;
    (at.elapsed() < COPIED_FOR).then(|| id.clone())
}

/// Sends one widget its card.
fn render(manager: &WidgetManager, widget_id: &HSTRING, kind: Kind, size: Size, folder: Option<&Path>, snapshot: Option<&Snapshot>) -> windows::core::Result<()> {
    let words = |key: &str| -> String {
        snapshot
            .and_then(|snapshot| snapshot.strings.get(key))
            .cloned()
            .unwrap_or_else(|| crate::i18n::tr(key, &[]))
    };
    let thumbnail = |name: &str| -> Option<String> {
        let path = super::thumbnail_path(folder?, name)?;
        Some(cards::png_data_uri(&std::fs::read(path).ok()?))
    };
    let copied = copied_in(&widget_id.to_string());
    let card = cards::card(kind, size, snapshot, &cards::Context { words: &words, thumbnail: &thumbnail, copied: copied.as_deref() });
    let options = WidgetUpdateRequestOptions::CreateInstance(widget_id)?;
    options.SetTemplate(&HSTRING::from(card.template))?;
    options.SetData(&HSTRING::from(card.data))?;
    manager.UpdateWidget(&options)
}

fn render_context(context: &WidgetContext) -> windows::core::Result<()> {
    let Some(kind) = Kind::from_definition(&context.DefinitionId()?.to_string()) else { return Ok(()) };
    let folder = super::folder();
    let snapshot = folder.as_deref().and_then(super::read);
    render(&WidgetManager::GetDefault()?, &context.Id()?, kind, size_of(context.Size()?), folder.as_deref(), snapshot.as_ref())
}

/// Redraws every widget on the board. The app calls it after writing a
/// snapshot; failing (no widgets, no Windows App Runtime) is fine.
pub fn refresh_all(folder: &Path, snapshot: Option<&Snapshot>) {
    let result = (|| -> windows::core::Result<()> {
        let manager = WidgetManager::GetDefault()?;
        for id in manager.GetWidgetIds()?.iter() {
            let context = manager.GetWidgetInfo(id)?.WidgetContext()?;
            let Some(kind) = Kind::from_definition(&context.DefinitionId()?.to_string()) else { continue };
            render(&manager, id, kind, size_of(context.Size()?), Some(folder), snapshot)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        log::info!("Widgets not redrawn: {error}");
    }
}

/// Hands a link to Aktar: a new aktar.exe passes it to the running copy
/// (or starts Aktar with it), as File Explorer's menu does with paths.
fn open_in_aktar(argument: Option<&str>) {
    // The board just took the click; let Aktar's window come to the front.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY) };
    let Ok(exe) = std::env::current_exe() else { return };
    let mut command = std::process::Command::new(exe);
    if let Some(argument) = argument {
        command.arg(argument);
    }
    let _ = command.spawn();
}

/// The id in an action's data: `{"id": "..."}`.
fn action_id(data: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(data).ok()?;
    value.get("id")?.as_str().filter(|id| !id.is_empty()).map(str::to_string)
}

fn copy_link(context: &WidgetContext, id: &str) -> windows::core::Result<()> {
    let folder = super::folder();
    let snapshot = folder.as_deref().and_then(super::read);
    let Some(upload) = snapshot.as_ref().and_then(|snapshot| snapshot.recent.iter().find(|upload| upload.id == id)) else { return Ok(()) };
    let copied = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(upload.link.clone()));
    if copied.is_err() {
        return Ok(());
    }
    let widget_id = context.Id()?.to_string();
    COPIED.lock().unwrap().get_or_insert_with(HashMap::new).insert(widget_id.clone(), (id.to_string(), Instant::now()));
    render_context(context)?;
    // Back to the plain row afterwards.
    let context = context.clone();
    LIVE.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        std::thread::sleep(COPIED_FOR);
        if copied_in(&widget_id).is_none() {
            let _ = render_context(&context);
        }
        LIVE.fetch_sub(1, Ordering::SeqCst);
        touch();
    });
    Ok(())
}

#[implement(IWidgetProvider)]
struct Provider;

impl Provider {
    fn new() -> Self {
        LIVE.fetch_add(1, Ordering::SeqCst);
        touch();
        Provider
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        touch();
    }
}

impl IWidgetProvider_Impl for Provider_Impl {
    fn CreateWidget(&self, context: Ref<'_, WidgetContext>) -> windows::core::Result<()> {
        touch();
        render_context(context.ok()?)
    }

    fn DeleteWidget(&self, _widget_id: &HSTRING, _custom_state: &HSTRING) -> windows::core::Result<()> {
        touch();
        Ok(())
    }

    fn OnActionInvoked(&self, args: Ref<'_, WidgetActionInvokedArgs>) -> windows::core::Result<()> {
        touch();
        let args = args.ok()?;
        let verb = args.Verb()?.to_string();
        let data = args.Data()?.to_string();
        match verb.as_str() {
            cards::verbs::COPY => {
                if let Some(id) = action_id(&data) {
                    copy_link(&args.WidgetContext()?, &id)?;
                }
            }
            cards::verbs::SHOW => {
                if let Some(id) = action_id(&data) {
                    open_in_aktar(Some(&super::show_link(&id)));
                }
            }
            other => {
                let Some(action) = super::Action::named(other) else { return Ok(()) };
                // Before Aktar ever ran there's no token yet: it just opens.
                let token = super::folder().as_deref().and_then(super::read).map(|snapshot| snapshot.token);
                let link = token.map(|token| super::action_link(action, &token));
                open_in_aktar(link.as_deref());
            }
        }
        Ok(())
    }

    fn OnWidgetContextChanged(&self, args: Ref<'_, WidgetContextChangedArgs>) -> windows::core::Result<()> {
        touch();
        render_context(&args.ok()?.WidgetContext()?)
    }

    fn Activate(&self, context: Ref<'_, WidgetContext>) -> windows::core::Result<()> {
        touch();
        render_context(context.ok()?)
    }

    fn Deactivate(&self, _widget_id: &HSTRING) -> windows::core::Result<()> {
        touch();
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<'_, windows::core::IUnknown>, iid: *const GUID, object: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if object.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let provider: IWidgetProvider = Provider::new().into();
        unsafe { provider.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        touch();
        Ok(())
    }
}

/// Serves the Widgets Board until it lets go: no provider held for 15
/// seconds.
pub fn serve() {
    crate::i18n::apply(None);
    let (sender, receiver) = channel();
    *ACTIVITY.lock().unwrap() = Some(sender);
    let registered = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IClassFactory = Factory.into();
        CoRegisterClassObject(&PROVIDER_CLSID, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE).ok()
    };
    let Some(cookie) = registered else { return };
    let mut idle_since = Instant::now();
    loop {
        match receiver.recv_timeout(Duration::from_secs(1)) {
            Ok(()) => idle_since = Instant::now(),
            Err(_) if LIVE.load(Ordering::SeqCst) == 0 && idle_since.elapsed() > Duration::from_secs(15) => break,
            Err(_) => {}
        }
    }
    let _ = unsafe { CoRevokeClassObject(cookie) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_action_id() {
        assert_eq!(action_id(r#"{"id":"abc"}"#).as_deref(), Some("abc"));
        assert_eq!(action_id(r#"{"id":""}"#), None);
        assert_eq!(action_id(""), None);
    }
}
