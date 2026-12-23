const wasmKinds = ['function', 'table', 'memory', 'global', 'tag'];
const wasmInside = Symbol('inside');
const wasmPages = 65536;
const wasmTableMost = 10000000;
let lastRoom = null;
let objectRoom = null;
let isLinking = false;

function errorKind(name) {
    const Kind = { [name]: function(message, options) {
        const words = message === undefined ? [] : [String(message), options];

        return Reflect.construct(Error, words, new.target || Kind);
    } }[name];
    Object.setPrototypeOf(Kind, Error);
    Object.defineProperty(Kind, 'prototype', { value: Object.create(Error.prototype), writable: false });
    for(const [key, value] of Object.entries({ constructor: Kind, name, message: '' })) {
        keep(Kind.prototype, key, value);
    }

    Object.defineProperty(Kind, 'length', { value: 1, configurable: true });

    return Kind;
}

const wasmErrors = { CompileError: errorKind('CompileError'), LinkError: errorKind('LinkError'), RuntimeError: errorKind('RuntimeError'), SuspendError: errorKind('SuspendError') };
const raiseWasm = (kind, text) => new (wasmErrors[kind] || { TypeError, RangeError }[kind])(text);
function listWasm(values) {
    const list = [];
    for(const value of values) {
        list.push(value);
    }

    return list;
}

const wasmInsides = new WeakMap();

function showObject(held, room, tag) {
    if(tag === undefined || tag === null) {
        return rememberObject(Object.freeze(Object.create(null)), room, held);
    }

    return new WasmException(wasmInside, { held, room, at: tag });
}

function rememberObject(object, room, held) {
    wasmInsides.set(object, held);
    native.wasmShowFace(room, held, object);

    return object;
}

const openObject = (object) => wasmInsides.get(object);

function newRoom() {
    const room = native.wasmRoom(raiseWasm, listWasm, showObject, openObject);
    room.items = { memory: [], table: [], global: [], tag: [] };
    lastRoom = new WeakRef(room);

    return room;
}

const wasmRoom = () => lastRoom?.deref() || newRoom();

function tagOf(item, kind) {
    const tag = item !== null && typeof item === 'object' && Object.hasOwn(item, '__wasm') ? item.__wasm : null;
    if(tag?.kind !== kind) {
        throw new TypeError('Receiver is not a WebAssembly.' + kind[0].toUpperCase() + kind.slice(1));
    }

    return tag;
}

const isWasm = (item, kind) => item !== null && typeof item === 'object' && Object.hasOwn(item, '__wasm') && item.__wasm.kind === kind;

function settleItem(item, kind, room, at) {
    keep(item, '__wasm', { kind, room, at });
    room.items[kind][at] = item;
}

function wholeNumber(value, name, most = 0xffffffff) {
    const number = Math.trunc(Number(value));
    if(!(number >= 0 && number <= most)) {
        throw new TypeError(name + ' has to be a number between 0 and ' + most);
    }

    return number;
}

function longNumber(value, name) {
    const number = BigInt.asIntN(256, value);
    if(number < 0n || number >= 2n ** 64n) {
        throw new TypeError(name + ' has to be between 0 and 2 ** 64');
    }

    return Number(number);
}

const addressNumber = (isLong, value, name) => isLong ? longNumber(value, name) : wholeNumber(value, name);

function isLongAddress(descriptor, name) {
    const address = descriptor.address === undefined ? 'i32' : String(descriptor.address);
    if(!['i32', 'i64'].includes(address)) {
        throw new TypeError(name + ": Property 'address' must be 'i32' or 'i64'");
    }

    return address === 'i64';
}

function wasmLimits(descriptor, name, most) {
    if(descriptor === null || typeof descriptor !== 'object' && typeof descriptor !== 'function') {
        throw new TypeError(name + ': Argument 0 must be a descriptor');
    }

    const isLong = isLongAddress(descriptor, name);
    const read = (key, limit) => {
        const value = descriptor[key];
        const label = name + ": Property '" + key + "'";
        if(value === undefined) {
            return null;
        }

        return isLong ? longNumber(value, label) : wholeNumber(value, label, limit);
    };
    const initial = read('initial', most);
    const limit = read('maximum');
    const minimum = read('minimum', most);
    if((initial === null) === (minimum === null)) {
        throw new TypeError(name + ": either 'initial' or 'minimum' is required");
    }

    const least = initial ?? minimum;
    if(limit !== null && limit < least) {
        throw new RangeError(name + ": Property 'maximum' is below 'initial'");
    }

    return [least, limit, isLong];
}

