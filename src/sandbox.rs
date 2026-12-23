use std::ffi::{CStr, CString};
use std::fs;
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr;

use libc::{BPF_ABS, BPF_ALU, BPF_AND, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, c_long, sock_filter, sock_fprog};
use serde::{Deserialize, Serialize};

use crate::wire::Wire;

const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const REFUSE: u32 = 0x0005_0000;
const FIRST_ARGUMENT: u32 = 16;
const MAP_OFFSET: u32 = FIRST_ARGUMENT + 5 * 8;
const COMPILER_SPACE: u64 = 12 << 30;
const COMPILER_SECONDS: u64 = 400;
pub const CODE_START: u64 = 1 << 32;
const EMPTY_ROOT: &CStr = c"/tmp";

#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: u32 = 0xc000_00b7;

const PLAIN_CALLS: [c_long; 40] = [
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    libc::SYS_ppoll,
    libc::SYS_futex,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_close,
    libc::SYS_fstat,
    libc::SYS_lseek,
    libc::SYS_shutdown,
    libc::SYS_clock_gettime,
    libc::SYS_clock_getres,
    libc::SYS_clock_nanosleep,
    libc::SYS_nanosleep,
    libc::SYS_gettimeofday,
    libc::SYS_getrandom,
    libc::SYS_exit,
    libc::SYS_exit_group,
    libc::SYS_rt_sigreturn,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_sigaltstack,
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_sched_getaffinity,
    libc::SYS_sched_yield,
    libc::SYS_gettid,
    libc::SYS_getpid,
    libc::SYS_restart_syscall,
    libc::SYS_membarrier,
    libc::SYS_eventfd2,
    libc::SYS_getrusage,
];

#[cfg(target_arch = "x86_64")]
const EXTRA_CALLS: [c_long; 2] = [libc::SYS_poll, libc::SYS_time];
#[cfg(target_arch = "aarch64")]
const EXTRA_CALLS: [c_long; 0] = [];

const FILE_COMMANDS: [u32; 5] =
    [libc::F_GETFL as u32, libc::F_SETFL as u32, libc::F_GETFD as u32, libc::F_DUPFD_CLOEXEC as u32, libc::F_ADD_SEALS as u32];

const DEVICE_KIND: u32 = 0xff00;
const CARD_KINDS: [u32; 2] = [0x4600, 0x6400];
const SCREEN_CALLS: [c_long; 2] = [libc::SYS_memfd_create, libc::SYS_ftruncate];
const CARD_CALLS: [c_long; 5] =
    [SCREEN_CALLS[0], SCREEN_CALLS[1], libc::SYS_openat, libc::SYS_newfstatat, libc::SYS_readlinkat];

const SHOWN: [&str; 9] =
    ["/usr", "/lib", "/lib64", "/bin", "/etc/ld.so.cache", "/etc/alternatives", "/etc/glvnd", "/etc/drirc", "/sys"];

#[derive(Clone, Copy, Default, PartialEq)]
enum Code {
    #[default]
    Never,
    Handed,
    Made,
}

