//! Shared Win32 helpers: owned handles, named mutexes, HID enumeration and metadata.
//! Only device metadata is read here; protocol traffic lives in each provider.
#![cfg(windows)]

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Devices::Properties::DEVPROPTYPE;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Diagnostics::Debug::{
    FormatMessageW, FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS,
};
use windows_sys::Win32::System::Threading::*;

use crate::model::guid_from_bytes;

pub const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
pub const GENERIC_READ_WRITE: u32 = 0xC000_0000;
pub const GENERIC_READ_ONLY: u32 = 0x8000_0000;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

/// The localized system text for a Windows error code (Win32Exception.Message).
pub fn error_message(code: u32) -> String {
    let mut buffer = [0u16; 512];
    let length = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            null(),
            code,
            0,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            null(),
        )
    };
    if length == 0 {
        return format!("Unknown error (0x{code:X})");
    }
    String::from_utf16_lossy(&buffer[..length as usize]).trim_end().to_string()
}

pub fn win32_error(operation: &str, code: u32) -> String {
    format!("{operation} (Windows {code}: {})。", error_message(code))
}

pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    pub fn is_valid(&self) -> bool {
        !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
    }
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.is_valid() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

// HANDLE is a raw pointer; these kernel handles are safe to use from any thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

pub fn open_device(path: &str, access: u32, overlapped: bool) -> OwnedHandle {
    let path = wide(path);
    let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { 0 };
    OwnedHandle(unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        )
    })
}

/// A named mutex held for the lifetime of the guard. Names are kept from earlier versions.
pub struct NamedMutex {
    handle: OwnedHandle,
    owned: bool,
}

impl NamedMutex {
    pub fn acquire(name: &str, timeout: Duration) -> NamedMutex {
        let name = wide(name);
        let handle = OwnedHandle(unsafe { CreateMutexW(null(), 0, name.as_ptr()) });
        let mut owned = false;
        if handle.is_valid() {
            let result = unsafe { WaitForSingleObject(handle.raw(), timeout.as_millis() as u32) };
            owned = result == WAIT_OBJECT_0 || result == WAIT_ABANDONED;
        }
        NamedMutex { handle, owned }
    }
    pub fn owned(&self) -> bool {
        self.owned
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        if self.owned {
            unsafe { ReleaseMutex(self.handle.raw()) };
        }
    }
}

pub const CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};

pub struct HidCaps {
    pub usage: u16,
    pub usage_page: u16,
    pub input_length: u16,
    pub output_length: u16,
    pub feature_length: u16,
    pub input_button_caps: u16,
    pub input_value_caps: u16,
    pub output_button_caps: u16,
    pub output_value_caps: u16,
    pub feature_button_caps: u16,
    pub feature_value_caps: u16,
}

pub struct Preparsed(PHIDP_PREPARSED_DATA);

impl Preparsed {
    pub fn get(handle: &OwnedHandle) -> Option<Preparsed> {
        let mut data: PHIDP_PREPARSED_DATA = 0;
        if unsafe { HidD_GetPreparsedData(handle.raw(), &mut data) } && data != 0 {
            Some(Preparsed(data))
        } else {
            None
        }
    }

    pub fn caps(&self) -> Option<HidCaps> {
        let mut caps: HIDP_CAPS = unsafe { zeroed() };
        if unsafe { HidP_GetCaps(self.0, &mut caps) } != HIDP_STATUS_SUCCESS {
            return None;
        }
        Some(HidCaps {
            usage: caps.Usage,
            usage_page: caps.UsagePage,
            input_length: caps.InputReportByteLength,
            output_length: caps.OutputReportByteLength,
            feature_length: caps.FeatureReportByteLength,
            input_button_caps: caps.NumberInputButtonCaps,
            input_value_caps: caps.NumberInputValueCaps,
            output_button_caps: caps.NumberOutputButtonCaps,
            output_value_caps: caps.NumberOutputValueCaps,
            feature_button_caps: caps.NumberFeatureButtonCaps,
            feature_value_caps: caps.NumberFeatureValueCaps,
        })
    }