function wasmSource(source, name) {
    if(!isA(source, ArrayBuffer) && !ArrayBuffer.isView(source)) {
        throw new TypeError(name + ': Argument 0 must be a buffer source or a WebAssembly.Module');
    }

    return bytesOf(source);
}

function builtCode(code, name) {
    if(typeof code === 'string') {
        throw new wasmErrors.CompileError(name + ': ' + code);
    }

    return code;
}

const wasmBuild = (source, name) => builtCode(native.wasmCompile(wasmSource(source, name)), name);
const wasmDrafts = new Map();
let lastDraft = 0;

async function wasmBuildLater(source, name) {
    const id = ++lastDraft;
    const bytes = wasmSource(source, name).slice();
    const draft = native.wasmCompileLater(id, bytes);
    if(!draft) {
        return wasmBuild(bytes, name);
    }

    const delivery = await new Promise((done) => wasmDrafts.set(id, done));

    return builtCode(typeof delivery === 'string' ? delivery : native.wasmReceive(draft, delivery), name);
}

function codeArrived(id, delivery) {
    const done = wasmDrafts.get(id);
    wasmDrafts.delete(id);
    done(delivery);
}

function wasmOptions(options) {
    if(options === undefined || options === null) {
        return {};
    }

    const { builtins, importedStringConstants: strings } = options;

    return { hasTools: builtins !== undefined && [...builtins].map(String).includes('js-string'), strings: strings === undefined || strings === null ? null : String(strings) };
}

const isGiven = ({ hasTools, strings }, from) => Boolean(hasTools) && from === 'wasm:js-string' || strings !== undefined && from === strings;

const unitArray = '(ref null (array (mut i16)))';
const anyText = 'externref';
const someText = '(ref extern)';
const textTools = {
    cast: [[anyText], someText], test: [[anyText], 'i32'], fromCharCode: [['i32'], someText], fromCodePoint: [['i32'], someText],
    charCodeAt: [[anyText, 'i32'], 'i32'], codePointAt: [[anyText, 'i32'], 'i32'], length: [[anyText], 'i32'],
    concat: [[anyText, anyText], someText], substring: [[anyText, 'i32', 'i32'], someText], equals: [[anyText, anyText], 'i32'],
    compare: [[anyText, anyText], 'i32'], fromCharCodeArray: [[unitArray, 'i32', 'i32'], someText],
    intoCharCodeArray: [[anyText, unitArray, 'i32'], 'i32']
};

function fitsTool(name, kind, type) {
    if(!Object.hasOwn(textTools, name)) {
        return true;
    }

    const [params, result] = textTools[name];

    return kind === 0 && type === params.join() + '>' + result;
}

function checkGiven(code, options) {
    if(!options.hasTools && typeof options.strings !== 'string') {
        return;
    }

    const wrong = native.wasmShape(code)[0].filter(([from]) => isGiven(options, from)).find(([from, name, kind, type, isMutable]) => {
        const isText = kind === 3 && !isMutable && [anyText, someText].includes(type);

        return from === options.strings ? !isText : !fitsTool(name, kind, type);
    });
    if(wrong) {
        throw new wasmErrors.CompileError('WebAssembly.Module(): the import "' + wrong[1] + '" has the wrong type');
    }
}

class WasmModule {
    constructor(source, code, options) {
        const isMade = source === wasmInside;
        const settings = isMade ? options || {} : wasmOptions(code);
        const made = isMade ? code : wasmBuild(source, 'WebAssembly.Module()');
        checkGiven(made, settings);
        keep(this, '__wasm', { kind: 'module', code: made, options: settings });
    }

    static exports(module) {
        return native.wasmShape(tagOf(module, 'module').code)[1].map(([name, kind]) => ({ name, kind: wasmKinds[kind] }));
    }

