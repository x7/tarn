//! Hooks added for the Tarn browser: waiting on shared memory and its growth
//! go through the embedder, items have an address that tells them apart, and
//! owned references can be loosened so that they only live as long as needed.

use crate::{AsContext, AsContextMut, Extern, GcRef, OwnedRooted, Trap, WaitResult};
use crate::prelude::*;
use core::time::Duration;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

mod late;

#[cfg(feature = "cranelift")]
pub use crate::compile::{Chunk, Collector, compile_late};
pub use late::{LateCode, load_late};
#[cfg(feature = "cranelift")]
pub use wasmtime_cranelift::tarn::{OpenCall, Stub};

/// Decides what happens when code waits on, wakes or grows shared memory.
pub trait Parking: Send + Sync {
    /// Blocks until `notify` is called for the address, as long as `holds` is true at first.
    fn wait(&self, address: usize, holds: &dyn Fn() -> bool, timeout: Option<Duration>) -> Result<WaitResult, Trap>;

    /// Wakes up to `count` waiters and returns how many there were.
    fn notify(&self, address: usize, count: u32) -> u32;

    /// Whether shared memory may take this many more bytes, which are then counted.
    fn reserve(&self, bytes: usize) -> bool;

    /// Gives bytes back that were reserved.
    fn release(&self, bytes: usize);
}

static PARKING: OnceLock<&'static dyn Parking> = OnceLock::new();

/// Sets the hooks for the whole process, once.
pub fn set_parking(parking: &'static dyn Parking) {
    let _ = PARKING.set(parking);
}

pub(crate) fn parking() -> Option<&'static dyn Parking> {
    PARKING.get().copied()
}

pub(crate) fn reserve(bytes: usize) -> bool {
    parking().is_none_or(|parking| parking.reserve(bytes))
}

pub(crate) fn release(bytes: usize) {
    if let Some(parking) = parking() {
        parking.release(bytes);
    }
}

/// Decides whether something outside the store still needs a loosened reference.
pub trait Keeper {
    /// Asked before a collection. A reference that isn't held only survives if the store itself reaches it.
    fn holds(&self, name: u32) -> bool;

    /// The reference didn't survive.
    fn lose(&self, name: u32);
}

pub(crate) struct KeeperBox(pub(crate) Box<dyn Keeper>);

unsafe impl Send for KeeperBox {}
unsafe impl Sync for KeeperBox {}

impl core::fmt::Debug for KeeperBox {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        out.write_str("KeeperBox")
    }
}

/// Sets who is asked about loosened references.
///
/// # Safety
///
/// The store must stay on the thread that the keeper belongs to.
pub unsafe fn set_keeper(mut store: impl AsContextMut, keeper: Box<dyn Keeper>) {
    store.as_context_mut().0.gc_roots_mut().set_keeper(KeeperBox(keeper));
}

/// From now on the reference only counts as a root while the keeper holds its name.
pub fn loosen<T: GcRef>(mut store: impl AsContextMut, reference: &OwnedRooted<T>, name: u32) {
    reference.loosen(store.as_context_mut().0, name);
}

static COLLECTIONS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_collection() {
    COLLECTIONS.fetch_add(1, Ordering::Relaxed);
}

/// How often any store was collected. References hash differently after a collection.
pub fn collections() -> u64 {
    COLLECTIONS.load(Ordering::Relaxed)
}

static GROWTHS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn count_growth() {
    GROWTHS.fetch_add(1, Ordering::SeqCst);
}

/// How often any memory grew. As long as this stays the same, so does every memory's size.
#[inline]
pub fn growths() -> u64 {
    GROWTHS.load(Ordering::Relaxed)
}

/// The same item always has the same address, however it was reached.
pub fn address(item: &Extern, store: impl AsContext) -> (usize, usize) {
    let store = store.as_context().0;

    match item {
        Extern::Func(func) => {
            let entry = unsafe { func.vm_func_ref(store).as_ref() };

            (entry.vmctx.as_non_null().as_ptr().addr(), entry.array_call.as_non_null().as_ptr().addr())
        }
        Extern::Global(global) => (global.address(store), 0),
        Extern::Table(table) => (table.address(store), 0),
        Extern::Memory(memory) => (memory.address(store), 0),
        Extern::SharedMemory(memory) => (memory.data().as_ptr().addr(), 1),
        Extern::Tag(tag) => (tag.address(store), 0),
    }
}

#[cfg(feature = "async")]
pub use crate::fiber::StrandState;

/// Runs a function on its own stack, from where it may call `pause_strand`.
///
/// # Safety
///
/// The function has to stay on this thread, and what it borrows has to live until it is
/// done or `cancel_strands` was called.
#[cfg(feature = "async")]
pub unsafe fn start_strand<T: 'static>(mut store: impl AsContextMut<Data = T>, run: impl FnOnce() + 'static) -> Result<StrandState> {
    crate::fiber::start_strand(&mut store.as_context_mut(), run)
}

/// Goes back to whoever started or resumed the strand. An error means that it has to end now.
///
/// # Safety
///
/// Only host functions called by the innermost strand may do this.
#[cfg(feature = "async")]
pub unsafe fn pause_strand(mut store: impl AsContextMut) -> Result<()> {
    crate::fiber::pause_strand(store.as_context_mut().0)
}

/// Goes on with a paused strand.
///
/// # Safety
///
/// As for `start_strand`.
#[cfg(feature = "async")]
pub unsafe fn resume_strand(mut store: impl AsContextMut, name: usize) -> Result<StrandState> {
    crate::fiber::resume_strand(store.as_context_mut().0, name)
}

/// Ends every paused strand: its `pause_strand` returns an error.
#[cfg(feature = "async")]
pub fn cancel_strands(mut store: impl AsContextMut) {
    crate::fiber::cancel_strands(store.as_context_mut().0);
}
