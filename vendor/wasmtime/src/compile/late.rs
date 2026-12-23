//! Compiles a module in chunks, for the Tarn browser: first an image that has
//! a stub in place of every function, then the functions, a few at a time.

use super::*;
use std::sync::Mutex;
use wasmtime_cranelift::tarn::{OUTSIDE, OpenCall, Stub, take_open_calls};

/// The image of some of a module's functions.
pub struct Chunk {
    /// An ELF file, without information about the module.
    pub image: Vec<u8>,
    /// Where each function starts in the text section.
    pub entries: Vec<u32>,
    /// References to the outline. Their places and targets are in the text sections.
    pub calls: Vec<OpenCall>,
}

/// Takes what gets compiled.
pub trait Collector: Sync {
    /// The module without its functions. The stubs are at the start of the text section, in
    /// order, and still empty. `starts` has the first function of every chunk, and the end.
    fn open(&self, image: Vec<u8>, starts: Vec<u32>);

    /// Which chunk to compile next. Several threads ask.
    fn next(&self) -> Option<usize>;

    /// A chunk is done, or can't be compiled.
    fn add(&self, index: usize, chunk: Result<Chunk>);
}

type Bodies<'a> = PrimaryMap<DefinedFuncIndex, FunctionBodyData<'a>>;

fn plan(functions: &Bodies<'_>, chunk_size: usize) -> Vec<u32> {
    let mut starts = vec![0];
    let mut size = 0;
    for (index, function) in functions.iter() {
        if size >= chunk_size {
            starts.push(index.as_u32());
            size = 0;
        }

        size += function.body.as_bytes().len();
    }

    starts.push(u32::try_from(functions.len()).unwrap());

    starts
}

fn compile_outline(engine: &Engine, wasm: &[u8]) -> Result<(Vec<u8>, CompiledFunctionsTable, Vec<CompiledItem>)> {
    let (types, mut translation, functions) = translate_module(engine, wasm)?;
    translation.module.needs_gc_heap = true;

    let defined = functions.keys().collect::<Vec<_>>();
    let mut inputs = CompileInputs { inputs: vec![], skip_functions: true };
    let module = StaticModuleIndex::from_u32(0);
    inputs.collect_inputs_in_translations(&types, None, [(module, &translation, functions)]);
    let mut unlinked = inputs.compile(engine, &types)?;
    let stubs = defined.into_iter().map(|index| CompileOutput {
        key: FuncKey::DefinedWasmFunction(module, index),
        symbol: String::new(),
        function: CompiledFunctionBody { code: Box::new(Stub([0xcc; Stub::SIZE])), needs_gc_heap: false },
        start_srcloc: FilePos::default(),
        translation: None,
        func_body: None,
    });
    unlinked.outputs = stubs.chain(unlinked.outputs).collect();
    let PreLinkOutput { compiled_funcs, indices, .. } = unlinked.pre_link();

    let (image, info) = finish_module(engine, types, translation, &compiled_funcs, indices, None, wasm, &())?;
    let (_, index, _) = info.unwrap();
    let real = compiled_funcs.into_iter().filter(|(_, _, code)| !code.is::<Stub>()).collect();

    Ok((image, index, real))
}

fn compile_chunk<'a>(
    engine: &Engine,
    outline: &CompiledFunctionsTable,
    types: &'a ModuleTypesBuilder,
    translation: &'a ModuleTranslation<'a>,
    functions: Vec<(DefinedFuncIndex, FunctionBodyData<'a>)>,
) -> Result<(Chunk, Vec<CompiledItem>)> {
    let compiler = engine.try_compiler()?;
    let module = StaticModuleIndex::from_u32(0);
    let count = functions.len();
    let mut inputs = CompileInputs::default();
    for (index, body) in functions {
        inputs.push_function(types, None, module, translation, index, body);
    }

    let PreLinkOutput { compiled_funcs, indices, .. } = inputs.compile(engine, types)?.pre_link();
    let mut object = compiler.object(ObjectKind::Module)?;
    engine.append_bti(&mut object);
    take_open_calls();
    let places = compiler.append_code(&mut object, &compiled_funcs, &|_, callee| {
        let known = indices.indices.get(&callee).copied();

        known.unwrap_or_else(|| {
            let place = outline.func_loc(callee);

            OUTSIDE + place.unwrap_or_else(|| panic!("no index for callee {callee:?}")).start as usize
        })
    })?;

    let image = Vec::<u8>::finish_object(wasmtime_environ::ObjectBuilder::new(object, engine.tunables()), &())?;
    let entries = places[..count].iter().map(|(_, place)| place.start).collect();

    Ok((Chunk { image, entries, calls: take_open_calls() }, compiled_funcs))
}

fn link_whole(engine: &Engine, wasm: &[u8], mut compiled_funcs: Vec<CompiledItem>) -> Result<Vec<u8>> {
    compiled_funcs.sort_unstable_by_key(|(_, key, _)| *key);
    compiled_funcs.dedup_by_key(|(_, key, _)| *key);

    let indices = compiled_funcs.iter().enumerate().map(|(index, (_, key, _))| (*key, index)).collect();
    let indices = FunctionIndices { start_srclocs: HashMap::new(), indices };
    let (types, mut translation, _) = translate_module(engine, wasm)?;
    translation.module.needs_gc_heap = true;

    finish_module(engine, types, translation, &compiled_funcs, indices, None, wasm, &()).map(|(image, _)| image)
}

/// Compiles a module that was already validated. `engine` compiles the outline on all
/// threads, and `serial`, which must not be parallel, the chunks on this many threads.
/// Returns an ordinary image of the whole module, if every chunk could be compiled.
pub fn compile_late(
    engine: &Engine,
    serial: &Engine,
    wasm: &[u8],
    chunk_size: usize,
    threads: usize,
    collector: &dyn Collector,
) -> Result<Option<Vec<u8>>> {
    let (types, translation, functions) = translate_module(serial, wasm)?;
    let starts = plan(&functions, chunk_size);
    let (image, outline, compiled) = compile_outline(engine, wasm)?;
    collector.open(image, starts.clone());

    let mut functions = functions.into_iter();
    let chunks = starts
        .array_windows()
        .map(|[start, end]| Mutex::new(functions.by_ref().take((end - start) as usize).collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let compiled = Mutex::new((compiled, 0));
    let work = || {
        while let Some(index) = collector.next() {
            let functions = mem::take(&mut *chunks[index].lock().unwrap());
            let made = compile_chunk(serial, &outline, &types, &translation, functions);
            let chunk = made.map(|(chunk, items)| {
                let mut compiled = compiled.lock().unwrap();
                compiled.0.extend(items);
                compiled.1 += 1;

                chunk
            });
            collector.add(index, chunk);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });

    let (compiled, count) = compiled.into_inner().unwrap();

    match count == chunks.len() {
        true => link_whole(engine, wasm, compiled).map(Some),
        false => Ok(None),
    }
}
