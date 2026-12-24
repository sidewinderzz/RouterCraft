//! A byte pipe to a GRBL controller: a real USB serial port or the built-in simulator.

use std::io;
use std::time::Duration;

/// Byte pipe to a controller. The machine thread owns the transport.
///
/// `read` must return within `timeout` with `Ok(0)` if nothing arrived (it must not block
/// forever), so the machine thread can keep polling status and sending lines.
pub trait Transport: Send {
    /// Read whatever bytes are available into `buf`, waiting at most `timeout`.
    /// Returns `Ok(0)` on timeout. An `Err` means the link is gone.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;
    /// Write all bytes. Realtime commands (`?`, `!`, `~`, 0x18, 0x85, 0x90..) are single bytes
    /// and must be written immediately, never queued behind line data.
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    /// Human readable name, e.g. "COM3 @ 115200" or "Simulator".
    fn name(&self) -> String;
    /// Raise the modem lines (DTR/RTS). Opening a port leaves them low so that a controller
    /// that is still running is not reset; this is the fallback when nothing answers.
    fn wake(&mut self) {}
    /// Save a copy of the recent traffic somewhere the user can find it, if this link keeps
    /// one. `saved` is told where it went, once it is there.
    fn snapshot(&mut self, _why: &str, _saved: Box<dyn FnOnce(String) + Send>) {}
}