#[derive(Default)]
struct Powers {
    calls: &'static [c_long],
    devices: &'static [u32],
    code: Code,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Role {
    Page,
    Compiler,
}

#[derive(Clone, Copy)]
pub struct Trades {
    pub prepare: fn(),
    pub page: fn(Wire),
    pub compiler: fn(Wire),
}

pub struct Zygote {
    wire: Wire,
    starter: libc::pid_t,
}

fn step(code: u32, value: u32) -> sock_filter {
    sock_filter { code: code as u16, jt: 0, jf: 0, k: value }
}

fn unless_equal(value: u32, skip: u8) -> sock_filter {
    sock_filter { code: (BPF_JMP | BPF_JEQ | BPF_K) as u16, jt: 0, jf: skip, k: value }
}

fn refuse(error: i32) -> sock_filter {
    step(BPF_RET | BPF_K, REFUSE | error as u32)
}

fn load(offset: u32) -> sock_filter {
    step(BPF_LD | BPF_W | BPF_ABS, offset)
}

fn allow_when(call: c_long, argument: u32, mask: u32, wanted: &[u32]) -> Vec<sock_filter> {
    let mut body = vec![load(FIRST_ARGUMENT + argument * 8), step(BPF_ALU | BPF_AND | BPF_K, mask)];
    for value in wanted {
        body.push(unless_equal(*value, 1));
        body.push(step(BPF_RET | BPF_K, ALLOW));
    }

    body.push(refuse(libc::EPERM));
    let mut rule = vec![unless_equal(call as u32, body.len() as u8)];
    rule.extend(body);

    rule
}

fn handed_code() -> Vec<sock_filter> {
    let executable = libc::PROT_EXEC as u32;
    let mut body = vec![
        load(FIRST_ARGUMENT + 2 * 8),
        step(BPF_ALU | BPF_AND | BPF_K, executable),
        unless_equal(0, 1),
        step(BPF_RET | BPF_K, ALLOW),
    ];
    let demands = [
        (FIRST_ARGUMENT + 2 * 8, u32::MAX, libc::PROT_READ as u32 | executable),
        (FIRST_ARGUMENT + 3 * 8, u32::MAX, (libc::MAP_PRIVATE | libc::MAP_FIXED) as u32),
        (MAP_OFFSET + 4, u32::MAX, (CODE_START >> 32) as u32),
    ];
    for (place, mask, value) in demands {
        body.extend([load(place), step(BPF_ALU | BPF_AND | BPF_K, mask), sock_filter { jt: 1, ..unless_equal(value, 0) }, refuse(libc::EPERM)]);
    }

    body.push(step(BPF_RET | BPF_K, ALLOW));
    let mut rule = vec![unless_equal(libc::SYS_mmap as u32, body.len() as u8)];
    rule.extend(body);

    rule
}

fn rules(powers: &Powers) -> Vec<sock_filter> {
    let right_machine = sock_filter { jt: 1, ..unless_equal(ARCHITECTURE, 0) };
    let mut rules = vec![load(4), right_machine, step(BPF_RET | BPF_K, KILL), load(0)];
    for call in PLAIN_CALLS.iter().chain(&EXTRA_CALLS).chain(powers.calls) {
        rules.push(unless_equal(*call as u32, 1));
        rules.push(step(BPF_RET | BPF_K, ALLOW));
    }

    let executable = libc::PROT_EXEC as u32;
    let thread = libc::CLONE_THREAD as u32;
    let code: &[u32] = match powers.code {
        Code::Made => &[0, libc::PROT_EXEC as u32],
        _ => &[0],
    };
    if powers.code == Code::Handed {
        rules.extend(handed_code());
    }

    rules.extend(allow_when(libc::SYS_mmap, 2, executable, code));
    rules.extend(allow_when(libc::SYS_mprotect, 2, executable, code));
    if !powers.devices.is_empty() {
        rules.extend(allow_when(libc::SYS_ioctl, 1, DEVICE_KIND, powers.devices));
    }

    rules.extend(allow_when(libc::SYS_clone, 0, thread, &[thread]));
    rules.extend(allow_when(libc::SYS_prctl, 0, u32::MAX, &[libc::PR_SET_NAME as u32]));
    rules.extend(allow_when(libc::SYS_tgkill, 0, u32::MAX, &[unsafe { libc::getpid() } as u32]));
    rules.extend(allow_when(libc::SYS_fcntl, 1, u32::MAX, &FILE_COMMANDS));
    rules.push(unless_equal(libc::SYS_clone3 as u32, 1));
    rules.push(refuse(libc::ENOSYS));
    rules.push(refuse(libc::EPERM));

    rules
}

pub fn lock_down() -> io::Result<()> {
    lock_down_with(&Powers::default())
}

fn lock_down_as(role: Role) -> io::Result<()> {
    match role {
        Role::Page => lock_down_with(&Powers { code: Code::Handed, ..Powers::default() }),
        Role::Compiler => {
            limit_effort();

            lock_down_with(&Powers { calls: &SCREEN_CALLS, ..Powers::default() })
        }
    }
}

fn limit_effort() {
    for (kind, most) in [(libc::RLIMIT_AS, COMPILER_SPACE), (libc::RLIMIT_CPU, COMPILER_SECONDS)] {
        let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
        unsafe { libc::setrlimit(kind, &limit) };
    }
}

fn lock_down_with(powers: &Powers) -> io::Result<()> {
    let mut rules = rules(powers);
    let program = sock_fprog { len: rules.len() as u16, filter: rules.as_mut_ptr() };
    let done = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program as *const sock_fprog) == 0
    };

    match done {
        true => Ok(()),
        false => Err(io::Error::last_os_error()),
    }
}

