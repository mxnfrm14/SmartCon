//! WASAPI endpoint lookup (IMMDeviceEnumerator). Every function must run on
//! a thread in the COM MTA; none is used on a real-time path.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::HSTRING;

use super::devices::{DeviceList, Endpoint, Flow, Selection, select};
use super::wasapi::describe;

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub(super) fn id_of(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0 as *const _));
        text.map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))
    }
}

fn friendly_name(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        Ok(store.GetValue(&PKEY_Device_FriendlyName)?.to_string())
    }
}

fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Output => eRender,
        Flow::Input => eCapture,
    }
}

fn active(enumerator: &IMMDeviceEnumerator, flow: Flow) -> windows::core::Result<Vec<Endpoint>> {
    unsafe {
        let collection = enumerator.EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE)?;
        let count = collection.GetCount()?;
        let mut list = Vec::with_capacity(count as usize);
        for index in 0..count {
            let device = collection.Item(index)?;
            let id = id_of(&device)?;
            // A name that can't be read must not hide the device.
            let name = friendly_name(&device).unwrap_or_else(|_| id.clone());
            list.push(Endpoint { id, name });
        }
        Ok(list)
    }
}

pub(super) fn list() -> Result<DeviceList, String> {
    let run = || -> windows::core::Result<DeviceList> {
        let enumerator = enumerator()?;
        Ok(DeviceList {
            outputs: active(&enumerator, Flow::Output)?,
            inputs: active(&enumerator, Flow::Input)?,
        })
    };
    run().map_err(|e| describe(&e))
}

pub(super) fn name_of(id: &str) -> Option<String> {
    let device = unsafe { enumerator().ok()?.GetDevice(&HSTRING::from(id)) }.ok()?;
    friendly_name(&device).ok()
}

/// The endpoint a stream opens for the saved selection `saved` (endpoint ID,
/// empty = Windows default for the eConsole role). A saved endpoint that is
/// missing or not active falls back to the default (logged).
pub(super) fn open_device(
    enumerator: &IMMDeviceEnumerator,
    flow: Flow,
    saved: &str,
) -> windows::core::Result<IMMDevice> {
    unsafe {
        let mut found = None;
        let selection = select(saved, |id| {
            found = enumerator
                .GetDevice(&HSTRING::from(id))
                .ok()
                .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE));
            found.is_some()
        });
        match (selection, found) {
            (Selection::Endpoint(_), Some(device)) => Ok(device),
            (selection, _) => {
                if selection == Selection::MissingUseDefault {
                    tracing::warn!(?flow, endpoint = saved, "saved audio device not available, using the Windows default");
                }
                enumerator.GetDefaultAudioEndpoint(data_flow(flow), eConsole)
            }
        }
    }
}
