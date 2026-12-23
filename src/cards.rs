use std::io::Read;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};

use crate::host::start_thread;
use crate::wire::Wire;

const QUIET: [(&str, &str); 3] =
    [("__GL_SHADER_DISK_CACHE", "0"), ("MESA_SHADER_CACHE_DISABLE", "true"), ("MESA_LOG_LEVEL", "error")];
const PASSED_ON: [&str; 2] = ["TARN_LOG", "TARN_SOFT_GL"];

pub struct Card {
    pub pid: i32,
    pub file: OwnedFd,
}

pub fn start() -> Option<Card> {
    let (ours, theirs) = Wire::pair().ok()?;
    let mut child = Command::new("/proc/self/exe");
    child.arg("--graphics").env_clear().envs(QUIET).stdin(Stdio::from(theirs.into_file())).stdout(Stdio::piped());
    for name in PASSED_ON {
        if let Some(value) = std::env::var_os(name) {
            child.env(name, value);
        }
    }

    if std::env::var_os("TARN_LOG").is_none() {
        child.stderr(Stdio::null());
    }

    let mut child = child.spawn().ok()?;
    let own = child.id() as i32;
    let mut text = String::new();
    child.stdout.take()?.read_to_string(&mut text).ok()?;
    start_thread(move || {
        let _ = child.wait();
    });

    Some(Card { pid: text.trim().parse().unwrap_or(own), file: ours.into_file() })
}