fn map_user(user: u32, group: u32) -> io::Result<()> {
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/uid_map", format!("{user} {user} 1"))?;

    fs::write("/proc/self/gid_map", format!("{group} {group} 1"))
}

fn enter_namespaces() -> bool {
    let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
    let kinds = libc::CLONE_NEWUSER
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWNS;

    unsafe { libc::unshare(kinds) == 0 && map_user(user, group).is_ok() }
}

fn done(result: c_long) -> io::Result<()> {
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn mount(from: &CStr, to: &CStr, kind: Option<&CStr>, flags: libc::c_ulong) -> io::Result<()> {
    let kind = kind.map_or(ptr::null(), CStr::as_ptr);

    done(unsafe { libc::mount(from.as_ptr(), to.as_ptr(), kind, flags, ptr::null()) } as c_long)
}

fn show_path(path: &Path) -> io::Result<()> {
    let place = Path::new(EMPTY_ROOT.to_str().unwrap_or_default()).join(path.strip_prefix("/").unwrap_or(path));
    let parent = place.parent().unwrap_or(&place);
    fs::create_dir_all(parent)?;
    match path.is_dir() {
        true => fs::create_dir_all(&place)?,
        false => fs::write(&place, "")?,
    }

    let [from, to] = [path, &place].map(|path| CString::new(path.as_os_str().as_bytes()).unwrap_or_default());

    mount(&from, &to, None, libc::MS_BIND | libc::MS_REC)
}

fn hide_files(shown: &[PathBuf]) -> io::Result<()> {
    let here = c".";
    let locked = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    let flags = match shown.is_empty() {
        true => locked | libc::MS_RDONLY,
        false => locked,
    };
    mount(c"none", c"/", None, libc::MS_REC | libc::MS_PRIVATE)?;
    mount(c"none", EMPTY_ROOT, Some(c"tmpfs"), flags)?;
    for path in shown {
        show_path(path)?;
    }

    if !shown.is_empty() {
        let own = Path::new(EMPTY_ROOT.to_str().unwrap_or_default()).join("proc");
        fs::create_dir_all(own)?;
        mount(c"none", c"/tmp/proc", Some(c"proc"), locked)?;
    }

    unsafe {
        done(libc::chdir(EMPTY_ROOT.as_ptr()) as c_long)?;
        done(libc::syscall(libc::SYS_pivot_root, here.as_ptr(), here.as_ptr()))?;
        done(libc::umount2(here.as_ptr(), libc::MNT_DETACH) as c_long)?;
    }

    match shown.is_empty() {
        true => Ok(()),
        false => mount(c"none", c"/", None, libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | locked),
    }
}

fn drop_powers() {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }

    let header = Header { version: 0x2008_0522, pid: 0 };
    let nothing = [0u32; 6];
    unsafe {
        libc::syscall(libc::SYS_capset, &header as *const Header, nothing.as_ptr());
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0);
    }
}

fn detach_terminal() {
    unsafe {
        let nothing = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        libc::dup2(nothing, 0);
        libc::dup2(nothing, 1);
        libc::close(nothing);
    }
}

fn log(text: &str) {
    if std::env::var_os("TARN_LOG").is_some() {
        eprintln!("sandbox: {text}");
    }
}

fn move_out_of_sight() {
    if !enter_namespaces() {
        return;
    }

    if unsafe { libc::fork() } != 0 {
        unsafe { libc::_exit(0) };
    }

    if let Err(error) = hide_files(&[]) {
        log(&format!("files are still visible: {error}"));
    }
}

