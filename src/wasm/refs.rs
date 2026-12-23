use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::hash::{DefaultHasher, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use rquickjs::class::{Trace, Tracer};
use rquickjs::{Class, Ctx, Object, TypedArray, Value, qjs};
use wasmtime::tarn::{Keeper, collections, loosen, set_keeper};
use wasmtime::{
    AnyRef, ArrayRef, Error, ExnRef, ExnRefPre, ExnType, ExternRef, FuncType, HeapType, I31, MaybeRooted, OwnedRooted, RefType, Rooted, Tag, TagType, Trap, Val, ValType,
};

use super::code::inert;
use super::{Room, Shared, Thrown};
use crate::compiler::engine;
use crate::natives::define;

const FEWEST_REFS: usize = 4096;

unsafe extern "C" {
    fn JS_IsUncatchableError(value: qjs::JSValue) -> bool;
    fn JS_CountReferences(value: qjs::JSValue) -> c_int;
}

thread_local! {
    static LAST: Cell<u32> = const { Cell::new(0) };
}

struct Token {
    slot: u32,
    gone: Arc<Mutex<Vec<u32>>>,
}

impl Drop for Token {
    fn drop(&mut self) {
        self.gone.lock().unwrap_or_else(|gone| gone.into_inner()).push(self.slot);
    }
}

#[derive(Clone)]
enum Thing {
    Any(OwnedRooted<AnyRef>),
    Exception(OwnedRooted<ExnRef>),
}

pub struct Held {
    id: u32,
    room: usize,
    gone: Rc<RefCell<Vec<u32>>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.gone.borrow_mut().push(self.id);
    }
}

inert!(Held, "WebAssemblyObject");

#[derive(Default)]
struct Hosted<'js> {
    values: Vec<Option<Value<'js>>>,
    free: Vec<u32>,
    crowd: usize,
}

struct Faces(*const c_void);

impl Faces {
    fn room(&self) -> &Room<'static> {
        unsafe { &*self.0.cast() }
    }
}

impl Keeper for Faces {
    fn holds(&self, name: u32) -> bool {
        let Ok(faces) = self.room().refs.faces.try_borrow() else {
            return true;
        };

        faces.get(&name).is_none_or(|face| unsafe { JS_CountReferences(face.as_raw()) } > 1)
    }

    fn lose(&self, name: u32) {
        let face = self.room().refs.faces.try_borrow_mut().ok().and_then(|mut faces| faces.remove(&name));
        drop(face);
    }
}

#[derive(Default)]
struct Shown {
    things: HashMap<u32, Thing>,
    ids: HashMap<u64, Vec<u32>>,
    age: u64,
}

#[derive(Default)]
pub struct Refs<'js> {
    hosted: RefCell<Hosted<'js>>,
    gone: Arc<Mutex<Vec<u32>>>,
    shown: RefCell<Shown>,
    faces: RefCell<HashMap<u32, Value<'js>>>,
    hidden: Rc<RefCell<Vec<u32>>>,
    tag: OnceCell<Tag>,
}

impl<'js> Refs<'js> {
    pub fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.hosted.try_borrow().iter().for_each(|hosted| hosted.values.iter().for_each(|value| value.trace(tracer)));
        self.faces.try_borrow().iter().for_each(|faces| faces.values().for_each(|face| face.trace(tracer)));
    }
}

pub fn is_exception(ty: &HeapType) -> bool {
    matches!(ty, HeapType::Exn | HeapType::NoExn)
}

fn small(value: &Value) -> Option<I31> {
    let number = value.as_number()?;
    let whole = number as i32;
    let is_whole = whole as f64 == number && !(number == 0.0 && number.is_sign_negative());

    I31::new_i32(whole).filter(|_| is_whole)
}

impl<'js> Room<'js> {
    fn host_ref(&self, value: &Value<'js>) -> Result<Rooted<ExternRef>, Error> {
        let slot = {
            let mut hosted = self.refs.hosted.borrow_mut();
            let slot = hosted.free.pop().unwrap_or_else(|| {
                hosted.values.push(None);

                hosted.values.len() as u32 - 1
            });
            hosted.values[slot as usize] = Some(value.clone());

            slot
        };

        ExternRef::new(self.shop.store(), Token { slot, gone: self.refs.gone.clone() })
    }