    static imports(module) {
        const { code, options } = tagOf(module, 'module');
        const wanted = native.wasmShape(code)[0].filter(([from]) => !isGiven(options, from));

        return wanted.map(([from, name, kind]) => ({ module: from, name, kind: wasmKinds[kind] }));
    }

    static customSections(module, name) {
        const { code } = tagOf(module, 'module');
        if(name === undefined) {
            throw new TypeError('WebAssembly.Module.customSections(): Argument 1 is required');
        }

        const wanted = String(name);

        return wanted.isWellFormed() ? native.wasmSections(code, wanted) : [];
    }
}

function bufferOf(memory, isResizable) {
    const { room, at } = tagOf(memory, 'memory');
    const buffer = native.wasmBuffer(room, at, isResizable);

    return isA(buffer, SharedBuffer) ? Object.freeze(buffer) : buffer;
}

class WasmMemory {
    constructor(descriptor, room, at) {
        if(descriptor === wasmInside) {
            settleItem(this, 'memory', room, at);
            return;
        }

        const [least, most, isLong] = wasmLimits(descriptor, 'WebAssembly.Memory()', wasmPages);
        const isShared = Boolean(descriptor.shared);
        if(isShared && most === null) {
            throw new TypeError("WebAssembly.Memory(): If shared is true, maximum property should be specified.");
        }

        const own = wasmRoom();
        const limit = most === null ? null : Math.min(most, wasmPages);
        settleItem(this, 'memory', own, native.wasmMemory(own, [least, limit, isLong], isShared));
    }

    get buffer() { return bufferOf(this); }

    toFixedLengthBuffer() { return bufferOf(this, false); }

    toResizableBuffer() { return bufferOf(this, true); }

    grow(pages) {
        const { room, at } = tagOf(this, 'memory');
        const isLong = native.wasmMemoryFacts(room, at)[1];
        const before = native.wasmGrow(room, at, addressNumber(isLong, pages, 'WebAssembly.Memory.grow(): Argument 0'));
        if(before < 0) {
            throw new RangeError('WebAssembly.Memory.grow(): Maximum memory size exceeded');
        }

        return isLong ? BigInt(before) : before;
    }
}

class WasmTable {
    constructor(descriptor, value, at) {
        if(descriptor === wasmInside) {
            settleItem(this, 'table', value, at);
            return;
        }

        if(descriptor === null || !['object', 'function'].includes(typeof descriptor)) {
            throw new TypeError('WebAssembly.Table(): Argument 0 must be a table descriptor');
        }

        const kind = String(descriptor.element);
        const [least, most, isLong] = wasmLimits(descriptor, 'WebAssembly.Table()');
        if(kind !== 'anyfunc' && !wasmReferences.includes(kind)) {
            throw new TypeError("WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type");
        }

        if(least > wasmTableMost) {
            throw new RangeError('WebAssembly.Table(): the table is too large');
        }

        const room = wasmRoom();
        const first = arguments.length > 1 && value !== undefined ? value : kind === 'externref' ? undefined : null;
        settleItem(this, 'table', room, native.wasmTable(room, kind, [least, most, isLong], first));
    }

    get length() {
        const { room, at } = tagOf(this, 'table');

        const [length, , isLong] = native.wasmTableFacts(room, at);

        return isLong ? BigInt(length) : length;
    }

    get(index) {
        const { room, at } = tagOf(this, 'table');

        return native.wasmTableGet(room, at, tableNumber(room, at, index, 'get'));
    }

    set(index, ...values) {
        const { room, at } = tagOf(this, 'table');
        const place = tableNumber(room, at, index, 'set');
        native.wasmTableSet(room, at, place, values.length ? values[0] : emptyEntry(room, at));
    }

    grow(count, ...values) {
        const { room, at } = tagOf(this, 'table');
        const more = tableNumber(room, at, count, 'grow');
        const before = native.wasmTableGrow(room, at, more, values.length ? values[0] : emptyEntry(room, at));
        if(before < 0) {
            throw new RangeError('WebAssembly.Table.grow(): failed to grow table by ' + more);
        }

        return typeof count === 'bigint' ? BigInt(before) : before;
    }
}