fn serve(wire: Wire, trades: Trades) -> ! {
    detach_terminal();
    move_out_of_sight();

    (trades.prepare)();
    drop_powers();
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
    while let Ok(received) = wire.receive::<Role>() {
        let Some(file) = received.files.into_iter().next() else {
            continue;
        };

        if unsafe { libc::fork() } == 0 {
            drop(wire);
            start_locked_process(file, received.message, trades);
        }
    }

    unsafe { libc::_exit(0) }
}

pub fn confine() {
    move_out_of_sight();

    detach_terminal_input();
    drop_powers();
    if let Err(error) = lock_down() {
        eprintln!("Tarn can't lock down its media process, so it won't play anything: {error}");
        unsafe { libc::_exit(1) };
    }
}

fn card_files() -> Vec<PathBuf> {
    let is_card = |path: &PathBuf| {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();

        name.starts_with("nvidia") || matches!(name, "dri" | "null" | "zero" | "urandom")
    };
    let devices = fs::read_dir("/dev").into_iter().flatten().flatten().map(|entry| entry.path()).filter(is_card);

    SHOWN.iter().map(PathBuf::from).chain(devices).filter(|path| path.exists()).collect()
}

fn detach_output() {
    unsafe {
        let nothing = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        libc::dup2(nothing, 1);
        libc::close(nothing);
    }
}

pub fn isolate_graphics() -> bool {
    if !enter_namespaces() {
        detach_output();

        return false;
    }

    let child = unsafe { libc::fork() };
    if child != 0 {
        println!("{child}");
        unsafe { libc::_exit(0) };
    }

    detach_output();
    let is_hidden = hide_files(&card_files());
    if let Err(error) = &is_hidden {
        log(&format!("the graphics process still sees files: {error}"));
    }

    is_hidden.is_ok()
}

pub fn confine_graphics(is_hidden: bool, is_hardware: bool) -> io::Result<()> {
    detach_terminal_input();
    drop_powers();
    let powers = match is_hidden && is_hardware {
        true => Powers { calls: &CARD_CALLS, devices: &CARD_KINDS, code: Code::Never },
        false => Powers { calls: &SCREEN_CALLS, devices: &[], code: Code::Made },
    };

    lock_down_with(&powers)
}

fn detach_terminal_input() {
    unsafe { libc::close(0) };
}

fn start_locked_process(file: OwnedFd, role: Role, trades: Trades) -> ! {
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
    #[cfg(feature = "profile")]
    crate::profile::start();
    if let Err(error) = lock_down_as(role) {
        eprintln!("Tarn can't lock down its page process, so it won't open pages: {error}");
        unsafe { libc::_exit(1) };
    }

    let run = match role {
        Role::Page => trades.page,
        Role::Compiler => trades.compiler,
    };
    run(Wire::new(UnixStream::from(file)));
    unsafe { libc::_exit(0) }
}

impl Zygote {
    pub fn start(trades: Trades) -> Zygote {
        let (ours, theirs) = Wire::pair().expect("a socket pair");
        let child = unsafe { libc::fork() };
        if child == 0 {
            drop(ours);
            serve(theirs, trades);
        }

        Zygote { wire: ours, starter: child }
    }

    pub fn spawn(&self, role: Role) -> io::Result<Wire> {
        unsafe { libc::waitpid(self.starter, std::ptr::null_mut(), libc::WNOHANG) };
        let (ours, theirs) = Wire::pair()?;
        ours.identify_senders();
        let file = theirs.into_file();
        self.wire.send(&role, &[file.as_raw_fd()])?;

        Ok(ours)
    }
}

pub fn shared_memory(size: usize) -> io::Result<OwnedFd> {
    if size as u64 >= CODE_START {
        return Err(ErrorKind::InvalidInput.into());
    }

    let file = memory_file()?;
    let ready = unsafe { libc::ftruncate(file.as_raw_fd(), size as libc::off_t) == 0 } && seal(&file, FIXED_SIZE);

    match ready {
        true => Ok(file),
        false => Err(io::Error::last_os_error()),
    }
}

const FIXED_SIZE: i32 = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
const FIXED: i32 = FIXED_SIZE | libc::F_SEAL_WRITE;
const GROWING: i32 = FIXED_SIZE | libc::F_SEAL_FUTURE_WRITE;