    /// True when `report` is declared for the given direction (0 input, 1 output, 2 feature)
    /// in either the value or the button capabilities.
    pub fn has_report(&self, report_type: i32, values: u16, buttons: u16, report: u8) -> bool {
        self.has_report_caps(report_type, values, false, report) || self.has_report_caps(report_type, buttons, true, report)
    }

    fn has_report_caps(&self, report_type: i32, count: u16, buttons: bool, report: u8) -> bool {
        if count == 0 || count > 512 {
            return false;
        }
        let mut used = count;
        if buttons {
            let mut caps: Vec<HIDP_BUTTON_CAPS> = vec![unsafe { zeroed() }; count as usize];
            let status = unsafe { HidP_GetButtonCaps(report_type, caps.as_mut_ptr(), &mut used, self.0) };
            status == HIDP_STATUS_SUCCESS && used <= count && caps[..used as usize].iter().any(|c| c.ReportID == report)
        } else {
            let mut caps: Vec<HIDP_VALUE_CAPS> = vec![unsafe { zeroed() }; count as usize];
            let status = unsafe { HidP_GetValueCaps(report_type, caps.as_mut_ptr(), &mut used, self.0) };
            status == HIDP_STATUS_SUCCESS && used <= count && caps[..used as usize].iter().any(|c| c.ReportID == report)
        }
    }
}

impl Drop for Preparsed {
    fn drop(&mut self) {
        unsafe { HidD_FreePreparsedData(self.0) };
    }
}

pub struct HidAttributes {
    pub vendor_id: u16,
    pub product_id: u16,
}

pub fn attributes(handle: &OwnedHandle) -> Option<HidAttributes> {
    let mut attributes: HIDD_ATTRIBUTES = unsafe { zeroed() };
    attributes.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
    if unsafe { HidD_GetAttributes(handle.raw(), &mut attributes) } {
        Some(HidAttributes { vendor_id: attributes.VendorID, product_id: attributes.ProductID })
    } else {
        None
    }
}

pub fn product_string(handle: &OwnedHandle, chars: usize) -> String {
    let mut buffer = vec![0u16; chars];
    if unsafe { HidD_GetProductString(handle.raw(), buffer.as_mut_ptr() as *mut c_void, (chars * 2) as u32) } {
        from_wide(&buffer)
    } else {
        String::new()
    }
}

pub fn manufacturer_string(handle: &OwnedHandle, chars: usize) -> String {
    let mut buffer = vec![0u16; chars];
    if unsafe { HidD_GetManufacturerString(handle.raw(), buffer.as_mut_ptr() as *mut c_void, (chars * 2) as u32) } {
        from_wide(&buffer)
    } else {
        String::new()
    }
}

/// One present HID interface from SetupAPI.
pub struct HidInterface {
    pub index: u32,
    pub path: String,
    pub container_id: Option<String>,
}

pub enum EnumStep {
    Interface(HidInterface),
    /// The interface exists but its path could not be read.
    Unavailable,
}

/// Enumerates present HID interfaces (DIGCF_PRESENT | DIGCF_DEVICEINTERFACE), at most 512,
/// stopping when `budget` elapses. `visit` returns false to stop early.
pub fn for_each_hid_interface(
    clock: Instant,
    budget: Option<Duration>,
    mut visit: impl FnMut(EnumStep) -> bool,
) -> Result<(), u32> {
    let mut guid: GUID = unsafe { zeroed() };
    unsafe { HidD_GetHidGuid(&mut guid) };
    let devices = unsafe { SetupDiGetClassDevsW(&guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) };
    if devices == INVALID_HANDLE_VALUE as isize || devices == -1 {
        return Err(last_error());
    }
    let mut failure = None;
    for index in 0..512u32 {
        if let Some(budget) = budget {
            if clock.elapsed() >= budget {
                break;
            }
        }
        let mut entry: SP_DEVICE_INTERFACE_DATA = unsafe { zeroed() };
        entry.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInterfaces(devices, null(), &guid, index, &mut entry) } == 0 {
            let code = last_error();
            if code != ERROR_NO_MORE_ITEMS {
                failure = Some(code);
            }
            break;
        }
        let mut info: SP_DEVINFO_DATA = unsafe { zeroed() };
        info.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        let mut needed = 0u32;
        unsafe { SetupDiGetDeviceInterfaceDetailW(devices, &entry, null_mut(), 0, &mut needed, &mut info) };
        if !(6..=65536).contains(&needed) {
            if !visit(EnumStep::Unavailable) {
                break;
            }
            continue;
        }
        // SP_DEVICE_INTERFACE_DETAIL_DATA_W: DWORD cbSize followed by the path.
        let mut detail = vec![0u64; (needed as usize).div_ceil(8)];
        let header = detail.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        unsafe { (*header).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 };
        if unsafe { SetupDiGetDeviceInterfaceDetailW(devices, &entry, header, needed, &mut needed, &mut info) } == 0 {
            if !visit(EnumStep::Unavailable) {
                break;
            }
            continue;
        }
        let chars = (needed as usize - 4) / 2;
        let path_ptr = unsafe { (detail.as_ptr() as *const u8).add(4) as *const u16 };
        let path = from_wide(unsafe { std::slice::from_raw_parts(path_ptr, chars) });
        if path.is_empty() {
            if !visit(EnumStep::Unavailable) {
                break;
            }
            continue;
        }
        let container_id = read_container(devices, &info);
        if !visit(EnumStep::Interface(HidInterface { index, path, container_id })) {
            break;
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(devices) };
    match failure {
        Some(code) => Err(code),
        None => Ok(()),
    }
}