const tableNumber = (room, at, value, action) => addressNumber(native.wasmTableFacts(room, at)[2], value, 'WebAssembly.Table.' + action + '(): Argument 0');
const wasmReferences = [
    'funcref', 'externref', 'anyref', 'eqref', 'i31ref', 'structref', 'arrayref', 'exnref', 'nullref', 'nullfuncref', 'nullexternref', 'nullexnref'
];
const emptyEntry = (room, at) => native.wasmTableFacts(room, at)[1] ? undefined : null;
const globalStarts = {
    i32: 0, i64: 0n, f32: 0, f64: 0, v128: undefined, ...Object.fromEntries(wasmReferences.map((name) => [name, null])), externref: undefined
};

class WasmGlobal {
    constructor(descriptor, value, at) {
        if(descriptor === wasmInside) {
            settleItem(this, 'global', value, at);
            return;
        }

        if(descriptor === null || typeof descriptor !== 'object' && typeof descriptor !== 'function') {
            throw new TypeError('WebAssembly.Global(): Argument 0 must be a global descriptor');
        }

        const isMutable = Boolean(descriptor.mutable);
        const wanted = String(descriptor.value);
        const kind = wanted === 'anyfunc' ? 'funcref' : wanted;
        if(!Object.hasOwn(globalStarts, kind) || kind === 'v128') {
            throw new TypeError("WebAssembly.Global(): Descriptor property 'value' must be a WebAssembly type");
        }

        const room = wasmRoom();
        const isEmpty = value === undefined && (kind !== 'externref' || arguments.length < 2);
        settleItem(this, 'global', room, native.wasmGlobal(room, kind, isMutable, isEmpty ? globalStarts[kind] : value));
    }

    get value() {
        const { room, at } = tagOf(this, 'global');

        return native.wasmGlobalGet(room, at);
    }

    set value(value) {
        const { room, at } = tagOf(this, 'global');
        native.wasmGlobalSet(room, at, value);
    }

    valueOf() {
        const { room, at } = tagOf(this, 'global');

        return native.wasmGlobalGet(room, at);
    }
}

class WasmTag {
    constructor(descriptor, room, at) {
        if(descriptor === wasmInside) {
            room && settleItem(this, 'tag', room, at);
            return;
        }

        if(descriptor === null || typeof descriptor !== 'object' && typeof descriptor !== 'function') {
            throw new TypeError('WebAssembly.Tag(): Argument 0 must be a tag type');
        }

        if(descriptor.parameters === undefined) {
            throw new TypeError("WebAssembly.Tag(): Argument 0 must be a tag type with 'parameters'");
        }

        const names = listWasm(descriptor.parameters).map(String).map((name) => name === 'anyfunc' ? 'funcref' : name);
        if(names.some((name) => !Object.hasOwn(globalStarts, name))) {
            throw new TypeError('WebAssembly.Tag(): a parameter must be a WebAssembly type');
        }

        const own = wasmRoom();
        settleItem(this, 'tag', own, native.wasmTag(own, names));
    }
}

const scriptTag = new WasmTag(wasmInside);
keep(scriptTag, '__wasm', { kind: 'tag', room: null, at: 0 });

function placeScriptTag(room) {
    const at = native.wasmScriptTag(room);
    room.items.tag[at] = scriptTag;

    return at;
}

class WasmException {
    constructor(tag, payload, options) {
        if(tag === wasmInside) {
            const { held, room, at } = payload;
            keep(this, '__wasm', { kind: 'exception', room, at });
            rememberObject(this, room, held);
            return;
        }

        const { room, at } = tagOf(tag, 'tag');
        if(!room) {
            throw new TypeError('WebAssembly.Exception(): Argument 0 cannot be WebAssembly.JSTag');
        }

        const values = listWasm(payload);
        if(values.length !== native.wasmTagLength(room, at)) {
            throw new TypeError('WebAssembly.Exception(): Number of exception values does not match signature length');
        }

        const held = native.wasmException(room, at, values);
        keep(this, '__wasm', { kind: 'exception', room, at });
        rememberObject(this, room, held);
        if(options?.traceStack) {
            keep(this, 'stack', new Error().stack);
        }
    }