fn seal(file: &OwnedFd, seals: i32) -> bool {
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) == 0 }
}

fn has_seals(file: &OwnedFd, wanted: i32) -> bool {
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) & wanted == wanted }
}

pub fn is_sealed(file: &OwnedFd) -> bool {
    has_seals(file, FIXED) || has_seals(file, GROWING)
}

pub fn has_fixed_size(file: &OwnedFd) -> bool {
    has_seals(file, FIXED_SIZE)
}

pub fn growing_code_file(size: usize) -> io::Result<(OwnedFd, Shared)> {
    let file = memory_file()?;
    if unsafe { libc::ftruncate(file.as_raw_fd(), CODE_START as libc::off_t + size as libc::off_t) } != 0 {
        return Err(io::Error::last_os_error());
    }

    let ground = Shared::map_at(&file, CODE_START, size)?;

    match seal(&file, GROWING) {
        true => Ok((file, ground)),
        false => Err(io::Error::last_os_error()),
    }
}

pub fn code_file(image: &[u8]) -> io::Result<OwnedFd> {
    let mut file = std::fs::File::from(memory_file()?);
    file.seek(SeekFrom::Start(CODE_START))?;
    file.write_all(image)?;
    let file = OwnedFd::from(file);

    match seal(&file, FIXED) {
        true => Ok(file),
        false => Err(io::Error::last_os_error()),
    }
}

