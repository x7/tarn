use std::io::{self, ErrorKind};
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr;

use serde::Serialize;
use serde::de::DeserializeOwned;

const HEADER: usize = 4;
const CONTROL_SIZE: usize = 256;
const MESSAGE_LIMIT: usize = 256 * 1024 * 1024;
const FILE_LIMIT: usize = 4;

pub struct Wire {
    stream: UnixStream,
}

pub struct Received<T> {
    pub message: T,
    pub files: Vec<OwnedFd>,
    pub sender: Option<i32>,
}

#[repr(align(8))]
struct Control([u8; CONTROL_SIZE]);

fn broken(reason: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

fn check(result: isize) -> io::Result<usize> {
    match result < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(result as usize),
    }
}

fn retry(mut run: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
    loop {
        match run() {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

impl Wire {
    pub fn new(stream: UnixStream) -> Wire {
        Wire { stream }
    }

    pub fn pair() -> io::Result<(Wire, Wire)> {
        let (first, second) = UnixStream::pair()?;

        Ok((Wire { stream: first }, Wire { stream: second }))
    }

    pub fn try_clone(&self) -> io::Result<Wire> {
        Ok(Wire { stream: self.stream.try_clone()? })
    }

    pub fn into_file(self) -> OwnedFd {
        self.stream.into()
    }

    pub fn raw(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    pub fn identify_senders(&self) {
        let on: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                self.raw(),
                libc::SOL_SOCKET,
                libc::SO_PASSCRED,
                &on as *const libc::c_int as *const libc::c_void,
                mem::size_of::<libc::c_int>() as u32,
            )
        };
    }

    pub fn send<T: Serialize>(&self, message: &T, files: &[RawFd]) -> io::Result<()> {
        self.send_sized(message, files, 0)
    }

    pub fn send_sized<T: Serialize>(&self, message: &T, files: &[RawFd], size: usize) -> io::Result<()> {
        let mut data = Vec::with_capacity(HEADER + size);
        data.resize(HEADER, 0u8);
        data = postcard::to_extend(message, data).map_err(|_| broken("a message that can't be packed"))?;
        let length = (data.len() - HEADER) as u32;
        data[..HEADER].copy_from_slice(&length.to_le_bytes());

        let mut sent = self.send_first(&data, files)?;
        while sent < data.len() {
            let rest = &data[sent..];
            let send = || unsafe { libc::send(self.raw(), rest.as_ptr().cast(), rest.len(), libc::MSG_NOSIGNAL) };
            sent += retry(|| check(send()))?;
        }

        Ok(())
    }

    fn send_first(&self, data: &[u8], files: &[RawFd]) -> io::Result<usize> {
        assert!(files.len() <= FILE_LIMIT);
        let mut part = libc::iovec { iov_base: data.as_ptr() as *mut libc::c_void, iov_len: data.len() };
        let mut control = Control([0; CONTROL_SIZE]);
        let mut header: libc::msghdr = unsafe { mem::zeroed() };
        header.msg_iov = &mut part;
        header.msg_iovlen = 1;
        if !files.is_empty() {
            let bytes = mem::size_of_val(files) as u32;
            header.msg_control = control.0.as_mut_ptr().cast();
            header.msg_controllen = unsafe { libc::CMSG_SPACE(bytes) } as _;
            unsafe {
                let entry = libc::CMSG_FIRSTHDR(&header);
                (*entry).cmsg_level = libc::SOL_SOCKET;
                (*entry).cmsg_type = libc::SCM_RIGHTS;
                (*entry).cmsg_len = libc::CMSG_LEN(bytes) as _;
                ptr::copy_nonoverlapping(files.as_ptr(), libc::CMSG_DATA(entry).cast(), files.len());
            }
        }

        retry(|| check(unsafe { libc::sendmsg(self.raw(), &header, libc::MSG_NOSIGNAL) }))
    }

    pub fn receive<T: DeserializeOwned>(&self) -> io::Result<Received<T>> {
        let mut head = [0u8; HEADER];
        let (count, files, sender) = self.receive_first(&mut head)?;
        if count == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }

        self.fill(&mut head[count..])?;
        let length = u32::from_le_bytes(head) as usize;
        if length > MESSAGE_LIMIT {
            return Err(broken("a message that is too long"));
        }

        let mut data = vec![0u8; length];
        self.fill(&mut data)?;
        let message = postcard::from_bytes(&data).map_err(|_| broken("a message that makes no sense"))?;

        Ok(Received { message, files, sender })
    }

    fn receive_first(&self, head: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>, Option<i32>)> {
        let mut part = libc::iovec { iov_base: head.as_mut_ptr().cast(), iov_len: head.len() };
        let mut control = Control([0; CONTROL_SIZE]);
        let mut header: libc::msghdr = unsafe { mem::zeroed() };
        header.msg_iov = &mut part;
        header.msg_iovlen = 1;
        header.msg_control = control.0.as_mut_ptr().cast();
        header.msg_controllen = CONTROL_SIZE as _;
        let count = retry(|| {
            header.msg_controllen = CONTROL_SIZE as _;

            check(unsafe { libc::recvmsg(self.raw(), &mut header, libc::MSG_CMSG_CLOEXEC) })
        })?;

        let mut files = Vec::new();
        let mut sender = None;
        let mut entry = unsafe { libc::CMSG_FIRSTHDR(&header) };
        while !entry.is_null() {
            let info = unsafe { &*entry };
            let data = unsafe { libc::CMSG_DATA(entry) };
            if info.cmsg_level == libc::SOL_SOCKET && info.cmsg_type == libc::SCM_RIGHTS {
                files.extend(unsafe { take_files(info, data) });
            }

            if info.cmsg_level == libc::SOL_SOCKET && info.cmsg_type == libc::SCM_CREDENTIALS {
                sender = Some(unsafe { ptr::read_unaligned(data.cast::<libc::ucred>()) }.pid);
            }

            entry = unsafe { libc::CMSG_NXTHDR(&header, entry) };
        }

        Ok((count, files, sender))
    }

    fn fill(&self, mut space: &mut [u8]) -> io::Result<()> {
        while !space.is_empty() {
            let mut read = || unsafe { libc::recv(self.raw(), space.as_mut_ptr().cast(), space.len(), libc::MSG_WAITALL) };
            let count = retry(|| check(read()))?;
            if count == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }

            space = &mut space[count..];
        }

        Ok(())
    }
}