    fn opened(&self, value: &Value<'js>) -> Option<Thing> {
        if !value.is_object() || self.refs.shown.borrow().things.is_empty() {
            return None;
        }

        let held: Option<Class<Held>> = self.tools.open.call((value.clone(),)).ok()?;
        let held = held?;
        let held = held.borrow();
        if held.room != std::ptr::from_ref(self) as usize {
            return None;
        }

        self.refs.shown.borrow().things.get(&held.id).cloned()
    }

    fn any_ref(&self, value: &Value<'js>) -> Result<Rooted<AnyRef>, Error> {
        if let Some(number) = small(value) {
            return Ok(AnyRef::from_i31(self.shop.store(), number));
        }

        if let Some(Thing::Any(object)) = self.opened(value) {
            return Ok(object.to_rooted(self.shop.store()));
        }

        let host = self.host_ref(value)?;

        AnyRef::convert_extern(self.shop.store(), host)
    }

    fn extern_ref(&self, value: &Value<'js>) -> Result<Rooted<ExternRef>, Error> {
        if small(value).is_none() && !matches!(self.opened(value), Some(Thing::Any(_))) {
            return self.host_ref(value);
        }

        let any = self.any_ref(value)?;

        ExternRef::convert_any(self.shop.store(), any)
    }

    pub fn ref_into_wasm(&self, ctx: &Ctx<'js>, ty: &RefType, value: &Value<'js>) -> rquickjs::Result<Val> {
        let refuse = || self.throw(ctx, "TypeError", "type incompatibility when transforming from/to JS");
        if value.is_null() && ty.is_nullable() {
            return Ok(Val::null_ref(ty.heap_type()));
        }

        if value.is_null() || is_exception(ty.heap_type()) {
            return refuse();
        }

        let made = match ty.heap_type() {
            HeapType::Extern => return self.extern_ref(value).map(|made| Val::ExternRef(Some(made.into()))).or_else(|error| self.fail(ctx, error)),
            HeapType::Func | HeapType::ConcreteFunc(_) => match self.known_function(value) {
                Some(func) => Val::FuncRef(Some(func)),
                None => return refuse(),
            },
            HeapType::NoFunc | HeapType::NoExtern | HeapType::None => return refuse(),
            _ => match self.any_ref(value) {
                Ok(made) => Val::AnyRef(Some(made.into())),
                Err(error) => return self.fail(ctx, error),
            },
        };

        match made.matches_ty(self.shop.store(), &ValType::Ref(ty.clone())) {
            Ok(true) => Ok(made),
            _ => refuse(),
        }
    }

