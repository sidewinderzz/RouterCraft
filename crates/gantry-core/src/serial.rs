//! USB serial link to the controller.

use crate::transport::Transport;
use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct SerialTransport {
    /// Always there until the transport is dropped.
    port: Option<Box<dyn serialport::SerialPort>>,
    path: String,
    name: String,
}

/// Ports this program is in the middle of opening or closing. Windows can sit inside either
/// call for a long time when the USB side of the controller has stopped answering. A second
/// open on top of that only queues up behind the first, so say what is going on instead.
static IN_PROGRESS: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());

fn in_progress(path: &str) -> Option<&'static str> {
    IN_PROGRESS.lock().unwrap().iter().find(|(p, _)| p.eq_ignore_ascii_case(path)).map(|(_, what)| *what)
}

struct InProgress(String);

impl InProgress {
    fn start(path: &str, what: &'static str) -> Self {
        IN_PROGRESS.lock().unwrap().push((path.to_string(), what));
        InProgress(path.to_string())
    }
}

impl Drop for InProgress {
    fn drop(&mut self) {
        let mut l = IN_PROGRESS.lock().unwrap();
        if let Some(i) = l.iter().position(|(p, _)| *p == self.0) {
            l.remove(i);
        }
    }
}

fn replug(path: &str, what: &str) -> String {
    format!("This computer is still {what} {path} from the last try, which means the controller's USB side has stopped answering. Unplug the USB cable (or switch the machine off), wait five seconds, plug it back in and connect again.")
}

impl SerialTransport {
    pub fn open(path: &str, baud: u32) -> Result<Self, String> {
        // A close from a moment ago normally finishes within milliseconds: give it a second.
        let t0 = Instant::now();
        while let Some(what) = in_progress(path) {
            if what == "opening" || t0.elapsed() > Duration::from_secs(1) {
                return Err(replug(path, what));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _guard = InProgress::start(path, "opening");
        let port = open_port(path, baud)?;
        let _ = port.clear(serialport::ClearBuffer::All);
        Ok(Self { port: Some(port), path: path.to_string(), name: format!("{path} @ {baud}") })
    }

    fn port(&mut self) -> &mut Box<dyn serialport::SerialPort> {
        self.port.as_mut().expect("port is open until drop")
    }
}

impl Drop for SerialTransport {
    fn drop(&mut self) {
        let Some(port) = self.port.take() else { return };
        let guard = InProgress::start(&self.path, "closing");
        // Close on a thread of its own. Windows waits inside the close call for bytes the
        // controller never took, and that froze the whole machine thread: the window stayed on
        // "Connecting" for good and Cancel did nothing. Throwing the unsent bytes away first
        // lets most closes finish at once; the thread covers the rest.
        std::thread::spawn(move || {
            let _guard = guard;
            let _ = port.clear(serialport::ClearBuffer::All);
            drop(port);
        });
    }
}

fn open_failed(path: &str, missing: bool, busy: bool, detail: &str) -> String {
    if missing {
        format!("{path} isn't there any more. Is the USB cable plugged in?")
    } else if busy {
        format!("Another program has {path} open. Close it (Carbide Motion, gSender, UGS, a slicer) and try again.")
    } else if detail.to_lowercase().contains("permission denied") {
        // Linux: serial ports belong to a group that new users aren't in.
        format!("This user isn't allowed to use {path}. On most Linux systems `sudo usermod -aG dialout $USER` changes that (the group is `uucp` on Arch). Log out and in again afterwards.")
    } else {
        format!("Couldn't open {path}: {detail}")
    }
}

fn open_with_library(path: &str, baud: u32) -> Result<Box<dyn serialport::SerialPort>, String> {
    let mut port = serialport::new(path, baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_millis(10))
        .open()
        .map_err(|e| {
            let text = e.to_string();
            let low = text.to_lowercase();
            open_failed(path, e.kind() == serialport::ErrorKind::NoDevice, low.contains("access") || low.contains("busy") || low.contains("lock"), &text)
        })?;
    // The Shapeoko's USB serial takes no data until DTR is up: with it low, even the first
    // status query blocks and the connection never comes up.
    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);
    Ok(port)
}

#[cfg(not(windows))]
fn open_port(path: &str, baud: u32) -> Result<Box<dyn serialport::SerialPort>, String> {
    open_with_library(path, baud)
}

/// Open the COM port with DTR and RTS raised by the settings call itself, the way gSender and
/// Carbide Motion do. The library's own open first sets DTR low and raises it with a second call
/// a moment later. The Shapeoko only talks while DTR is up, and that quick down-and-up blip is
/// the prime suspect for the connects that never answered until the cable was replugged.
#[cfg(windows)]
fn open_port(path: &str, baud: u32) -> Result<Box<dyn serialport::SerialPort>, String> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Devices::Communication::{GetCommState, SetCommState, DCB};
    use windows_sys::Win32::Foundation::{GetLastError, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING};

