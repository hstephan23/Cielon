use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::Foundation::{ERROR_SUCCESS, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::{HSTRING, IInspectable, PCWSTR, Ref, w};

use crate::windows_toast;

const MAX_RETAINED_TOASTS: usize = 32;
const WORKER_QUEUE_CAPACITY: usize = 64;

struct ToastRequest {
    title: String,
    body: String,
    target: Option<String>,
}

static WORKER: OnceLock<Option<mpsc::SyncSender<ToastRequest>>> = OnceLock::new();
static PROCESS_AUMID: OnceLock<()> = OnceLock::new();

pub(crate) fn set_process_aumid(aumid: &str) {
    let aumid = aumid.to_owned();
    PROCESS_AUMID.get_or_init(|| {
        let wide = to_wide(&aumid);
        let result = unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr())) };
        if let Err(err) = result {
            tracing::debug!(error = %err, aumid = %aumid, "couldn't set process AppUserModelID");
        }
    });
}

pub(crate) fn post(title: &str, body: &str, target: Option<&str>) {
    let Some(tx) = worker() else {
        return;
    };
    let req = ToastRequest {
        title: title.to_owned(),
        body: body.to_owned(),
        target: target.map(str::to_owned),
    };
    if let Err(err) = tx.try_send(req) {
        tracing::debug!(error = %err, "dropping Windows toast notification (queue full or closed)");
    }
}

fn worker() -> Option<&'static mpsc::SyncSender<ToastRequest>> {
    WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<ToastRequest>(WORKER_QUEUE_CAPACITY);
            let spawned = std::thread::Builder::new()
                .name("cielon-notify-win".into())
                .spawn(move || run_worker(rx));
            match spawned {
                Ok(_handle) => Some(tx),
                Err(err) => {
                    tracing::warn!(error = %err, "couldn't start Windows notification worker");
                    None
                }
            }
        })
        .as_ref()
}

fn run_worker(rx: mpsc::Receiver<ToastRequest>) {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr != S_OK && hr != S_FALSE && hr != RPC_E_CHANGED_MODE {
        tracing::warn!(hresult = format_args!("{:#010x}", hr.0), "COM initialization failed for Windows toasts");
        return;
    }

    let mut active_toasts: VecDeque<ToastNotification> = VecDeque::with_capacity(MAX_RETAINED_TOASTS);
    let mut registered_for: Option<(String, Option<PathBuf>)> = None;

    while let Ok(req) = rx.recv() {
        let aumid = crate::current_app_bundle_id().to_owned();
        let icon = crate::current_app_icon_path();
        if registered_for.as_ref().is_none_or(|(prev_id, prev_icon)| {
            prev_id != &aumid || (prev_icon.is_none() && icon.is_some())
        }) {
            if let Err(err) = ensure_aumid_registered(&aumid, icon.as_deref()) {
                tracing::debug!(error = %err, aumid = %aumid, "couldn't register HKCU AppUserModelId");
            }
            registered_for = Some((aumid.clone(), icon));
        }
        if let Err(err) = show_toast(&aumid, &req, &mut active_toasts) {
            tracing::warn!(error = %err, aumid = %aumid, "failed to show Windows toast notification");
        }
    }
}

fn show_toast(
    aumid: &str,
    req: &ToastRequest,
    active_toasts: &mut VecDeque<ToastNotification>,
) -> windows::core::Result<()> {
    let use_protocol = windows_toast::should_use_protocol_activation(aumid, cielon_protocol_registered());
    let protocol_url = req
        .target
        .as_deref()
        .filter(|_| use_protocol)
        .map(crate::link);
    let xml = windows_toast::build_toast_xml(&req.title, &req.body, protocol_url.as_deref());
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let retain = if protocol_url.is_none()
        && let Some(target) = req.target.clone()
    {
        let handler = TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_sender: Ref<ToastNotification>, _args: Ref<IInspectable>| {
                crate::clicked(target.clone());
                Ok(())
            },
        );
        toast.Activated(&handler)?;
        true
    } else {
        false
    };
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(aumid))?;
    notifier.Show(&toast)?;
    if retain {
        if active_toasts.len() >= MAX_RETAINED_TOASTS {
            active_toasts.pop_front();
        }
        active_toasts.push_back(toast);
    }
    Ok(())
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn strip_verbatim(path: &Path) -> String {
    windows_toast::strip_verbatim_windows_path(&path.to_string_lossy())
}

