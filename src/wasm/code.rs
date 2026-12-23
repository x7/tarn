use std::cell::Cell;
use std::sync::Arc;

use rquickjs::convert::List;
use rquickjs::{Class, Ctx, IntoJs, Object, TypedArray, Value};
use wasmparser::{self, CompositeInnerType, ExternalKind, Parser, Payload, SubType, Validator, WasmFeatures};
use wasmtime::{ArrayType, ExternType, FuncType, HeapType, Module, Mutability, StorageType, ValType};

use super::items::type_named;
use crate::compiler::Handed;
use crate::natives::{Bytes, define, view};
use crate::{broker, compiler, workers};

const NAMES: [&str; 17] = [
    "i32", "i64", "f32", "f64", "v128", "externref", "funcref", "anyref", "eqref", "i31ref", "structref", "arrayref", "exnref", "nullref",
    "nullfuncref", "nullexternref", "nullexnref",
];
const DEBUG_LIMIT: usize = 256 * 1024;

pub struct Exported {
    pub name: String,
    pub kind: u32,
    pub index: u32,
}

pub struct Blueprint {
    pub module: Module,
    pub exports: Vec<Exported>,
    sections: Vec<(String, Vec<u8>)>,
    has_objects: bool,
}

#[derive(Clone)]
pub struct Compiled(pub Arc<Blueprint>);

#[derive(Clone, Default)]
pub struct Draft(Arc<Survey>);

pub struct Delivery(pub Cell<Option<Handed>>);

