//! Modules whose functions arrive in chunks, see `compile_late`.

use crate::code_memory::CodeMemory;
use crate::prelude::*;
use crate::runtime::vm::MmapVec;
use crate::{Engine, Module};
use alloc::sync::Arc;
use core::any::Any;
use core::ops::Range;
use core::ptr::NonNull;
use std::sync::OnceLock;

/// The functions of a module that have arrived so far.
pub struct LateCode {
    chunks: Vec<OnceLock<Arc<CodeMemory>>>,
    range: Range<usize>,
    /// The memory that all of this is in, which is dropped last.
    _memory: Arc<dyn Any + Send + Sync>,
}

impl LateCode {
    /// Whether the code at this address belongs to the module.
    pub(crate) fn code_at(&self, address: usize) -> Option<(Arc<CodeMemory>, usize)> {
        if !self.range.contains(&address) {
            return None;
        }

        crate::module::lookup_code(address)
    }

    /// Adds a chunk and returns where its text section starts.
    ///
    /// # Safety
    ///
    /// The image has to come from `compile_late` for this module, has to be in the module's
    /// memory, and must never change.
    pub unsafe fn add(&self, engine: &Engine, index: usize, image: NonNull<[u8]>) -> Result<usize> {
        let mut code = CodeMemory::new(engine, unsafe { MmapVec::from_raw(image)? })?;
        code.publish()?;
        let code = Arc::new(code);
        let range = code.raw_addr_range();
        ensure!(self.chunks[index].set(code.clone()).is_ok(), "this chunk is there already");
        crate::module::register_code(&code, range.clone())?;

        Ok(range.start)
    }
}

impl Drop for LateCode {
    fn drop(&mut self) {
        for code in self.chunks.iter().filter_map(OnceLock::get) {
            crate::module::unregister_code(code.raw_addr_range());
        }
    }
}

/// Loads the outline of a module whose functions get added later.
///
/// # Safety
///
/// As for `Module::deserialize_raw`. The stubs have to be filled in, `range` has to cover the
/// chunks, and `memory` has to keep all of it in place.
pub unsafe fn load_late(
    engine: &Engine,
    image: NonNull<[u8]>,
    range: Range<usize>,
    chunks: usize,
    memory: Arc<dyn Any + Send + Sync>,
) -> Result<(Module, Arc<LateCode>)> {
    let module = unsafe { Module::deserialize_raw(engine, image)? };
    let chunks = (0..chunks).map(|_| OnceLock::new()).collect();
    let late = Arc::new(LateCode { chunks, range, _memory: memory });
    module.engine_code().set_late(late.clone());

    Ok((module, late))
}