    pub fn extern_value(&self, ctx: &Ctx<'js>, reference: &MaybeRooted<ExternRef>) -> rquickjs::Result<Value<'js>> {
        let reference = reference.to_rooted(self.shop.store()).or_else(|error| self.fail(ctx, error))?;
        let slot = reference.data(self.shop.store()).ok().flatten().and_then(|data| data.downcast_ref::<Token>()).map(|token| token.slot);
        if let Some(slot) = slot {
            return self.refs.hosted.borrow().values[slot as usize].clone().ok_or(rquickjs::Error::Unknown);
        }

        match AnyRef::convert_extern(self.shop.store(), reference) {
            Ok(any) => self.object_value(ctx, any),
            Err(error) => self.fail(ctx, error),
        }
    }

    pub fn any_value(&self, ctx: &Ctx<'js>, reference: &MaybeRooted<AnyRef>) -> rquickjs::Result<Value<'js>> {
        let reference = reference.to_rooted(self.shop.store()).or_else(|error| self.fail(ctx, error))?;
        let is_own = reference.is_eqref(self.shop.store()).unwrap_or(false);
        if is_own {
            return self.object_value(ctx, reference);
        }

        match ExternRef::convert_any(self.shop.store(), reference) {
            Ok(host) => self.extern_value(ctx, &host.into()),
            Err(error) => self.fail(ctx, error),
        }
    }

    fn object_value(&self, ctx: &Ctx<'js>, reference: Rooted<AnyRef>) -> rquickjs::Result<Value<'js>> {
        if let Ok(Some(number)) = reference.as_i31(self.shop.store()) {
            return Ok(Value::new_int(ctx.clone(), number.get_i32()));
        }

        let owned = reference.to_owned_rooted(self.shop.store());

        self.show(ctx, owned.map(Thing::Any).or_else(|error| self.fail(ctx, error))?)
    }

    fn hash(&self, thing: &Thing) -> u64 {
        let mut hasher = DefaultHasher::new();
        let _ = match thing {
            Thing::Any(object) => object.ref_hash(self.shop.store(), &mut hasher),
            Thing::Exception(object) => object.ref_hash(self.shop.store(), &mut hasher),
        };

        hasher.finish()
    }

    fn is_same(&self, one: &Thing, other: &Thing) -> bool {
        match (one, other) {
            (Thing::Any(one), Thing::Any(other)) => OwnedRooted::ref_eq(self.shop.store(), one, other).unwrap_or(false),
            (Thing::Exception(one), Thing::Exception(other)) => OwnedRooted::ref_eq(self.shop.store(), one, other).unwrap_or(false),
            _ => false,
        }
    }

    fn tidy_shown(&self) {
        let hidden = std::mem::take(&mut *self.refs.hidden.borrow_mut());
        let mut shown = self.refs.shown.borrow_mut();
        let has_moved = shown.age != collections();
        if hidden.is_empty() && !has_moved {
            return;
        }

        for id in &hidden {
            let Some(thing) = shown.things.remove(id) else {
                continue;
            };

            if !has_moved && let Some(row) = shown.ids.get_mut(&self.hash(&thing)) {
                row.retain(|other| other != id);
            }
        }

        if !has_moved {
            shown.ids.retain(|_, row| !row.is_empty());
            return;
        }

        shown.age = collections();
        shown.ids = HashMap::new();
        let places: Vec<_> = shown.things.iter().map(|(id, thing)| (self.hash(thing), *id)).collect();
        places.into_iter().for_each(|(hash, id)| shown.ids.entry(hash).or_default().push(id));
    }

    fn known_id(&self, thing: &Thing) -> Option<u32> {
        let shown = self.refs.shown.borrow();
        let row = shown.ids.get(&self.hash(thing))?;

        row.iter().copied().find(|id| shown.things.get(id).is_some_and(|other| self.is_same(thing, other)))
    }

    fn show(&self, ctx: &Ctx<'js>, thing: Thing) -> rquickjs::Result<Value<'js>> {
        self.tidy_shown();
        let known = self.known_id(&thing).and_then(|id| self.refs.faces.borrow().get(&id).cloned());
        if let Some(known) = known {
            return Ok(known);
        }

        let tag = match &thing {
            Thing::Any(_) => None,
            Thing::Exception(object) => self.tag_place(&object.to_rooted(self.shop.store())),
        };
        let held = self.hold(ctx, thing)?;

        self.tools.wrap.call((held, self.my_value(ctx), tag))
    }

    fn hold(&self, ctx: &Ctx<'js>, thing: Thing) -> rquickjs::Result<Class<'js, Held>> {
        let id = LAST.get() + 1;
        LAST.set(id);
        let hash = self.hash(&thing);
        match &thing {
            Thing::Any(object) => loosen(self.shop.store(), object, id),
            Thing::Exception(object) => loosen(self.shop.store(), object, id),
        }

        let mut shown = self.refs.shown.borrow_mut();
        shown.things.insert(id, thing);
        shown.ids.entry(hash).or_default().push(id);
        drop(shown);

        Class::instance(ctx.clone(), Held { id, room: std::ptr::from_ref(self) as usize, gone: self.refs.hidden.clone() })
    }

    fn tag_place(&self, exception: &Rooted<ExnRef>) -> Option<usize> {
        let tag = exception.tag(self.shop.store()).ok()?;

        Some(self.hold_tag(tag))
    }

    pub fn keep_faces(&self) {
        unsafe { set_keeper(self.shop.store(), Box::new(Faces(std::ptr::from_ref(self).cast()))) };
    }

    pub fn sweep(&self) {
        if self.is_ending() {
            return;
        }

        let gone = std::mem::take(&mut *self.refs.gone.lock().unwrap_or_else(|gone| gone.into_inner()));
        let mut hosted = self.refs.hosted.borrow_mut();
        let dropped: Vec<_> = gone.iter().map(|slot| hosted.values[*slot as usize].take()).collect();
        hosted.free.extend(gone);
        let count = hosted.values.len() - hosted.free.len() + self.refs.faces.borrow().len();
        let is_crowded = count >= hosted.crowd.max(FEWEST_REFS) && self.shop.is_idle();
        hosted.crowd = match is_crowded {
            true => count * 2,
            false => hosted.crowd,
        };
        drop(hosted);
        drop(dropped);
        if !is_crowded {
            return;
        }

        let _ = self.shop.store().gc(None);
        self.tidy_shown();
        self.sweep();
        let hosted = &mut *self.refs.hosted.borrow_mut();
        hosted.crowd = 2 * (hosted.values.len() - hosted.free.len() + self.refs.faces.borrow().len());
    }

    pub fn script_tag(&self) -> Result<Tag, Error> {
        if let Some(tag) = self.refs.tag.get() {
            return Ok(*tag);
        }

        let ty = TagType::new(FuncType::new(engine(), [ValType::EXTERNREF], []));
        let tag = Tag::new(self.shop.store(), &ty)?;

        Ok(*self.refs.tag.get_or_init(|| tag))
    }

    fn make_exception(&self, tag: Tag, fields: &[Val]) -> Result<Rooted<ExnRef>, Error> {
        let ty = ExnType::from_tag_type(&tag.ty(self.shop.store()))?;
        let shape = ExnRefPre::new(self.shop.store(), ty);

        ExnRef::new(self.shop.store(), &shape, &tag, fields)
    }

    fn wrapped(&self, value: &Value<'js>) -> Result<Rooted<ExnRef>, Error> {
        let payload = match value.is_null() {
            true => None,
            false => Some(self.extern_ref(value)?.into()),
        };

        self.make_exception(self.script_tag()?, &[Val::ExternRef(payload)])
    }

    pub fn pass_on(&self, ctx: &Ctx<'js>) -> Error {
        let value = ctx.catch();
        if unsafe { JS_IsUncatchableError(value.as_raw()) } {
            let _ = ctx.throw(value);
            return Thrown.into();
        }

        let exception = match self.opened(&value) {
            Some(Thing::Exception(exception)) => Ok(exception.to_rooted(self.shop.store())),
            _ => self.wrapped(&value),
        };
        let thrown = exception.and_then(|exception| self.shop.store().throw::<()>(exception));

        thrown.err().unwrap_or_else(|| Trap::Interrupt.into())
    }

    pub fn throw_caught<T>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<T> {
        let Some(exception) = self.shop.store().take_pending_exception() else {
            return self.throw(ctx, "RuntimeError", "wasm exception");
        };

        let tag = exception.tag(self.shop.store()).ok();
        let is_script = tag.zip(self.refs.tag.get()).is_some_and(|(tag, own)| Tag::eq(&tag, own, self.shop.store()));
        let value = match is_script {
            true => {
                let field = exception.field(self.shop.store(), 0).or_else(|error| self.fail(ctx, error))?;

                self.from_wasm(ctx, &field)?
            }
            false => {
                let owned = exception.to_owned_rooted(self.shop.store()).or_else(|error| self.fail(ctx, error))?;

                self.show(ctx, Thing::Exception(owned))?
            }
        };

        Err(ctx.throw(value))
    }
}

fn new_exception<'js>(ctx: Ctx<'js>, shared: Shared<'js>, tag: usize, values: Vec<Value<'js>>) -> rquickjs::Result<Class<'js, Held>> {
    let room = shared.borrow();
    let _scope = room.scope();
    let tag = room.tag(tag)?;
    let params: Vec<ValType> = tag.ty(room.shop.store()).ty().params().collect();
    let fields: Vec<Val> = params.iter().zip(&values).map(|(ty, value)| room.into_wasm(&ctx, ty, value)).collect::<rquickjs::Result<_>>()?;
    let made = room.make_exception(tag, &fields).and_then(|made| made.to_owned_rooted(room.shop.store()));
    room.tidy_shown();

    room.hold(&ctx, Thing::Exception(made.or_else(|error| room.fail(&ctx, error))?))
}

fn show_face<'js>(shared: Shared<'js>, held: Class<'js, Held>, face: Value<'js>) {
    shared.borrow().refs.faces.borrow_mut().insert(held.borrow().id, face);
}

fn exception_field<'js>(ctx: Ctx<'js>, shared: Shared<'js>, held: Class<'js, Held>, at: usize) -> rquickjs::Result<Value<'js>> {
    let room = shared.borrow();
    let _scope = room.scope();
    let thing = room.refs.shown.borrow().things.get(&held.borrow().id).cloned();
    let Some(Thing::Exception(exception)) = thing else {
        return Err(rquickjs::Error::Unknown);
    };

