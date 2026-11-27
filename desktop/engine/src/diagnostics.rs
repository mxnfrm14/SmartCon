//! USB and driver diagnostics for the CP210x bridge chip (`VID_10C4&PID_EA60`).
//!
//! [`scan`] lists every CP210x devnode Windows knows (present or not) with its
//! problem code, COM name and driver, plus USB devices that failed
//! enumeration (bad cable/port). [`classify`] turns that into one [`Verdict`].
//! A driver verdict is only ever given for a device that is *present*: no
//! device never means "missing driver" (brief, Phase 4).

use serde::Serialize;

use crate::model::{BridgeState, EngineError, ErrorKind, Snapshot};
use crate::transport::{self, CP210X_PID, CP210X_VID};

/// Windows problem codes (`CM_PROB_*`) that mean "no usable driver installed".
const NO_DRIVER: [u32; 3] = [
    1,  // CM_PROB_NOT_CONFIGURED
    18, // CM_PROB_REINSTALL
    28, // CM_PROB_FAILED_INSTALL
];
const DISABLED: u32 = 22; // CM_PROB_DISABLED

/// One CP210x devnode.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbDevice {
    pub instance_id: String,
    /// Plugged in now. `false` = Windows remembers it from an earlier connection.
    pub present: bool,
    /// `CM_PROB_*` code when Windows flags a problem.
    pub problem: Option<u32>,
    pub port: Option<String>,
    pub name: Option<String>,
    pub service: Option<String>,
    pub driver_provider: Option<String>,
    pub driver_version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbScan {
    pub devices: Vec<UsbDevice>,
    /// Present USB devices that failed enumeration ("Unknown USB Device
    /// (Device Descriptor Request Failed)"): usually a cable or port problem.
    pub connection_failures: Vec<String>,
}

/// Result of a test open of the COM port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortProbe {
    /// SmartCon's own bridge has it open (not probed).
    InUseBySmartCon,
    Available,
    Busy,
    Failed(String),
}

/// What the diagnostics conclude, best device first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Verdict {
    /// The bridge is using the port: everything works.
    #[serde(rename_all = "camelCase")]
    InUseBySmartCon { port: String },
    #[serde(rename_all = "camelCase")]
    PortAvailable { port: String },
    #[serde(rename_all = "camelCase")]
    PortBusy { port: String },
    #[serde(rename_all = "camelCase")]
    OpenFailed { port: String, message: String },
    /// Driver loaded but Windows assigned no COM port.
    NoPort,
    DriverDisabled,
    #[serde(rename_all = "camelCase")]
    DriverError { code: u32 },
    DriverMissing,
    /// A USB device is plugged in but failed enumeration.
    ConnectionProblem,
    /// No CP210x present. `seen_before`: Windows remembers one from earlier.
    #[serde(rename_all = "camelCase")]
    NotDetected { seen_before: bool },
}

impl Verdict {
    /// Lower is better; used to pick the best of several devices.
    fn rank(&self) -> u8 {
        match self {
            Self::InUseBySmartCon { .. } => 0,
            Self::PortAvailable { .. } => 1,
            Self::PortBusy { .. } => 2,
            Self::OpenFailed { .. } => 3,
            Self::NoPort => 4,
            Self::DriverDisabled => 5,
            Self::DriverError { .. } => 6,
            Self::DriverMissing => 7,
            Self::ConnectionProblem => 8,
            Self::NotDetected { .. } => 9,
        }
    }

    pub fn is_driver_problem(&self) -> bool {
        matches!(
            self,
            Self::DriverMissing | Self::DriverDisabled | Self::DriverError { .. }
        )
    }
}

/// `true` for hardware/instance IDs of the CP210x.
pub fn matches_cp210x(ids: &[String]) -> bool {
    let needle = format!("VID_{CP210X_VID:04X}&PID_{CP210X_PID:04X}");
    ids.iter().any(|id| id.to_ascii_uppercase().contains(&needle))
}

/// `true` for the IDs Windows gives a USB device it could not enumerate
/// (`USB\DEVICE_DESCRIPTOR_FAILURE`, `USB\VID_0000&PID_0002`, …).
pub fn is_connection_failure(ids: &[String]) -> bool {
    ids.iter().any(|id| {
        let id = id.to_ascii_uppercase();
        id.contains("VID_0000&PID_0002")
            || id.contains("DESCRIPTOR_FAILURE")
            || id.contains("SET_ADDRESS_FAILURE")
            || id.contains("RESET_FAILURE")
    })
}