fn ensure_aumid_registered(aumid: &str, icon_path: Option<&Path>) -> Result<(), String> {
    let subkey = windows_toast::aumid_registry_subkey(aumid);
    let subkey_wide = to_wide(&subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed with error {}", status.0));
    }
    let display = windows_toast::display_name_for_aumid(aumid);
    let display_result = set_reg_sz(key, w!("DisplayName"), display);
    let resolved_icon = icon_path
        .and_then(windows_toast::resolve_icon_uri_path)
        .filter(|p| p.is_file());
    let icon_result = match resolved_icon {
        Some(path) => set_reg_sz(key, w!("IconUri"), &strip_verbatim(&path)),
        None => Ok(()),
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    display_result?;
    icon_result
}

fn set_reg_sz(key: HKEY, name: PCWSTR, value: &str) -> Result<(), String> {
    let wide = to_wide(value);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * std::mem::size_of::<u16>())
    };
    let status = unsafe { RegSetValueExW(key, name, None, REG_SZ, Some(bytes)) };
    if status != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW failed with error {}", status.0));
    }
    Ok(())
}

fn cielon_protocol_registered() -> bool {
    let subkey = w!(r"Software\Classes\cielon\shell\open\command");
    if reg_default_value_present(HKEY_CURRENT_USER, subkey) {
        return true;
    }
    reg_default_value_present(HKEY_CLASSES_ROOT, w!(r"cielon\shell\open\command"))
}

fn reg_default_value_present(root: HKEY, subkey: PCWSTR) -> bool {
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, subkey, None, KEY_READ, &mut key) };
    if status != ERROR_SUCCESS {
        return false;
    }
    let mut size: u32 = 0;
    let query = unsafe { RegQueryValueExW(key, PCWSTR::null(), None, None, None, Some(&mut size)) };
    if query != ERROR_SUCCESS || size <= 2 {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return false;
    }
    let mut buf = vec![0u8; size as usize];
    let mut val_type = REG_VALUE_TYPE::default();
    let query = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR::null(),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if query != ERROR_SUCCESS
        || size < 2
        || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
    {
        return false;
    }
    let units = size as usize / 2;
    let text: Vec<u16> = buf[..units * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    !String::from_utf16_lossy(&text).trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winrt_xml_document_parses_generated_toasts() {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        assert!(hr == S_OK || hr == S_FALSE || hr == RPC_E_CHANGED_MODE);

        for (title, body, protocol) in [
            ("Agent done", "Finished PR #15", Some("cielon://notification/chat-1?org=org_1&comment=c1")),
            (
                "Quote \" & <tag> 'apostrophe' \u{0000}\u{0007}\u{001F}",
                "Line 1\nLine 2 🚀 \u{000B}\u{000C}",
                None,
            ),
            ("", "", Some("cielon://notification/a&b\"c")),
        ] {
            let xml = windows_toast::build_toast_xml(title, body, protocol);
            let doc = XmlDocument::new().expect("create XmlDocument");
            doc.LoadXml(&HSTRING::from(xml.as_str()))
                .unwrap_or_else(|err| panic!("LoadXml rejected {xml:?}: {err}"));
        }
    }

    #[test]
    fn aumid_subkey_and_protocol_probe_are_safe() {
        let subkey = windows_toast::aumid_registry_subkey("dev.cielon.selfhost");
        assert_eq!(subkey, r"Software\Classes\AppUserModelId\dev.cielon.selfhost");
        let _ = cielon_protocol_registered();
    }
}
