//! RouterCraft core: GRBL protocol, safe G-code streaming, the machine thread and the UI API.
pub mod agent;
pub mod api;
mod calibrate;
pub mod camjobs;
pub mod cutsim;
pub mod codes;
pub mod events;
pub mod files;
pub mod guard;
pub mod job;
pub mod jobtools;
pub mod late;
pub mod level;
pub mod live;
pub mod machine;
pub mod macros;
pub mod pendant;
pub mod protocol;
pub mod serial;
pub mod seriallog;
mod setup;
mod toolhost;
pub mod transport;

pub use events::{Event, Sink};
pub use machine::{GuardOptions, JobState, Machine, MachineConfig, Snapshot};
pub use transport::Transport;

/// The system's own `curl`, for the few requests RouterCraft sends out. Windows has one in System32:
/// naming it keeps any other one on the PATH out of it.
pub fn curl() -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let own = std::path::Path::new(&root).join("System32").join("curl.exe");
        let mut c = std::process::Command::new(if own.is_file() { own.into_os_string() } else { "curl".into() });
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // Virus scanners and company networks that look into web traffic show a certificate of their own.
        // Windows trusts it, but it names no place to ask whether it was taken back, and then this curl
        // gives up where a browser goes on.
        c.arg("--ssl-no-revoke");
        c
    }
    #[cfg(not(windows))]
    std::process::Command::new("curl")
}

#[cfg(all(test, windows))]
mod tests {
    /// An option that the curl of this Windows doesn't know would stop every request.
    #[test]
    fn the_curl_of_windows_takes_our_options() {
        let out = super::curl().arg("--version").output().expect("Windows has a curl");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}