    let field = exception.to_rooted(room.shop.store()).field(room.shop.store(), at);

    room.from_wasm(&ctx, &field.or_else(|error| room.fail(&ctx, error))?)
}

fn text_array(room: &Room, held: Option<Class<Held>>) -> Option<Rooted<ArrayRef>> {
    let thing = room.refs.shown.borrow().things.get(&held?.borrow().id).cloned();
    let Some(Thing::Any(object)) = thing else {
        return None;
    };

    object.to_rooted(room.shop.store()).as_array(room.shop.store()).ok()??.to_rooted(room.shop.store()).ok()
}

fn read_text<'js>(ctx: Ctx<'js>, shared: Shared<'js>, held: Option<Class<'js, Held>>, from: u32, to: u32) -> rquickjs::Result<Value<'js>> {
    let room = shared.borrow();
    let _scope = room.scope();
    let Some(array) = text_array(&room, held) else {
        return room.throw(&ctx, "RuntimeError", "dereferencing a null pointer");
    };

    if from > to || array.len(room.shop.store()).map_or(true, |length| to > length) {
        return room.throw(&ctx, "RuntimeError", "array element access out of bounds");
    }

    let unit = |at: u32| array.get(room.shop.store(), at).ok().and_then(|value| value.i32()).unwrap_or(0) as u16;
    let units: Vec<u16> = (from..to).map(unit).collect();
    let made = unsafe { qjs::JS_NewStringUTF16(ctx.as_raw().as_ptr(), units.as_ptr(), units.len() as _) };

    Ok(unsafe { Value::from_raw(ctx, made) })
}