macro_rules! inert {
    ($kind:ty, $name:literal) => {
        unsafe impl<'js> rquickjs::JsLifetime<'js> for $kind {
            type Changed<'to> = $kind;
        }

        impl<'js> rquickjs::class::Trace<'js> for $kind {
            fn trace<'a>(&self, _tracer: rquickjs::class::Tracer<'a, 'js>) {}
        }

        impl<'js> rquickjs::class::JsClass<'js> for $kind {
            const NAME: &'static str = $name;
            type Mutable = rquickjs::class::Readable;

            fn constructor(_ctx: &rquickjs::Ctx<'js>) -> rquickjs::Result<Option<rquickjs::function::Constructor<'js>>> {
                Ok(None)
            }
        }
    };
}

pub(crate) use inert;

inert!(Compiled, "WebAssemblyCode");
inert!(Draft, "WebAssemblyDraft");
inert!(Delivery, "WebAssemblyDelivery");

#[derive(Default)]
struct Survey {
    exports: Vec<(String, u32, u32)>,
    sections: Vec<(String, Vec<u8>)>,
    has_objects: bool,
}

impl Survey {
    fn of(bytes: &[u8]) -> Survey {
        let mut survey = Survey::default();
        let mut payloads = Parser::new(0).parse_all(bytes).map_while(Result::ok);
        while let Some(payload) = payloads.next().filter(|payload| survey.read(payload).is_ok()) {
            drop(payload);
        }

        survey
    }

    fn read(&mut self, payload: &Payload) -> wasmparser::Result<()> {
        match payload {
            Payload::TypeSection(types) => {
                let is_object = |ty: &SubType| matches!(ty.composite_type.inner, CompositeInnerType::Array(_) | CompositeInnerType::Struct(_));
                self.has_objects = types.clone().into_iter().map_while(Result::ok).any(|group| group.types().any(is_object));

                Ok(())
            }
            Payload::ExportSection(exports) => exports.clone().into_iter().try_for_each(|export| {
                let export = export?;
                self.exports.push((export.name.to_string(), kind_of(export.kind), export.index));

                Ok(())
            }),
            Payload::CustomSection(section) => {
                let is_debug = section.name() == "name" || section.name().starts_with(".debug_");
                if !is_debug || section.data().len() < DEBUG_LIMIT {
                    self.sections.push((section.name().to_string(), section.data().to_vec()));
                }

                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn kind_of(kind: ExternalKind) -> u32 {
    match kind {
        ExternalKind::Table => 1,
        ExternalKind::Memory => 2,
        ExternalKind::Global => 3,
        ExternalKind::Tag => 4,
        _ => 0,
    }
}

fn import_kind(ty: &ExternType) -> u32 {
    match ty {
        ExternType::Func(_) => 0,
        ExternType::Table(_) => 1,
        ExternType::Memory(_) => 2,
        ExternType::Global(_) => 3,
        ExternType::Tag(_) => 4,
    }
}

pub fn features() -> WasmFeatures {
    WasmFeatures::default()
        | WasmFeatures::GC
        | WasmFeatures::FUNCTION_REFERENCES
        | WasmFeatures::EXCEPTIONS
        | WasmFeatures::LEGACY_EXCEPTIONS
        | WasmFeatures::THREADS
        | WasmFeatures::MEMORY64
        | WasmFeatures::MULTI_MEMORY
        | WasmFeatures::RELAXED_SIMD
}

fn finish(survey: &Survey, code: Handed) -> Result<Compiled, String> {
    let module = compiler::load(code)?;
    let exports = survey.exports.iter().map(|(name, kind, index)| Exported { name: name.clone(), kind: *kind, index: *index }).collect();

    Ok(Compiled(Arc::new(Blueprint { module, exports, sections: survey.sections.clone(), has_objects: survey.has_objects })))
}

fn hand_out<'js>(ctx: Ctx<'js>, code: Result<Compiled, String>) -> rquickjs::Result<Value<'js>> {
    match code {
        Ok(code) => Class::instance(ctx, code).map(Class::into_value),
        Err(text) => text.into_js(&ctx),
    }
}

fn compile<'js>(ctx: Ctx<'js>, bytes: TypedArray<'js, u8>) -> rquickjs::Result<Value<'js>> {
    let bytes = view(&bytes);
    let survey = Survey::of(bytes);
    let made = match broker::is_connected() || workers::is_worker() {
        true => workers::compile_now(bytes.to_vec()),
        false => compiler::compile(bytes).map(|(file, size)| Handed { file, size, board: None }),
    };

    hand_out(ctx, made.and_then(|code| finish(&survey, code)))
}

fn compile_later<'js>(ctx: Ctx<'js>, id: u32, bytes: TypedArray<'js, u8>) -> rquickjs::Result<Option<Class<'js, Draft>>> {
    if !broker::is_connected() && !workers::is_worker() {
        return Ok(None);
    }

    let bytes = view(&bytes);
    let draft = Draft(Arc::new(Survey::of(bytes)));
    workers::compile_later(id, bytes.to_vec());

    Class::instance(ctx, draft).map(Some)
}

fn receive<'js>(ctx: Ctx<'js>, draft: Class<'js, Draft>, delivery: Class<'js, Delivery>) -> rquickjs::Result<Value<'js>> {
    let code = delivery.borrow().0.take().ok_or("the code got lost".to_string());

    hand_out(ctx, code.and_then(|code| finish(&draft.borrow().0, code)))
}

fn describe(ty: &ExternType) -> (String, bool) {
    match ty {
        ExternType::Global(ty) => (type_name(ty.content()), ty.mutability() == Mutability::Var),
        ExternType::Memory(ty) => (String::new(), ty.is_shared()),
        ExternType::Func(ty) => (function_name(ty), false),
        _ => Default::default(),
    }
}

fn is_units(ty: &ArrayType) -> bool {
    ty.mutability() == Mutability::Var && matches!(ty.element_type(), StorageType::I16)
}

pub fn type_name(ty: &ValType) -> String {
    let named = NAMES.iter().find(|name| type_named(name).is_some_and(|known| ValType::eq(&known, ty)));

    match ty.as_ref().map(|ty| ty.heap_type()) {
        _ if named.is_some() => named.map(|name| name.to_string()).unwrap_or_default(),
        Some(HeapType::ConcreteArray(array)) if is_units(array) => "(ref null (array (mut i16)))".to_string(),
        _ => ty.to_string(),
    }
}

fn function_name(ty: &FuncType) -> String {
    let names = |types: &mut dyn Iterator<Item = ValType>| types.map(|ty| type_name(&ty)).collect::<Vec<_>>().join(",");

    format!("{}>{}", names(&mut ty.params()), names(&mut ty.results()))
}

fn shape<'js>(ctx: Ctx<'js>, code: Class<'js, Compiled>) -> rquickjs::Result<Value<'js>> {
    let plan = code.borrow().0.clone();
    let imports = plan.module.imports().map(|import| {
        let ty = import.ty();
        let (name, is_mutable) = describe(&ty);

        List((import.module().to_string(), import.name().to_string(), import_kind(&ty), name, is_mutable))
    });
    let imports: Vec<_> = imports.collect();
    let exports: Vec<_> = plan.exports.iter().map(|export| List((export.name.clone(), export.kind))).collect();

    List((imports, exports, plan.has_objects)).into_js(&ctx)
}

fn sections(code: Class<Compiled>, name: String) -> Vec<Bytes> {
    let plan = code.borrow().0.clone();
    let found = plan.sections.iter().filter(|(known, _)| *known == name);

    found.map(|(_, bytes)| Bytes(bytes.clone())).collect()
}

fn is_valid(bytes: TypedArray<u8>) -> bool {
    Validator::new_with_features(features()).validate_all(view(&bytes)).is_ok()
}


pub fn define_code(native: &Object) {
    define(native, "wasmCompile", compile);
    define(native, "wasmCompileLater", compile_later);
    define(native, "wasmReceive", receive);
    define(native, "wasmValidate", is_valid);
    define(native, "wasmShape", shape);
    define(native, "wasmSections", sections);
}