/// Verdict for one present device. Only probes the port when Windows reports
/// no problem.
pub fn device_verdict(device: &UsbDevice, probe: &mut dyn FnMut(&str) -> PortProbe) -> Verdict {
    match device.problem {
        Some(DISABLED) => Verdict::DriverDisabled,
        Some(code) if NO_DRIVER.contains(&code) => Verdict::DriverMissing,
        Some(code) => Verdict::DriverError { code },
        None => match &device.port {
            None => Verdict::NoPort,
            Some(port) => {
                let port = port.clone();
                match probe(&port) {
                    PortProbe::InUseBySmartCon => Verdict::InUseBySmartCon { port },
                    PortProbe::Available => Verdict::PortAvailable { port },
                    PortProbe::Busy => Verdict::PortBusy { port },
                    PortProbe::Failed(message) => Verdict::OpenFailed { port, message },
                }
            }
        },
    }
}

/// Overall verdict and the index of the device it is about.
pub fn classify(
    scan: &UsbScan,
    probe: &mut dyn FnMut(&str) -> PortProbe,
) -> (Verdict, Option<usize>) {
    let best = scan
        .devices
        .iter()
        .enumerate()
        .filter(|(_, d)| d.present)
        .map(|(i, d)| (device_verdict(d, probe), Some(i)))
        .min_by_key(|(v, _)| v.rank());
    best.unwrap_or_else(|| {
        if scan.connection_failures.is_empty() {
            let seen_before = !scan.devices.is_empty();
            (Verdict::NotDetected { seen_before }, None)
        } else {
            (Verdict::ConnectionProblem, None)
        }
    })
}

/// Error for the bridge when no port could be chosen: refines "not found"
/// into a driver or connection problem when Windows says so.
pub fn missing_device_error(scan: &UsbScan) -> EngineError {
    // No probe here: the bridge only asks when it found no usable port.
    let (verdict, _) = classify(scan, &mut |_| PortProbe::Available);
    if verdict.is_driver_problem() {
        EngineError {
            kind: ErrorKind::DriverProblem,
            message: "SmartCon device found, but its driver is not working".into(),
        }
    } else if verdict == Verdict::ConnectionProblem {
        EngineError {
            kind: ErrorKind::ConnectionProblem,
            message: "A USB device failed to connect; check the cable".into(),
        }
    } else {
        EngineError {
            kind: ErrorKind::DeviceNotFound,
            message: "No SmartCon device found".into(),
        }
    }
}

// ------------------------------------------------------------------- report

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortEntry {
    pub name: String,
    /// `VID:PID` in hex when the port is a USB adapter.
    pub usb: Option<String>,
}

/// Everything the Diagnostics view shows. Contains no phone names or
/// Bluetooth addresses, so it can be shared as is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub verdict: Verdict,
    /// Device the verdict is about.
    pub device: Option<UsbDevice>,
    pub devices: Vec<UsbDevice>,
    pub connection_failures: usize,
    pub serial_ports: Vec<SerialPortEntry>,
    pub bridge: BridgeState,
    pub error: Option<EngineError>,
    pub simulated: bool,
}

/// Scans USB, probes the port (unless `in_use` is SmartCon's own open port)
/// and builds the report.
pub fn collect(in_use: Option<&str>, snapshot: &Snapshot) -> Report {
    let scan = scan();
    let mut probe = |port: &str| {
        if in_use.is_some_and(|p| p.eq_ignore_ascii_case(port)) {
            PortProbe::InUseBySmartCon
        } else {
            transport::probe(port)
        }
    };
    let (verdict, index) = classify(&scan, &mut probe);
    let serial_ports = transport::list_ports()
        .into_iter()
        .map(|p| SerialPortEntry {
            usb: p.usb.map(|(vid, pid)| format!("{vid:04X}:{pid:04X}")),
            name: p.name,
        })
        .collect();
    let report = Report {
        verdict,
        device: index.map(|i| scan.devices[i].clone()),
        devices: scan.devices,
        connection_failures: scan.connection_failures.len(),
        serial_ports,
        bridge: snapshot.state,
        error: snapshot.error.clone(),
        simulated: snapshot.simulated,
    };
    tracing::info!(verdict = ?report.verdict, devices = report.devices.len(), "diagnostics");
    report
}