fn write_text<'js>(ctx: Ctx<'js>, shared: Shared<'js>, held: Option<Class<'js, Held>>, at: u32, units: TypedArray<'js, u16>) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let _scope = room.scope();
    let Some(array) = text_array(&room, held) else {
        return room.throw(&ctx, "RuntimeError", "dereferencing a null pointer");
    };

    let units = unsafe { units.as_slice() };
    if array.len(room.shop.store()).map_or(true, |length| at as usize + units.len() > length as usize) {
        return room.throw(&ctx, "RuntimeError", "array element access out of bounds");
    }

    for (step, unit) in units.iter().enumerate() {
        let _ = array.set(room.shop.store(), at + step as u32, Val::I32(*unit as i32));
    }

    Ok(units.len())
}

fn tag_length(shared: Shared, at: usize) -> rquickjs::Result<usize> {
    let room = shared.borrow();

    Ok(room.tag(at)?.ty(room.shop.store()).ty().params().len())
}

pub fn define_refs(native: &Object) {
    define(native, "wasmException", new_exception);
    define(native, "wasmShowFace", show_face);
    define(native, "wasmExceptionField", exception_field);
    define(native, "wasmTagLength", tag_length);
    define(native, "wasmReadText", read_text);
    define(native, "wasmWriteText", write_text);
}
