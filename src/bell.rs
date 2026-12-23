use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;

#[derive(Clone)]
pub struct Bell(Arc<OwnedFd>);

impl Bell {
    pub fn new() -> Bell {
        let file = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        assert!(file >= 0, "a bell");

        Bell(Arc::new(unsafe { OwnedFd::from_raw_fd(file) }))
    }

    pub fn ring(&self) {
        let ring = 1u64;
        unsafe { libc::write(self.raw(), (&ring as *const u64).cast(), 8) };
    }

    pub fn quiet(&self) {
        let mut count = 0u64;
        unsafe { libc::read(self.raw(), (&mut count as *mut u64).cast(), 8) };
    }

    pub fn raw(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