impl Report {
    /// Plain-text report for the clipboard. `header` comes from the shell
    /// (app version, Windows version, time, log folder).
    pub fn to_text(&self, header: &[(String, String)]) -> String {
        use std::fmt::Write;
        let mut out = String::from("SmartCon diagnostics\n");
        for (key, value) in header {
            let _ = writeln!(out, "{key}: {value}");
        }
        let _ = writeln!(out, "\nVerdict: {:?}", self.verdict);
        let _ = writeln!(out, "Bridge: {:?}", self.bridge);
        if let Some(err) = &self.error {
            let _ = writeln!(out, "Last error: {:?}: {}", err.kind, err.message);
        }
        if self.simulated {
            let _ = writeln!(out, "Simulator: on");
        }
        let _ = writeln!(
            out,
            "\nCP210x devices ({:04X}:{:04X}): {}",
            CP210X_VID,
            CP210X_PID,
            self.devices.len()
        );
        for d in &self.devices {
            let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
            let _ = writeln!(out, "- {}", d.instance_id);
            let _ = writeln!(
                out,
                "  present: {}, problem: {}, port: {}",
                if d.present { "yes" } else { "no" },
                d.problem.map_or_else(|| "none".into(), |c| format!("code {c}")),
                opt(&d.port)
            );
            let _ = writeln!(out, "  name: {}", opt(&d.name));
            let _ = writeln!(
                out,
                "  driver: {} {} (service {})",
                opt(&d.driver_provider),
                opt(&d.driver_version),
                opt(&d.service)
            );
        }
        let _ = writeln!(
            out,
            "USB devices that failed to connect: {}",
            self.connection_failures
        );
        let _ = writeln!(out, "\nSerial ports: {}", self.serial_ports.len());
        for p in &self.serial_ports {
            let _ = writeln!(out, "- {} {}", p.name, p.usb.as_deref().unwrap_or(""));
        }
        out
    }
}

// --------------------------------------------------------------- Windows scan

#[cfg(not(windows))]
pub fn scan() -> UsbScan {
    UsbScan::default()
}

#[cfg(windows)]
pub use win::scan;