    let mut name: Vec<u16> = if path.starts_with('\\') { Vec::new() } else { r"\\.\".encode_utf16().collect() };
    name.extend(path.encode_utf16());
    name.push(0);
    let handle = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0 as HANDLE) };
    if handle == INVALID_HANDLE_VALUE {
        let code = unsafe { GetLastError() };
        let detail = match code {
            // "A device attached to the system is not functioning", semaphore timeout, not connected.
            31 | 121 | 1167 => format!("Windows could not reach the USB device (error {code}). Unplug the USB cable, wait five seconds and plug it back in."),
            _ => std::io::Error::from_raw_os_error(code as i32).to_string(),
        };
        return Err(open_failed(path, matches!(code, 2 | 3), code == 5, &detail));
    }
    // From here the library's port type owns the handle and closes it on any early return.
    let mut port = unsafe { serialport::COMPort::from_raw_handle(handle as _) };

    let mut dcb: DCB = unsafe { std::mem::zeroed() };
    dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
    let mut ok = unsafe { GetCommState(handle, &mut dcb) } != 0;
    if ok {
        // Bits: 0 binary, 1 parity check, 2-3 CTS/DSR output flow, 4-5 DTR mode, 6 DSR
        // sensitivity, 7 continue on XOFF, 8-9 XON/XOFF, 10 error char, 11 strip nulls,
        // 12-13 RTS mode, 14 abort on error. Keep 1 and 7 as found, binary on, DTR and RTS
        // "enabled" (held high while the port is open), everything else off.
        dcb._bitfield = (dcb._bitfield & ((1 << 1) | (1 << 7))) | 1 | (1 << 4) | (1 << 12);
        dcb.BaudRate = baud;
        dcb.ByteSize = 8;
        dcb.Parity = 0; // none
        dcb.StopBits = 0; // one
        dcb.XonChar = 17;
        dcb.XoffChar = 19;
        ok = unsafe { SetCommState(handle, &dcb) } != 0;
    }
    if !ok {
        // An adapter that refuses these settings: fall back to the library's way.
        drop(port);
        return open_with_library(path, baud);
    }
    use serialport::SerialPort;
    port.set_timeout(Duration::from_millis(10)).map_err(|e| open_failed(path, false, false, &e.to_string()))?;
    Ok(Box::new(port))
}

impl Transport for SerialTransport {
    fn wake(&mut self) {
        // Errors are ignored: some adapters have no such lines.
        let _ = self.port().write_data_terminal_ready(true);
        let _ = self.port().write_request_to_send(true);
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let _ = self.port().set_timeout(timeout.max(Duration::from_millis(1)));
        match self.port().read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(e),
        }
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        // Two Windows traps handled here:
        //  - The library's timeout covers writes as well as reads, and reads use a few
        //    milliseconds. A write that took longer (the controller busy homing, say) failed
        //    with "semaphore timeout (os error 121)" and RouterCraft dropped the link. Writes get
        //    their own, much longer, limit and carry on after a short stall.
        //  - flush() waits for the device to take every byte and never returns on a port that
        //    isn't listening, which froze Cancel. So no flush.
        let _ = self.port().set_timeout(Duration::from_millis(250));
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut rest = data;
        while !rest.is_empty() {
            match self.port().write(rest) {
                Ok(n) if n > 0 => rest = &rest[n..],
                Ok(_) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                // Windows reports a write timeout as os error 121.
                Err(e) if e.raw_os_error() == Some(121) => {}
                Err(e) => return Err(e),
            }
            if !rest.is_empty() && Instant::now() > deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the port stopped taking data for 3 seconds (cable, USB hub, or the wrong port)"));
            }
        }
        Ok(())
    }
    fn name(&self) -> String {
        self.name.clone()
    }
}

#[derive(serde::Serialize)]
pub struct PortInfo {
    pub name: String,
    pub desc: String,
}

/// Serial ports on this computer, USB ones first.
pub fn list_ports() -> Vec<PortInfo> {
    let mut out: Vec<PortInfo> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        // macOS lists each port twice; opening the `tty.` one waits for a modem to answer.
        .filter(|p| !p.port_name.starts_with("/dev/tty."))
        .map(|p| {
            let desc = match &p.port_type {
                serialport::SerialPortType::UsbPort(u) => {
                    let mut d = u.product.clone().unwrap_or_else(|| "USB serial".into());
                    if let Some(m) = &u.manufacturer {
                        d = format!("{d} ({m})");
                    }
                    d
                }
                serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
                _ => String::new(),
            };
            PortInfo { name: p.port_name, desc }
        })
        .collect();
    // USB ports first, Bluetooth last: a Bluetooth port is hardly ever the machine and is slow to open.
    out.sort_by_key(|p| (p.desc == "Bluetooth", p.desc.is_empty(), p.name.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_that_won_t_open_says_what_to_do() {
        assert!(open_failed("COM5", false, true, "Access is denied.").contains("Another program"));
        assert!(open_failed("COM5", true, false, "").contains("cable"));
        assert!(open_failed("/dev/ttyACM0", false, false, "Permission denied").contains("dialout"));
        assert!(open_failed("COM5", false, false, "odd").ends_with("odd"));
    }
}