fn read_container(devices: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buffer = [0u8; 16];
    let mut kind: DEVPROPTYPE = 0;
    let mut needed = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(devices, info, &CONTAINER_ID, &mut kind, buffer.as_mut_ptr(), 16, &mut needed, 0)
    };
    if ok == 0 || kind != 0x0D || needed != 16 {
        return None;
    }
    let value = guid_from_bytes(&buffer);
    if value == "00000000-0000-0000-0000-000000000000" {
        None
    } else {
        Some(value)
    }
}

/// An OVERLAPPED operation whose buffer and event outlive a cancelled request.
/// Dropping it while the driver still owns the buffer would be unsound, so callers
/// keep unfinished operations in a retired list until they complete.
pub struct PendingIo {
    file: HANDLE,
    // Boxed so the addresses given to the driver stay fixed when this value moves.
    overlapped: Box<windows_sys::Win32::System::IO::OVERLAPPED>,
    buffer: Box<[u8]>,
    event: OwnedHandle,
    started: bool,
    completed: bool,
    transferred: u32,
    failure: u32,
    // Keeps the file handle open while the driver might still complete into the buffer.
    _keep: Option<std::sync::Arc<OwnedHandle>>,
}

unsafe impl Send for PendingIo {}

impl PendingIo {
    pub fn new(file: &std::sync::Arc<OwnedHandle>, length: usize, outgoing: Option<&[u8]>) -> Option<PendingIo> {
        let event = OwnedHandle(unsafe { CreateEventW(null(), 1, 0, null()) });
        if !event.is_valid() {
            return None;
        }
        let mut buffer = vec![0u8; length].into_boxed_slice();
        if let Some(data) = outgoing {
            let n = data.len().min(length);
            buffer[..n].copy_from_slice(&data[..n]);
        }
        let mut overlapped: Box<windows_sys::Win32::System::IO::OVERLAPPED> = Box::new(unsafe { zeroed() });
        overlapped.hEvent = event.raw();
        Some(PendingIo {
            file: file.raw(),
            overlapped,
            buffer,
            event,
            started: false,
            completed: false,
            transferred: 0,
            failure: 0,
            _keep: Some(file.clone()),
        })
    }