fn memory_file() -> io::Result<OwnedFd> {
    use std::os::fd::FromRawFd;

    let raw: RawFd = unsafe { libc::memfd_create(c"tarn".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

pub struct Shared {
    start: *mut u8,
    size: usize,
}

unsafe impl Send for Shared {}

impl Shared {
    pub fn map(file: &OwnedFd, size: usize) -> io::Result<Shared> {
        Shared::map_at(file, 0, size)
    }

    pub fn map_at(file: &OwnedFd, at: u64, size: usize) -> io::Result<Shared> {
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        let start = unsafe { libc::mmap(ptr::null_mut(), size, protection, libc::MAP_SHARED, file.as_raw_fd(), at as libc::off_t) };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Shared { start: start.cast(), size })
    }

    pub fn words(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.start.cast(), self.size / 4) }
    }

    pub fn words_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.start.cast(), self.size / 4) }
    }

    pub fn bytes(&self) -> *mut u8 {
        self.start
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.start.cast(), self.size) };
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt;

    use super::*;

    fn is_refused(result: c_long) -> bool {
        result == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn break_out() -> i32 {
        let nothing: *const u8 = ptr::null();
        let path = c"/etc/passwd".as_ptr();
        let page = 4096usize;
        let executable = libc::PROT_READ | libc::PROT_EXEC;
        let hidden = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let attempts: [(&str, c_long); 14] = unsafe {
            [
                ("open a file", libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path, libc::O_RDONLY)),
                ("look at a file", libc::syscall(libc::SYS_faccessat, libc::AT_FDCWD, path, 0)),
                ("delete a file", libc::syscall(libc::SYS_unlinkat, libc::AT_FDCWD, c"/tmp/nothing-here".as_ptr(), 0)),
                ("connect", libc::syscall(libc::SYS_socket, libc::AF_INET, libc::SOCK_STREAM, 0)),
                ("reach a local service", libc::syscall(libc::SYS_socket, libc::AF_UNIX, libc::SOCK_STREAM, 0)),
                ("start a program", libc::syscall(libc::SYS_execve, path, nothing, nothing)),
                ("start a process", libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0)),
                ("signal its parent", libc::syscall(libc::SYS_kill, libc::getppid(), 0)),
                ("signal another process", libc::syscall(libc::SYS_tgkill, libc::getppid(), libc::getppid(), 0)),
                ("debug a process", libc::syscall(libc::SYS_ptrace, 16, 1, 0, 0)),
                ("read another process", libc::syscall(libc::SYS_process_vm_readv, 1, 0, 0, 0, 0, 0)),
                ("make code", libc::syscall(libc::SYS_mmap, 0, page, executable, hidden, -1, 0)),
                ("control the terminal", libc::syscall(libc::SYS_ioctl, 2, libc::TIOCSTI, path)),
                ("make namespaces", libc::syscall(libc::SYS_unshare, libc::CLONE_NEWUSER)),
            ]
        };
        let escaped = attempts.iter().position(|(_, result)| *result != -1);

        escaped.map_or(0, |index| index as i32 + 1)
    }

    fn attack_as_graphics(is_hardware: bool) -> i32 {
        if !enter_namespaces() {
            return 101;
        }

        let inner = unsafe { libc::fork() };
        if inner == 0 {
            let code = attack_from_inside(is_hardware);
            unsafe { libc::_exit(code) };
        }

        wait_for(inner)
    }

    fn attack_from_inside(is_hardware: bool) -> i32 {
        if hide_files(&card_files()).is_err() || confine_graphics(true, is_hardware).is_err() {
            return 102;
        }

        let nothing: *const u8 = ptr::null();
        let home = CString::new(std::env::var("HOME").unwrap_or_default()).unwrap_or_default();
        let writing = libc::O_WRONLY | libc::O_CREAT;
        let open = |path: &CStr, how: i32| unsafe { libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path.as_ptr(), how, 0o600) };
        let attempts: [c_long; 14] = unsafe {
            [
                open(&home, libc::O_RDONLY),
                open(c"/etc/passwd", libc::O_RDONLY),
                open(c"/run", libc::O_RDONLY),
                open(c"/proc/1/root/home", libc::O_RDONLY),
                open(c"/usr/bin/tarn-was-here", writing),
                open(c"/tmp/tarn-was-here", writing),
                open(c"/dev/mem", libc::O_RDONLY),
                libc::syscall(libc::SYS_socket, libc::AF_INET, libc::SOCK_STREAM, 0),
                libc::syscall(libc::SYS_socket, libc::AF_UNIX, libc::SOCK_STREAM, 0),
                libc::syscall(libc::SYS_execve, c"/usr/bin/true".as_ptr(), nothing, nothing),
                libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0),
                libc::syscall(libc::SYS_ioctl, 2, libc::TIOCSTI, c"x".as_ptr()),
                libc::syscall(libc::SYS_unshare, libc::CLONE_NEWUSER),
                libc::syscall(libc::SYS_ptrace, 16, 1, 0, 0),
            ]
        };

        attempts.iter().position(|result| *result != -1).map_or(0, |index| index as i32 + 1)
    }

    fn outcome(run: impl FnOnce() -> i32) -> i32 {
        let child = unsafe { libc::fork() };
        if child == 0 {
            let code = run();
            unsafe { libc::_exit(code) };
        }

        wait_for(child)
    }

    fn wait_for(child: i32) -> i32 {
        let mut status = 0;
        unsafe { libc::waitpid(child, &mut status, 0) };

        match libc::WIFEXITED(status) {
            true => libc::WEXITSTATUS(status),
            false => -libc::WTERMSIG(status),
        }
    }

    #[test]
    fn the_graphics_process_cannot_break_out() {
        for is_hardware in [true, false] {
            let result = outcome(|| attack_as_graphics(is_hardware));
            assert_eq!(result, 0, "attempt {result} worked");
        }
    }

    #[test]
    fn a_locked_process_cannot_break_out() {
        let result = outcome(|| match lock_down() {
            Ok(()) => break_out(),
            Err(_) => 100,
        });
        assert_eq!(result, 0, "attempt {result} worked");
    }

    fn map_code(file: &OwnedFd, access: i32, kind: i32, offset: u64) -> Option<*mut libc::c_void> {
        let page = 4096usize;
        let place = unsafe { libc::mmap(ptr::null_mut(), page, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
        let start = unsafe { libc::mmap(place, page, access, kind, file.as_raw_fd(), offset as libc::off_t) };

        Some(start).filter(|start| *start != libc::MAP_FAILED)
    }

    fn run_code_as_page() -> i32 {
        let answer = [0xb8, 42, 0, 0, 0, 0xc3];
        let (Ok(code), Ok(data)) = (code_file(&answer), shared_memory(4096)) else {
            return 100;
        };

        if !is_sealed(&code) || is_sealed(&data) || shared_memory(CODE_START as usize + 4096).is_ok() || lock_down_as(Role::Page).is_err() {
            return 101;
        }

        let run = libc::PROT_READ | libc::PROT_EXEC;
        let change = run | libc::PROT_WRITE;
        let (fixed, shared) = (libc::MAP_PRIVATE | libc::MAP_FIXED, libc::MAP_SHARED | libc::MAP_FIXED);
        let is_open = [
            map_code(&code, change, fixed, CODE_START).is_some(),
            map_code(&code, run, shared, CODE_START).is_some(),
            map_code(&code, run, fixed | libc::MAP_ANONYMOUS, CODE_START).is_some(),
            map_code(&data, run, fixed, 0).is_some(),
            map_code(&code, run, fixed, CODE_START * 2).is_some(),
            map_code(&code, libc::PROT_EXEC, fixed, CODE_START).is_some(),
        ];
        if let Some(at) = is_open.iter().position(|is_open| *is_open) {
            return at as i32 + 1;
        }

        let Some(start) = map_code(&code, run, fixed, CODE_START) else {
            return 102;
        };

        let made: extern "C" fn() -> i32 = unsafe { std::mem::transmute(start) };
        if made() != 42 {
            return 103;
        }

        let page = 4096usize;
        let plain = unsafe { libc::mmap(ptr::null_mut(), page, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
        let changed = unsafe { [libc::mprotect(plain, page, run), libc::mprotect(start, page, change)] };

        10 * changed.iter().filter(|result| **result == 0).count() as i32
    }

    #[test]
    fn pages_run_only_code_from_the_compiler() {
        let result = outcome(run_code_as_page);
        assert_eq!(result, 0, "attempt {result} worked");
    }

    #[test]
    fn the_compiler_cannot_break_out() {
        let result = outcome(|| match lock_down_as(Role::Compiler) {
            Ok(()) => break_out(),
            Err(_) => 100,
        });
        assert_eq!(result, 0, "attempt {result} worked");
    }

    #[test]
    fn a_locked_process_can_still_work() {
        let result = outcome(|| {
            lock_down().unwrap();
            let thread = std::thread::spawn(|| vec![1u8; 3 << 20].len());
            let is_refused = is_refused(unsafe { libc::syscall(libc::SYS_openat, 0, c"/".as_ptr(), 0) } as c_long);

            (thread.join().unwrap() != 3 << 20 || !is_refused) as i32
        });
        assert_eq!(result, 0);
    }

    #[test]
    fn page_processes_see_no_files_and_no_network() {
        fn look(wire: Wire) {
            let visible = std::fs::read_dir("/").map_or(0, |entries| entries.count());
            let _ = wire.send(&visible, &[]);
        }

        let (ours, theirs) = Wire::pair().unwrap();
        let child = unsafe { libc::fork() };
        if child == 0 {
            let entered = enter_namespaces();
            let inner = unsafe { libc::fork() };
            if inner == 0 {
                let hidden = hide_files(&[]).is_ok();
                let links = std::fs::read_to_string("/proc/net/dev").is_err();
                if entered && hidden && links {
                    look(theirs);
                }

                unsafe { libc::_exit(0) };
            }

            unsafe { libc::_exit(0) };
        }

        drop(theirs);
        assert_eq!(ours.receive::<usize>().unwrap().message, 0);
    }

    #[test]
    fn only_the_compiler_can_fill_a_growing_file() {
        let (file, ground) = growing_code_file(8192).unwrap();
        assert!(is_sealed(&file) && has_fixed_size(&file));
        assert!(Shared::map_at(&file, CODE_START, 8192).is_err());
        let text = [7u8; 4];
        let written = unsafe { libc::pwrite(file.as_raw_fd(), text.as_ptr().cast(), 4, CODE_START as libc::off_t) };
        assert_eq!(written, -1);

        unsafe { ground.bytes().write(9) };
        let mut byte = [0u8];
        std::fs::File::from(file).read_exact_at(&mut byte, CODE_START).unwrap();
        assert_eq!(byte, [9]);
    }
}