    is(tag) {
        const { room, at } = tagOf(this, 'exception');
        const other = tagOf(tag, 'tag');

        return other.room === room && other.at === at;
    }

    getArg(tag, index) {
        const { room, at } = tagOf(this, 'exception');
        tagOf(tag, 'tag');
        if(arguments.length < 2) {
            throw new TypeError('WebAssembly.Exception.getArg(): Argument 1 is required');
        }

        const place = wholeNumber(index, 'WebAssembly.Exception.getArg(): Index');
        if(!this.is(tag)) {
            throw new TypeError('WebAssembly.Exception.getArg(): First argument does not match the exception tag');
        }

        if(place >= native.wasmTagLength(room, at)) {
            throw new RangeError('WebAssembly.Exception.getArg(): Index must be convertible to a valid number');
        }

        return native.wasmExceptionField(room, wasmInsides.get(this), place);
    }
}

class WasmSuspending {
    constructor(run) {
        if(typeof run !== 'function') {
            throw new TypeError('WebAssembly.Suspending(): Argument 0 must be a function');
        }

        keep(this, '__wasm', { kind: 'suspending', run });
    }
}

function followStrand(room, take, resolve, reject) {
    try {
        const [name, answer] = take();
        if(name < 0) {
            resolve(answer);
            return;
        }

        const goOn = (isGood) => (word) => followStrand(room, () => native.wasmWake(room, name, isGood, word), resolve, reject);
        Promise.resolve(answer).then(goOn(true), goOn(false));
    } catch(error) {
        reject(error);
    }
}

function promising(routine) {
    if(typeof routine !== 'function' || !native.wasmIsRoutine(routine)) {
        throw new TypeError('WebAssembly.promising(): Argument 0 must be a WebAssembly exported function');
    }

    const room = native.wasmRoutineRoom(routine);
    const { [routine.name]: run } = {
        [routine.name](...args) {
            return new Promise((resolve, reject) => followStrand(room, () => native.wasmLaunch(room, routine, args), resolve, reject));
        }
    };

    return Object.defineProperty(run, 'length', { value: routine.length, configurable: true });
}

const wasmClasses = { memory: WasmMemory, table: WasmTable, global: WasmGlobal, tag: WasmTag };

function checkGlobal(value, type, isMutable, where) {
    if(isWasm(value, 'global')) {
        return;
    }

    const isBig = type === 'i64' && typeof value === 'bigint';
    const isNumber = ['i32', 'f32', 'f64'].includes(type) && typeof value === 'number';
    const isReference = !['i32', 'i64', 'f32', 'f64', 'v128'].includes(type);
    if(isMutable || !isBig && !isNumber && !isReference) {
        throw new wasmErrors.LinkError(where + ': global import must be a ' + (isMutable ? 'mutable WebAssembly.Global' : type + ' value or a WebAssembly.Global'));
    }
}

function checkImport(value, [, , kind, type, isMutable], where) {
    if(kind === 3) {
        checkGlobal(value, type, isMutable, where);
        return;
    }

    if(kind === 0 && typeof value !== 'function' && !isWasm(value, 'suspending')) {
        throw new wasmErrors.LinkError(where + ': function import requires a callable');
    }

    const name = wasmKinds[kind];
    if(kind !== 0 && !isWasm(value, name)) {
        throw new wasmErrors.LinkError(where + ': ' + name + ' import must be a WebAssembly.' + wasmClasses[name].name);
    }
}

const isSharedMemory = (value) => isWasm(value, 'memory') && native.wasmMemoryFacts(value.__wasm.room, value.__wasm.at)[0];
const isRoomBound = (value, kind) => kind !== 0 && isWasm(value, wasmKinds[kind]) && value !== scriptTag && !isSharedMemory(value);

function roomForObjects() {
    const room = objectRoom?.deref() || newRoom();
    objectRoom = new WeakRef(room);

    return room;
}