    /// Starts a read, a write, or a DeviceIoControl with this buffer as input.
    pub fn begin(&mut self, kind: IoKind) -> Result<(), String> {
        self.started = true;
        let mut transferred = 0u32;
        let ok = unsafe {
            match kind {
                IoKind::Read => windows_sys::Win32::Storage::FileSystem::ReadFile(
                    self.file,
                    self.buffer.as_mut_ptr(),
                    self.buffer.len() as u32,
                    &mut transferred,
                    &mut *self.overlapped,
                ),
                IoKind::Write => windows_sys::Win32::Storage::FileSystem::WriteFile(
                    self.file,
                    self.buffer.as_ptr(),
                    self.buffer.len() as u32,
                    &mut transferred,
                    &mut *self.overlapped,
                ),
                IoKind::Ioctl(code) => windows_sys::Win32::System::IO::DeviceIoControl(
                    self.file,
                    code,
                    self.buffer.as_ptr() as *const c_void,
                    self.buffer.len() as u32,
                    null_mut(),
                    0,
                    &mut transferred,
                    &mut *self.overlapped,
                ),
            }
        } != 0;
        self.failure = if ok { 0 } else { last_error() };
        if ok {
            // Completed synchronously; the OVERLAPPED result still holds the count.
            self.completed = false;
            return Ok(());
        }
        if self.failure == ERROR_IO_PENDING {
            return Ok(());
        }
        self.completed = true;
        Err(format!("HID I/O (Windows {})", self.failure))
    }

    pub fn is_complete(&mut self) -> bool {
        if !self.started || self.completed {
            return true;
        }
        let mut transferred = 0u32;
        let ok = unsafe { windows_sys::Win32::System::IO::GetOverlappedResult(self.file, &*self.overlapped, &mut transferred, 0) } != 0;
        let code = if ok { 0 } else { last_error() };
        if !ok && code == ERROR_IO_INCOMPLETE {
            return false;
        }
        self.completed = true;
        self.failure = code;
        self.transferred = transferred;
        true
    }

    /// Waits for completion. Ok(()) only for a successful transfer.
    pub fn wait(&mut self, timeout: Duration) -> Result<(), WaitError> {
        if !self.is_complete() {
            let result = unsafe { WaitForSingleObject(self.event.raw(), timeout.as_millis().min(u32::MAX as u128 - 1) as u32) };
            if result != WAIT_OBJECT_0 || !self.is_complete() {
                return Err(WaitError::TimedOut);
            }
        }
        if self.failure == 0 {
            Ok(())
        } else {
            Err(WaitError::Failed(self.failure))
        }
    }

    pub fn transferred(&self) -> u32 {
        self.transferred
    }

    pub fn data(&self) -> &[u8] {
        let n = (self.transferred as usize).min(self.buffer.len());
        &self.buffer[..n]
    }

    pub fn cancel(&mut self, settle: Duration) {
        unsafe {
            windows_sys::Win32::System::IO::CancelIoEx(self.file, &*self.overlapped);
            WaitForSingleObject(self.event.raw(), settle.as_millis() as u32);
        }
    }
}

impl Drop for PendingIo {
    fn drop(&mut self) {
        if self.is_complete() {
            return;
        }
        // The driver still owns the buffer and OVERLAPPED. Cancel, and if it does not
        // finish promptly, leak them (and keep the handles open) instead of freeing memory
        // the driver may still write to.
        self.cancel(Duration::from_millis(40));
        if self.is_complete() {
            return;
        }
        std::mem::forget(std::mem::replace(&mut self.overlapped, Box::new(unsafe { zeroed() })));
        std::mem::forget(std::mem::take(&mut self.buffer));
        std::mem::forget(std::mem::replace(&mut self.event, OwnedHandle(null_mut())));
        std::mem::forget(self._keep.take());
    }
}

#[derive(Clone, Copy)]
pub enum IoKind {
    Read,
    Write,
    Ioctl(u32),
}

pub enum WaitError {
    TimedOut,
    Failed(u32),
}

/// Operations whose cancellation has not completed yet. New transports wait for these.
pub struct RetiredIo {
    list: std::sync::Mutex<Vec<PendingIo>>,
}

impl RetiredIo {
    pub const fn new() -> RetiredIo {
        RetiredIo { list: std::sync::Mutex::new(Vec::new()) }
    }

    /// Releases completed operations. True when nothing is outstanding.
    pub fn reap(&self) -> bool {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.retain_mut(|io| !io.is_complete());
        list.is_empty()
    }

    /// Cancels an unfinished operation; one that still does not finish is kept alive.
    pub fn retire(&self, mut io: PendingIo, settle: Duration) {
        if !io.is_complete() {
            io.cancel(settle);
        }
        if !io.is_complete() {
            self.list.lock().unwrap_or_else(|e| e.into_inner()).push(io);
        }
    }
}
