use std::sync::atomic::{AtomicUsize, Ordering};

const DEPTH: usize = 64;
const ROOM: usize = 256;

static BUFFER: [[AtomicUsize; DEPTH]; ROOM] = [const { [const { AtomicUsize::new(0) }; DEPTH] }; ROOM];
static COUNT: AtomicUsize = AtomicUsize::new(0);
static TOP: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" {
    static __ehdr_start: u8;
}

fn hex(value: usize, out: &mut [u8], at: &mut usize) {
    for shift in (0..8).rev() {
        out[*at] = b"0123456789abcdef"[value >> (shift * 4) & 15];
        *at += 1;
    }

    out[*at] = b' ';
    *at += 1;
}

fn dump() {
    let mut line = [0u8; DEPTH * 9 + 8];
    let base = &raw const __ehdr_start as usize;
    for row in &BUFFER {
        line[..2].copy_from_slice(b"@ ");
        let mut at = 2;
        for cell in row.iter().map(|cell| cell.swap(0, Ordering::Relaxed)).take_while(|cell| *cell > 0) {
            hex(cell.saturating_sub(base).min(u32::MAX as usize), &mut line, &mut at);
        }

        line[at] = b'\n';
        unsafe { libc::write(2, line.as_ptr().cast(), at + 1) };
    }
}

extern "C" fn tick(_: i32, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let registers = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
    let (place, mut frame) = (registers[libc::REG_RIP as usize] as usize, registers[libc::REG_RBP as usize] as usize);
    let stack = registers[libc::REG_RSP as usize] as usize;
    let top = TOP.load(Ordering::Relaxed);
    if stack > top || top - stack > 16 << 20 {
        return;
    }

    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let row = &BUFFER[count % ROOM];
    row[0].store(place, Ordering::Relaxed);
    for cell in &row[1..] {
        if frame < stack || frame + 16 > top || frame % 8 != 0 {
            break;
        }

        let (next, back) = unsafe { (*(frame as *const usize), *((frame + 8) as *const usize)) };
        cell.store(back, Ordering::Relaxed);
        if next <= frame {
            break;
        }

        frame = next;
    }

    if count % ROOM == ROOM - 1 {
        dump();
    }
}

pub fn start() {
    if std::env::var_os("TARN_PROFILE").is_none() {
        return;
    }

    let here = 0u8;
    TOP.store(&raw const here as usize + 4096, Ordering::Relaxed);
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = tick as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigaction(libc::SIGPROF, &action, std::ptr::null_mut());
        let step = libc::timeval { tv_sec: 0, tv_usec: 2000 };
        let timer = libc::itimerval { it_interval: step, it_value: step };
        libc::syscall(libc::SYS_setitimer, libc::ITIMER_PROF, &timer, std::ptr::null_mut::<libc::itimerval>());
    }
}

fn script_stack(raw: *mut rquickjs::qjs::JSContext) -> String {
    use rquickjs::qjs;

    unsafe {
        let global = qjs::JS_GetGlobalObject(raw);
        let maker = qjs::JS_GetPropertyStr(raw, global, c"Error".as_ptr());
        let error = qjs::JS_CallConstructor(raw, maker, 0, std::ptr::null_mut());
        qjs::JS_FreeValue(raw, maker);
        qjs::JS_FreeValue(raw, global);
        let stack = qjs::JS_GetPropertyStr(raw, error, c"stack".as_ptr());
        let text = qjs::JS_ToCString(raw, stack);
        let lines = match text.is_null() {
            true => String::new(),
            false => std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned(),
        };
        qjs::JS_FreeCString(raw, text);
        qjs::JS_FreeValue(raw, stack);
        qjs::JS_FreeValue(raw, error);

        lines
    }
}

pub fn watch_scripts(runtime: &rquickjs::Runtime, context: &rquickjs::Context, deadline: std::rc::Rc<std::cell::Cell<std::time::Instant>>) {
    if std::env::var("TARN_PROFILE").as_deref() != Ok("js") {
        return;
    }

    let raw = context.with(|ctx| ctx.as_raw().as_ptr());
    let mut last = std::time::Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let now = std::time::Instant::now();
        if now.duration_since(last).as_millis() >= 4 {
            let frames: Vec<_> = script_stack(raw).lines().take(8).map(|line| line.trim().to_string()).collect();
            eprintln!("J {}", frames.join(" | "));
            last = std::time::Instant::now();
        }

        now > deadline.get()
    })));
}