function roomFor(values, wanted, hasObjects) {
    const items = values.filter((value, index) => isRoomBound(value, wanted[index][2]));
    isLinking ||= items.length > 0;
    if(items.length) {
        return items[0].__wasm.room;
    }

    const routine = values.find((value, index) => wanted[index][2] === 0 && native.wasmIsRoutine(value));

    if(routine) {
        return native.wasmRoutineRoom(routine);
    }

    if(hasObjects) {
        return roomForObjects();
    }

    return isLinking ? wasmRoom() : newRoom();
}

function placeImport(value, room, [, , kind, type, isMutable], where) {
    if(isWasm(value, 'suspending')) {
        return value.__wasm.run;
    }

    if(kind === 0 || kind === 3 && !isWasm(value, 'global')) {
        return value;
    }

    if(value === scriptTag) {
        return placeScriptTag(room);
    }

    const { room: home, at } = value.__wasm;
    if(home === room) {
        return at;
    }

    if(kind === 3 && !isMutable && native.wasmGlobalFacts(home, at)[0] === type) {
        return native.wasmGlobal(room, type, false, value.value);
    }

    if(kind === 2 && isSharedMemory(value)) {
        const place = native.wasmBorrowMemory(room, native.wasmLendMemory(home, at));
        room.items.memory[place] ||= value;

        return place;
    }

    throw new wasmErrors.LinkError(where + ': the import belongs to an unrelated module');
}

function planLink(module, imports, name) {
    const { code, options } = tagOf(module, 'module');
    const [all, exported, hasObjects] = native.wasmShape(code);
    const wanted = all.filter(([from]) => !isGiven(options, from));
    if(imports !== undefined && (imports === null || !['object', 'function'].includes(typeof imports))) {
        throw new TypeError(name + ': Argument 1 must be an object');
    }

    if(wanted.length && imports === undefined) {
        throw new TypeError(name + ': Imports argument must be present and must be an object');
    }

    const place = ([from], index) => name + ': Import #' + index + ' "' + from + '"';
    const given = wanted.map((entry, index) => {
        const where = place(entry, index);
        const from = imports[entry[0]];
        if(from === null || !['object', 'function'].includes(typeof from)) {
            throw new TypeError(where + ': module is not an object or function');
        }

        const value = from[entry[1]];
        checkImport(value, entry, where + ' "' + entry[1] + '"');

        return value;
    });
    const room = roomFor(given, wanted, hasObjects);
    const placed = given.map((value, index) => placeImport(value, room, wanted[index], place(wanted[index], index)));
    const values = all.map((entry) => isGiven(options, entry[0]) ? givenImport(room, options, entry) : placed.shift());
    const isPlace = given.map((value) => isWasm(value, 'global') || isWasm(value, 'suspending'));
    const places = all.map((entry) => !isGiven(options, entry[0]) && isPlace.shift());

    return { room, code, values, places, exported };
}

const textOf = (value) => {
    if(typeof value !== 'string') {
        throw new wasmErrors.RuntimeError('illegal cast');
    }

    return value;
};

function codeUnit(text, at, read) {
    if(at >>> 0 >= textOf(text).length) {
        throw new wasmErrors.RuntimeError('string offset is out of bounds');
    }

    return read(text, at >>> 0);
}

function codePoint(point) {
    if(point >>> 0 > 0x10ffff) {
        throw new wasmErrors.RuntimeError('invalid code point');
    }

    return String.fromCodePoint(point);
}

const wasmTexts = (room) => ({
    cast: textOf,
    test: (value) => typeof value === 'string' ? 1 : 0,
    fromCharCode: (unit) => String.fromCharCode(unit),
    fromCodePoint: codePoint,
    charCodeAt: (text, at) => codeUnit(text, at, (from, place) => from.charCodeAt(place)),
    codePointAt: (text, at) => codeUnit(text, at, (from, place) => from.codePointAt(place)),
    length: (text) => textOf(text).length,
    concat: (first, second) => textOf(first) + textOf(second),
    substring: (text, from, to) => from >>> 0 > to >>> 0 || from >>> 0 > textOf(text).length ? '' : textOf(text).slice(from >>> 0, to >>> 0),
    equals: (first, second) => (first === null ? first : textOf(first)) === (second === null ? second : textOf(second)) ? 1 : 0,
    compare: (first, second) => textOf(first) < textOf(second) ? -1 : Number(first > second),
    fromCharCodeArray: (array, from, to) => native.wasmReadText(room, wasmInsides.get(array), from >>> 0, to >>> 0),
    intoCharCodeArray: (text, array, at) => native.wasmWriteText(room, wasmInsides.get(array), at >>> 0, unitsOf(textOf(text)))
});
const unitsOf = (text) => Uint16Array.from({ length: text.length }, (_, at) => text.charCodeAt(at));