unsafe fn take_files(info: &libc::cmsghdr, data: *const u8) -> Vec<OwnedFd> {
    let bytes = info.cmsg_len as usize - unsafe { libc::CMSG_LEN(0) } as usize;
    let count = bytes / mem::size_of::<RawFd>();

    (0..count)
        .map(|index| unsafe { OwnedFd::from_raw_fd(ptr::read_unaligned(data.cast::<RawFd>().add(index))) })
        .collect()
}

pub fn wait(files: &[RawFd], timeout: i32) -> Vec<bool> {
    let mut list: Vec<libc::pollfd> =
        files.iter().map(|file| libc::pollfd { fd: *file, events: libc::POLLIN, revents: 0 }).collect();
    unsafe { libc::poll(list.as_mut_ptr(), list.len() as libc::nfds_t, timeout) };

    list.iter().map(|entry| entry.revents != 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_files_arrive_together() {
        let (first, second) = Wire::pair().unwrap();
        let file = std::fs::File::open("/dev/null").unwrap();
        let body = vec![7u8; 300_000];
        let writer = std::thread::spawn(move || first.send(&("hello".to_string(), body), &[file.as_raw_fd()]).unwrap());
        let received: Received<(String, Vec<u8>)> = second.receive().unwrap();
        writer.join().unwrap();
        assert_eq!(received.message.0, "hello");
        assert_eq!(received.message.1.len(), 300_000);
        assert_eq!(received.files.len(), 1);
        assert!(second.receive::<u8>().is_err());
    }
}