#[cfg(windows)]
mod win {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_Status, CR_SUCCESS, DICS_FLAG_GLOBAL, DIGCF_ALLCLASSES, DIREG_DEV,
        DN_HAS_PROBLEM, HDEVINFO, SP_DEVINFO_DATA, SPDRP_FRIENDLYNAME, SPDRP_HARDWAREID,
        SPDRP_SERVICE, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
        SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey,
    };
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_DriverProvider, DEVPKEY_Device_DriverVersion, DEVPROPKEY,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, KEY_READ, RegCloseKey, RegQueryValueExW,
    };

    use super::{UsbDevice, UsbScan, is_connection_failure, matches_cp210x};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// UTF-16 buffer → strings split on NULs (handles REG_SZ and REG_MULTI_SZ).
    fn strings(buf: &[u16]) -> Vec<String> {
        buf.split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }

    struct List(HDEVINFO);

    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: the handle came from SetupDiGetClassDevsW and is destroyed once.
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    /// Calls a "fill this byte buffer" API, growing the buffer once if needed.
    fn read_bytes(mut call: impl FnMut(*mut u8, u32, *mut u32) -> bool) -> Option<Vec<u16>> {
        let mut buf = vec![0u16; 256];
        for _ in 0..2 {
            let mut required = 0u32;
            let bytes = (buf.len() * 2) as u32;
            // The buffer is zero-filled, so unused space reads as NULs.
            if call(buf.as_mut_ptr().cast(), bytes, &mut required) {
                return Some(buf);
            }
            if required as usize <= buf.len() * 2 {
                return None; // failed for another reason (property absent)
            }
            buf = vec![0u16; (required as usize).div_ceil(2)];
        }
        None
    }

    fn registry_property(set: HDEVINFO, data: &SP_DEVINFO_DATA, property: u32) -> Vec<String> {
        read_bytes(|buf, size, required| {
            // SAFETY: buffer of `size` bytes, valid set/data.
            unsafe {
                SetupDiGetDeviceRegistryPropertyW(set, data, property, null_mut(), buf, size, required)
                    != 0
            }
        })
        .map(|b| strings(&b))
        .unwrap_or_default()
    }

    fn device_property(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
        let mut kind = 0u32;
        read_bytes(|buf, size, required| {
            // SAFETY: buffer of `size` bytes, valid set/data/key.
            unsafe {
                SetupDiGetDevicePropertyW(set, data, key, &mut kind, buf, size, required, 0) != 0
            }
        })
        .and_then(|b| strings(&b).into_iter().next())
    }

    fn instance_id(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> String {
        let mut buf = vec![0u16; 512];
        let mut required = 0u32;
        // SAFETY: buffer of `buf.len()` UTF-16 units.
        let ok = unsafe {
            SetupDiGetDeviceInstanceIdW(set, data, buf.as_mut_ptr(), buf.len() as u32, &mut required)
        };
        if ok == 0 {
            return String::new();
        }
        strings(&buf).into_iter().next().unwrap_or_default()
    }

    /// `PortName` under the device's hardware key (`COM3`).
    fn port_name(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<String> {
        // SAFETY: valid set/data; the key is closed below.
        let key: HKEY =
            unsafe { SetupDiOpenDevRegKey(set, data, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ) };
        if key.is_null() || key as isize == -1 {
            return None;
        }
        let name = wide("PortName");
        let value = read_bytes(|buf, size, required| {
            let mut len = size;
            // SAFETY: valid key, buffer of `len` bytes.
            let rc = unsafe { RegQueryValueExW(key, name.as_ptr(), null(), null_mut(), buf, &mut len) };
            // SAFETY: plain out-pointer provided by `read_bytes`.
            unsafe { *required = len };
            rc == 0
        });
        // SAFETY: key opened above.
        unsafe { RegCloseKey(key) };
        value.and_then(|b| strings(&b).into_iter().next())
    }

    /// `(present, problem)`; a devnode that is not present fails with
    /// `CR_NO_SUCH_DEVINST`.
    fn status(devinst: u32) -> (bool, Option<u32>) {
        let (mut flags, mut problem) = (0u32, 0u32);
        // SAFETY: plain out-pointers.
        let rc = unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, devinst, 0) };
        if rc != CR_SUCCESS {
            return (false, None);
        }
        (true, (flags & DN_HAS_PROBLEM != 0).then_some(problem))
    }

    pub fn scan() -> UsbScan {
        let enumerator = wide("USB");
        // All USB devnodes, including the ones not plugged in now.
        // SAFETY: valid NUL-terminated enumerator, no class GUID.
        let set = unsafe {
            SetupDiGetClassDevsW(null(), enumerator.as_ptr(), null_mut(), DIGCF_ALLCLASSES)
        };
        if set == -1 {
            tracing::warn!(error = %std::io::Error::last_os_error(), "USB scan failed");
            return UsbScan::default();
        }
        let list = List(set);
        let mut scan = UsbScan::default();
        for index in 0.. {
            // SAFETY: zeroed POD struct with cbSize set, as the API requires.
            let mut data: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
            data.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            // SAFETY: valid set and out-struct.
            if unsafe { SetupDiEnumDeviceInfo(list.0, index, &mut data) } == 0 {
                break; // ERROR_NO_MORE_ITEMS
            }
            let instance = instance_id(list.0, &data);
            let mut ids = registry_property(list.0, &data, SPDRP_HARDWAREID);
            ids.push(instance.clone());
            let (present, problem) = status(data.DevInst);
            if present && is_connection_failure(&ids) {
                scan.connection_failures.push(instance);
                continue;
            }
            if !matches_cp210x(&ids) {
                continue;
            }
            scan.devices.push(UsbDevice {
                instance_id: instance,
                present,
                problem,
                port: port_name(list.0, &data),
                name: registry_property(list.0, &data, SPDRP_FRIENDLYNAME)
                    .into_iter()
                    .next(),
                service: registry_property(list.0, &data, SPDRP_SERVICE)
                    .into_iter()
                    .next(),
                driver_provider: device_property(list.0, &data, &DEVPKEY_Device_DriverProvider),
                driver_version: device_property(list.0, &data, &DEVPKEY_Device_DriverVersion),
            });
        }
        scan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(present: bool, problem: Option<u32>, port: Option<&str>) -> UsbDevice {
        UsbDevice {
            instance_id: "USB\\VID_10C4&PID_EA60\\0001".into(),
            present,
            problem,
            port: port.map(Into::into),
            ..UsbDevice::default()
        }
    }

    fn scan(devices: Vec<UsbDevice>, failures: usize) -> UsbScan {
        UsbScan {
            devices,
            connection_failures: vec!["USB\\VID_0000&PID_0002\\x".into(); failures],
        }
    }

    fn verdict(scan: &UsbScan, probe: PortProbe) -> Verdict {
        classify(scan, &mut |_| probe.clone()).0
    }

    #[test]
    fn id_matching() {
        assert!(matches_cp210x(&["USB\\VID_10C4&PID_EA60&REV_0100".into()]));
        assert!(matches_cp210x(&["usb\\vid_10c4&pid_ea60\\0001".into()]));
        assert!(!matches_cp210x(&["USB\\VID_1A86&PID_7523".into()]));
        assert!(is_connection_failure(&["USB\\DEVICE_DESCRIPTOR_FAILURE".into()]));
        assert!(is_connection_failure(&["USB\\VID_0000&PID_0002\\5&1".into()]));
        assert!(!is_connection_failure(&["USB\\VID_10C4&PID_EA60".into()]));
    }

    #[test]
    fn no_device_never_means_missing_driver() {
        // Nothing at all.
        assert_eq!(
            verdict(&scan(vec![], 0), PortProbe::Available),
            Verdict::NotDetected { seen_before: false }
        );
        // Remembered from before, with a stale "no driver" problem: still not detected.
        let gone = device(false, Some(28), Some("COM3"));
        let s = scan(vec![gone], 0);
        assert_eq!(
            verdict(&s, PortProbe::Available),
            Verdict::NotDetected { seen_before: true }
        );
        assert_eq!(missing_device_error(&s).kind, ErrorKind::DeviceNotFound);
        // Enumeration failure only: connection problem, not driver.
        let s = scan(vec![], 1);
        assert_eq!(verdict(&s, PortProbe::Available), Verdict::ConnectionProblem);
        assert_eq!(missing_device_error(&s).kind, ErrorKind::ConnectionProblem);
    }

    #[test]
    fn driver_problems_of_a_present_device() {
        let v = |problem| verdict(&scan(vec![device(true, Some(problem), None)], 0), PortProbe::Available);
        assert_eq!(v(28), Verdict::DriverMissing);
        assert_eq!(v(1), Verdict::DriverMissing);
        assert_eq!(v(22), Verdict::DriverDisabled);
        assert_eq!(v(10), Verdict::DriverError { code: 10 });
        let s = scan(vec![device(true, Some(28), None)], 0);
        assert_eq!(missing_device_error(&s).kind, ErrorKind::DriverProblem);
    }

    #[test]
    fn port_states() {
        let ok = scan(vec![device(true, None, Some("COM3"))], 0);
        let port = "COM3".to_string();
        assert_eq!(
            verdict(&ok, PortProbe::Available),
            Verdict::PortAvailable { port: port.clone() }
        );
        assert_eq!(verdict(&ok, PortProbe::Busy), Verdict::PortBusy { port: port.clone() });
        assert_eq!(
            verdict(&ok, PortProbe::InUseBySmartCon),
            Verdict::InUseBySmartCon { port: port.clone() }
        );
        assert_eq!(
            verdict(&ok, PortProbe::Failed("x".into())),
            Verdict::OpenFailed { port, message: "x".into() }
        );
        let no_port = scan(vec![device(true, None, None)], 0);
        assert_eq!(verdict(&no_port, PortProbe::Available), Verdict::NoPort);
    }

    #[test]
    fn problem_devices_are_not_probed_and_best_device_wins() {
        let s = scan(
            vec![
                device(true, Some(28), Some("COM4")),
                device(false, None, Some("COM9")),
                device(true, None, Some("COM3")),
            ],
            1,
        );
        let mut probed = Vec::new();
        let (v, index) = classify(&s, &mut |p| {
            probed.push(p.to_string());
            PortProbe::Busy
        });
        assert_eq!(probed, ["COM3"]);
        assert_eq!(v, Verdict::PortBusy { port: "COM3".into() });
        assert_eq!(index, Some(2));
    }

    /// Real SetupAPI scan + probe of this machine:
    /// `cargo test -p smartcon-engine live_scan -- --ignored --nocapture`.
    /// Opens the COM port: close any other app using it first.
    #[test]
    #[ignore = "touches real hardware"]
    fn live_scan() {
        let report = collect(None, &Snapshot::default());
        println!("{}", report.to_text(&[]));
    }

    #[test]
    fn verdict_serializes_for_the_ui() {
        let json = serde_json::to_value(Verdict::NotDetected { seen_before: true }).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "notDetected", "seenBefore": true}));
        let json = serde_json::to_value(Verdict::DriverError { code: 10 }).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "driverError", "code": 10}));
    }

    #[test]
    fn text_report_has_no_phone_data_and_lists_devices() {
        let report = Report {
            verdict: Verdict::DriverMissing,
            device: None,
            devices: vec![device(true, Some(28), None)],
            connection_failures: 0,
            serial_ports: vec![SerialPortEntry {
                name: "COM1".into(),
                usb: None,
            }],
            bridge: BridgeState::Error,
            error: None,
            simulated: false,
        };
        let text = report.to_text(&[("Version".into(), "0.1.0".into())]);
        assert!(text.contains("Version: 0.1.0"));
        assert!(text.contains("Verdict: DriverMissing"));
        assert!(text.contains("problem: code 28"));
        assert!(text.contains("- COM1"));
    }
}