function givenImport(room, { strings }, [from, name]) {
    if(from === strings) {
        return name;
    }

    room.texts ||= wasmTexts(room);
    if(!Object.hasOwn(room.texts, name)) {
        throw new wasmErrors.LinkError('there is no string function called ' + name);
    }

    return room.texts[name];
}

function launch({ room, code, values, places, exported }) {
    const items = native.wasmStart(room, code, values, places);
    const exports = Object.create(null);
    exported.forEach(([label, kind], index) => {
        const item = items[index];
        const Kind = wasmClasses[wasmKinds[kind]];
        exports[label] = Kind ? room.items[wasmKinds[kind]][item] || new Kind(wasmInside, room, item) : item;
    });

    return Object.freeze(exports);
}

class WasmInstance {
    constructor(module, imports, exports) {
        const made = module === wasmInside ? exports : launch(planLink(module, imports, 'WebAssembly.Instance()'));
        keep(this, '__wasm', { kind: 'instance', exports: made });
    }

    get exports() { return tagOf(this, 'instance').exports; }
}

const startInstance = (plan) => new WasmInstance(wasmInside, null, launch(plan));

async function streamedSource(source, name) {
    const response = await source;
    if(!isA(response, Response)) {
        throw new TypeError(name + ': Argument 0 must be a Response or a Promise resolving to one');
    }

    if(!response.ok) {
        throw new TypeError(name + ': HTTP status code is not ok');
    }

    const kind = (response.headers.get('Content-Type') || '').trim().toLowerCase();
    if(kind !== 'application/wasm') {
        throw new TypeError(name + ": Incorrect response MIME type. Expected 'application/wasm'.");
    }

    return response.arrayBuffer();
}

const wasmFunctions = {
    promising,
    validate(source) { return native.wasmValidate(wasmSource(source, 'WebAssembly.validate()')); },
    async compile(source, options = undefined) {
        const settings = wasmOptions(options);

        return new WasmModule(wasmInside, await wasmBuildLater(source, 'WebAssembly.compile()'), settings);
    },
    async instantiate(source, imports = undefined, options = undefined) {
        const name = 'WebAssembly.instantiate()';
        if(isWasm(source, 'module')) {
            const plan = planLink(source, imports, name);
            await null;

            return startInstance(plan);
        }

        const settings = wasmOptions(options);
        const module = new WasmModule(wasmInside, await wasmBuildLater(source, name), settings);

        return { module, instance: startInstance(planLink(module, imports, name)) };
    },
    async compileStreaming(source, options = undefined) {
        const name = 'WebAssembly.compileStreaming()';
        const settings = wasmOptions(options);

        return new WasmModule(wasmInside, await wasmBuildLater(await streamedSource(source, name), name), settings);
    },
    async instantiateStreaming(source, imports = undefined, options = undefined) {
        const name = 'WebAssembly.instantiateStreaming()';
        const settings = wasmOptions(options);
        const module = new WasmModule(wasmInside, await wasmBuildLater(await streamedSource(source, name), name), settings);

        return { module, instance: startInstance(planLink(module, imports, name)) };
    }
};

const WebAssembly = { ...wasmFunctions };
const wasmNames = {
    ...wasmErrors, Module: WasmModule, Instance: WasmInstance, Memory: WasmMemory, Table: WasmTable, Global: WasmGlobal,
    Tag: WasmTag, Exception: WasmException, Suspending: WasmSuspending
};
Object.entries(wasmNames).forEach(([name, Kind]) => keep(WebAssembly, name, Kind));
const showMembers = (target, hidden) => {
    for(const key of Object.getOwnPropertyNames(target).filter((key) => !hidden.includes(key))) {
        Object.defineProperty(target, key, { enumerable: true });
    }
};
Object.defineProperty(WebAssembly, Symbol.toStringTag, { value: 'WebAssembly', configurable: true });
for(const name of ['Module', 'Instance', 'Memory', 'Table', 'Global', 'Tag', 'Exception', 'Suspending']) {
    const Kind = WebAssembly[name];
    Object.defineProperty(Kind, 'name', { value: name, configurable: true });
    Object.defineProperty(Kind, 'length', { value: name === 'Exception' ? 2 : 1, configurable: true });
    Object.defineProperty(Kind.prototype, Symbol.toStringTag, { value: 'WebAssembly.' + name, configurable: true });
    showMembers(Kind.prototype, ['constructor']);
    showMembers(Kind, ['name', 'length', 'prototype']);
}

Object.defineProperty(WebAssembly, 'JSTag', { value: scriptTag, enumerable: false, configurable: true });

const lendModule = ({ __wasm: { code, options } }) => [native.wasmLend(code), options];

function borrowModule([name, options]) {
    const code = native.wasmBorrow(name);
    if(!code) {
        throw new DOMException('The WebAssembly module could not be cloned.', 'DataCloneError');
    }

    return new WasmModule(wasmInside, code, options);
}

function checkSharing() {
    if(!native.mayShare()) {
        throw new DOMException('Shared memory can only be sent by a cross-origin isolated page.', 'DataCloneError');
    }
}

const lost = (value) => {
    if(value === null || value === undefined) {
        throw new DOMException('The shared memory could not be cloned.', 'DataCloneError');
    }

    return value;
};

function lendMemory({ __wasm: { room, at } }) {
    checkSharing();

    return lost(native.wasmLendMemory(room, at));
}

function borrowMemory(name) {
    const room = wasmRoom();
    const at = lost(native.wasmBorrowMemory(room, name));

    return room.items.memory[at] || new WasmMemory(wasmInside, room, at);
}

function lendBuffer(buffer) {
    checkSharing();

    return [lost(native.lendBuffer(buffer)), buffer.byteLength];
}

const borrowBuffer = ([name, size]) => lost(native.borrowBuffer(name, size));
const lateWaits = new Map();
let lastWait = 0;

function endWait(id, answer) {
    const done = lateWaits.get(id);
    lateWaits.delete(id);
    done?.(answer);
}

function waitLater(array, at, id, patience) {
    if(patience < Infinity) {
        setTimeout(() => {
            if(lateWaits.has(id) && native.waitOver(array, at, array.BYTES_PER_ELEMENT, id)) {
                endWait(id, 'timed-out');
            }
        }, patience);
    }
}

keep(Atomics, 'waitAsync', function waitAsync(array, index, value, timeout) {
    const isLong = array instanceof BigInt64Array;
    if(!isLong && !(array instanceof Int32Array) || !isA(array.buffer, SharedBuffer)) {
        throw new TypeError('Atomics.waitAsync needs an Int32Array or a BigInt64Array on shared memory');
    }

    const at = Math.trunc(Number(index)) || 0;
    if(at < 0 || at >= array.length) {
        throw new RangeError('out-of-bound access');
    }

    const wanted = isLong ? BigInt.asIntN(64, BigInt(value)) : value | 0;
    const limit = timeout === undefined ? Infinity : Number(timeout);
    const patience = Number.isNaN(limit) ? Infinity : Math.max(limit, 0);
    if(patience === 0) {
        return { async: false, value: Atomics.load(array, at) === wanted ? 'timed-out' : 'not-equal' };
    }

    const id = ++lastWait;
    const ending = new Promise((done) => lateWaits.set(id, done));
    if(!native.waitLater(array, at, array.BYTES_PER_ELEMENT, String(wanted), id)) {
        lateWaits.delete(id);

        return { async: false, value: 'not-equal' };
    }

    waitLater(array, at, id, patience);

    return { async: true, value: ending };
});

if(!native.mayShare()) {
    delete globalThis.SharedArrayBuffer;
}
