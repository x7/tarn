const askers = new Map();
let lastAsk = 0;
const ask = (hear) => {
    askers.set(++lastAsk, hear);

    return lastAsk;
};
const dataError = (name) => new DOMException({
    ConstraintError: 'A record with this key already exists.',
    QuotaExceededError: 'There is no more room for this site.',
    VersionError: 'The database already has a higher version.',
    ReadOnlyError: 'This transaction can only read.',
    SecurityError: 'Databases are not available here.',
    AbortError: 'The transaction was stopped.'
}[name] || 'The database refused this.', name);
const DATA_END = new Uint8Array([0xff]);
const joined = (key, end) => {
    const out = new Uint8Array(key.byteLength + (end ? 1 : 0));
    out.set(new Uint8Array(key));
    if(end) {
        out[key.byteLength] = 0xff;
    }

    return out;
};

function plainKey(value, seen = []) {
    const refuse = () => { throw new DOMException('This value is not a valid key.', 'DataError'); };
    if(typeof value === 'string' || typeof value === 'number' && !Number.isNaN(value)) {
        return value;
    }

    if(isA(value, Date)) {
        return Number.isNaN(value.getTime()) ? refuse() : { __time: value.getTime() };
    }

    if(isA(value, ArrayBuffer) || ArrayBuffer.isView(value)) {
        return bytesOf(value);
    }

    if(!Array.isArray(value) || seen.includes(value)) {
        return refuse();
    }

    return Array.from(value, (item) => plainKey(item, [...seen, value]));
}

const packKey = (value) => new Uint8Array(native.packKey(plainKey(value)));

function unpackKey(bytes) {
    const restore = (value) => {
        if(Array.isArray(value)) {
            return value.map(restore);
        }

        return value !== null && typeof value === 'object' && '__time' in value ? new Date(value.__time) : value;
    };

    return restore(native.unpackKey(new Uint8Array(bytes)));
}

function compareBytes(one, other) {
    const length = Math.min(one.length, other.length);
    for(let at = 0; at < length; at++) {
        if(one[at] !== other[at]) {
            return one[at] < other[at] ? -1 : 1;
        }
    }

    return Math.sign(one.length - other.length);
}

class IDBKeyRange {
    constructor(lower, upper, lowerOpen, upperOpen) {
        keep(this, '__from', lower === undefined ? new Uint8Array() : joined(packKey(lower), lowerOpen));
        keep(this, '__to', upper === undefined ? DATA_END : joined(packKey(upper), !upperOpen));
        Object.assign(this, { lower, upper, lowerOpen: !!lowerOpen, upperOpen: !!upperOpen });
        const isBackwards = lower !== undefined && upper !== undefined && compareBytes(packKey(lower), packKey(upper));
        if(isBackwards > 0 || isBackwards === 0 && lower !== undefined && upper !== undefined && (lowerOpen || upperOpen)) {
            throw new DOMException('The lower key is greater than the upper key.', 'DataError');
        }
    }

    includes(key) {
        const packed = packKey(key);

        return compareBytes(packed, this.__from) >= 0 && compareBytes(packed, this.__to) < 0;
    }

    static only(key) { return new IDBKeyRange(key, key, false, false); }
    static lowerBound(key, isOpen) { return new IDBKeyRange(key, undefined, isOpen, true); }
    static upperBound(key, isOpen) { return new IDBKeyRange(undefined, key, true, isOpen); }
    static bound(lower, upper, lowerOpen, upperOpen) { return new IDBKeyRange(lower, upper, lowerOpen, upperOpen); }
}

function rangeOf(query, isNeeded) {
    if(query instanceof IDBKeyRange) {
        return query;
    }

    if(query === undefined || query === null) {
        if(isNeeded) {
            throw new DOMException('A key or a range is needed.', 'DataError');
        }

        return new IDBKeyRange(undefined, undefined, true, true);
    }

    return IDBKeyRange.only(query);
}

function followPath(value, path) {
    if(Array.isArray(path)) {
        const found = path.map((part) => followPath(value, part));

        return found.includes(undefined) ? undefined : found;
    }

    return path === '' ? value : path.split('.').reduce((item, part) => {
        if(typeof item === 'string' && part === 'length' || item !== null && typeof item === 'object') {
            return isA(item, Blob) || Object.hasOwn(item, part) || part === 'length' ? item[part] : undefined;
        }

        return undefined;
    }, value);
}

function setPath(value, path, key) {
    const parts = path.split('.');
    const last = parts.pop();
    let target = value;
    for(const part of parts) {
        target[part] ??= {};
        target = target[part];
    }

    target[last] = key;

    return value;
}

function checkPath(path) {
    const isGood = (part) => part === '' || part.split('.').every((name) => /^[\p{L}\p{Nl}$_][\p{L}\p{Nl}\p{Mn}\p{Mc}\p{Nd}\p{Pc}$_\u200c\u200d]*$/u.test(name));
    const clean = Array.isArray(path) ? path.map(String) : path === null || path === undefined ? null : String(path);
    if(clean !== null && !(Array.isArray(clean) ? clean.length && clean.every(isGood) : isGood(clean))) {
        throw new DOMException('The key path is not valid.', 'SyntaxError');
    }

    return clean;
}

function linksFor(sheet, value) {
    const links = [];
    for(const index of Object.values(sheet.indexes)) {
        const found = attempt(() => followPath(value, index.keyPath));
        const list = index.multiEntry && Array.isArray(found) ? found : [found];
        const seen = new Set();
        for(const item of list) {
            let key = null;
            try {
                key = packKey(item);
            } catch(error) {
                continue;
            }

            const name = key.join();
            if(!seen.has(name)) {
                links.push([index.id, key, index.unique]);
            }

            seen.add(name);
        }
    }

    return links;
}

class IDBRequest extends EventTarget {
    constructor(source = null, transaction = null) {
        super();
        Object.assign(this, { source, transaction });
        keep(this, '__state', { result: undefined, error: null, isDone: false });
    }

    get readyState() { return this.__state.isDone ? 'done' : 'pending'; }

    get result() { return this.__read('result'); }
    get error() { return this.__read('error'); }

    __read(name) {
        if(!this.__state.isDone) {
            throw new DOMException('The request has not finished yet.', 'InvalidStateError');
        }

        return this.__state[name];
    }

    __settle(result, error = null) { Object.assign(this.__state, { result, error, isDone: true }); }
}

class IDBOpenDBRequest extends IDBRequest {}
handlerProperties(IDBRequest.prototype, ['success', 'error']);
handlerProperties(IDBOpenDBRequest.prototype, ['blocked', 'upgradeneeded']);

class IDBVersionChangeEvent extends eventClass(Event, { oldVersion: 0, newVersion: null }) {}

function bubble(targets, event) {
    const path = targets.filter(Boolean);
    for(const target of path) {
        if(event.stopped) {
            break;
        }

        Object.defineProperty(event, 'target', { value: path[0], configurable: true, writable: true });
        const settled = Object.defineProperty(event, 'path', { value: [target], configurable: true, writable: true });
        event.eventPhase = target === path[0] ? 2 : 3;
        deliver(target, settled, false);
        if(!event.bubbles) {
            break;
        }
    }

    return !event.defaultPrevented;
}

const nameList = (names) => Object.assign([...names].sort(), {
    contains(name) { return this.includes(String(name)); },
    item(at) { return this[at] ?? null; }
});

class IDBTransaction extends EventTarget {
    constructor(db, names, mode, id) {
        super();
        Object.assign(this, { db, mode, error: null, durability: 'default' });
        keep(this, '__id', id);
        keep(this, '__names', names);
        keep(this, '__stores', new Map());
        keep(this, '__waiting', 0);
        keep(this, '__state', 'active');
        keep(this, '__before', null);
    }

    get objectStoreNames() { return nameList(this.mode === 'versionchange' ? Object.keys(this.db.__sheet) : this.__names); }

    objectStore(name) {
        if(this.__state === 'done') {
            throw new DOMException('The transaction has finished.', 'InvalidStateError');
        }

        if(!this.objectStoreNames.contains(name)) {
            throw new DOMException("There is no store named '" + name + "'.", 'NotFoundError');
        }

        if(!this.__stores.has(name)) {
            this.__stores.set(name, new IDBObjectStore(this, this.db.__sheet[name]));
        }

        return this.__stores.get(name);
    }

    __need(isWriting) {
        if(this.__state !== 'active') {
            throw new DOMException('The transaction is not active.', 'TransactionInactiveError');
        }

        if(isWriting && this.mode === 'readonly') {
            throw new DOMException('This transaction can only read.', 'ReadOnlyError');
        }
    }

    __run(source, send, read) {
        const request = new IDBRequest(source, this);
        this.__again(request, send, read);

        return request;
    }

    __again(request, send, read) {
        this.__waiting += 1;
        const id = ask((kind, detail) => {
            askers.delete(id);
            this.__waiting -= 1;
            if(this.__state === 'done') {
                return;
            }

            const error = kind === 'failed' ? dataError(detail) : null;
            request.__settle(error ? undefined : read(detail), error);
            this.__tell(request, error);
        });
        send(id, this.__id);
    }

    __tell(request, error) {
        const event = new Event(error ? 'error' : 'success', error ? { bubbles: true, cancelable: true } : {});
        this.__state = 'active';
        const isKept = bubble([request, this, this.db], event);
        if(error && isKept) {
            this.__stop(error);
            return;
        }

        this.__rest();
    }

    __rest() {
        setTimeout(() => {
            if(this.__state === 'active' && !this.__waiting) {
                this.commit();
            }
        }, 0);
    }

    commit() {
        this.__need(false);
        this.__state = 'finishing';
        askers.set(this.__id, (kind, detail) => this.__finished(kind === 'failed' ? dataError(detail) : null));
        native.dataCommit(this.__id, this.mode === 'versionchange' ? JSON.stringify(this.db.__sheet) : null);
    }

    __finished(error) {
        if(this.__state === 'done') {
            return;
        }

        this.__state = 'done';
        askers.delete(this.__id);
        if(error) {
            this.__stop(error);
            return;
        }

        this.dispatchEvent(new Event('complete'));
        this.__after?.(null);
    }

    abort() {
        if(this.__state === 'done' || this.__state === 'finishing') {
            throw new DOMException('The transaction has finished.', 'InvalidStateError');
        }

        this.__stop(null);
    }

    __stop(error) {
        this.__state = 'done';
        this.error = error;
        native.dataAbort(this.__id);
        if(this.__before) {
            this.db.__sheet = JSON.parse(this.__before);
        }

        setTimeout(() => {
            bubble([this, this.db], new Event('abort', { bubbles: true }));
            this.__after?.(error || dataError('AbortError'));
        }, 0);
    }
}

handlerProperties(IDBTransaction.prototype, ['complete', 'error', 'abort']);

class Shelf {
    __find(query, options, read) {
        const { __transaction: transaction } = this;
        transaction.__need(false);
        const range = query instanceof IDBKeyRange ? query : rangeOf(query, options.isNeeded);
        const { count = 0xffffffff, wanted = 1 } = options;
        const span = [this.__store.id, this.__index, range.__from, range.__to];

        return transaction.__run(this, (id, deal) => native.dataFind(id, deal, span, [], count, wanted), read);
    }

    __value([, primary, text, parts]) {
        const { data } = unpackMessage(text, parts);
        const { keyPath, autoIncrement } = this.__store;
        const needsKey = autoIncrement && typeof keyPath === 'string' && followPath(data, keyPath) === undefined;

        return needsKey ? setPath(data, keyPath, unpackKey(primary)) : data;
    }

    get(query) { return this.__find(query, { count: 1, isNeeded: true }, (rows) => rows.length ? this.__value(rows[0]) : undefined); }

    getKey(query) {
        return this.__find(query, { count: 1, wanted: 0, isNeeded: true }, (rows) => rows.length ? unpackKey(rows[0][1]) : undefined);
    }

    getAll(query, count) {
        return this.__find(query, { count: count || undefined }, (rows) => rows.map((row) => this.__value(row)));
    }

    getAllKeys(query, count) {
        return this.__find(query, { count: count || undefined, wanted: 0 }, (rows) => rows.map((row) => unpackKey(row[1])));
    }

    count(query) { return this.__find(query, { wanted: 2 }, (total) => total); }
    openCursor(query, direction) { return this.__open(IDBCursorWithValue, query, direction); }
    openKeyCursor(query, direction) { return this.__open(IDBCursor, query, direction); }

    __open(Kind, query, direction = 'next') {
        const { __transaction: transaction } = this;
        transaction.__need(false);
        if(!['next', 'nextunique', 'prev', 'prevunique'].includes(direction)) {
            throw new TypeError("'" + direction + "' is not a direction.");
        }

        const request = new IDBRequest(this, transaction);
        const cursor = new Kind(this, request, rangeOf(query), direction);
        cursor.__step();

        return request;
    }
}

class IDBObjectStore extends Shelf {
    constructor(transaction, store) {
        super();
        keep(this, '__transaction', transaction);
        keep(this, '__store', store);
        keep(this, '__index', 0);
    }

    get name() { return this.__store.name; }

    set name(value) {
        const { __sheet: sheet } = this.__transaction.db;
        delete sheet[this.__store.name];
        this.__store.name = String(value);
        sheet[value] = this.__store;
    }

    get keyPath() { return this.__store.keyPath; }
    get autoIncrement() { return this.__store.autoIncrement; }
    get transaction() { return this.__transaction; }
    get indexNames() { return nameList(Object.keys(this.__store.indexes)); }

    __save(value, key, isNew) {
        const { __transaction: transaction, __store: store } = this;
        transaction.__need(true);
        const { text, parts } = packMessage(value);
        const copy = unpackMessage(text, parts.map((part) => part.slice().buffer)).data;
        const inner = store.keyPath === null ? undefined : followPath(copy, store.keyPath);
        const given = store.keyPath === null ? key : inner;
        if(store.keyPath !== null && key !== undefined || given === undefined && !store.autoIncrement) {
            throw new DOMException('The key is missing, or was given twice.', 'DataError');
        }

        const packed = given === undefined ? null : packKey(given);
        const links = linksFor(store, copy);
        const rules = [store.autoIncrement && (packed === null || typeof given === 'number'), isNew];

        return transaction.__run(this, (id, deal) => native.dataPut(id, deal, store.id, packed, rules, [text, parts], links), unpackKey);
    }

    put(value, key) { return this.__save(value, key, false); }
    add(value, key) { return this.__save(value, key, true); }

    __remove(range) {
        this.__transaction.__need(true);
        const span = [this.__store.id, 0, range.__from, range.__to];

        return this.__transaction.__run(this, (id, deal) => native.dataDelete(id, deal, span), () => undefined);
    }

    delete(query) { return this.__remove(rangeOf(query, true)); }
    clear() { return this.__remove(rangeOf()); }

    index(name) {
        const sheet = this.__store.indexes[name];
        if(!sheet) {
            throw new DOMException("There is no index named '" + name + "'.", 'NotFoundError');
        }

        return new IDBIndex(this, sheet);
    }

    createIndex(name, path, { unique = false, multiEntry = false } = {}) {
        const { __transaction: transaction, __store: store } = this;
        transaction.__need(true);
        if(transaction.mode !== 'versionchange') {
            throw new DOMException('Indexes can only be made during an upgrade.', 'InvalidStateError');
        }

        const keyPath = checkPath(path);
        if(store.indexes[name]) {
            throw new DOMException("An index named '" + name + "' already exists.", 'ConstraintError');
        }

        store.lastIndex += 1;
        const sheet = { id: store.lastIndex, name: String(name), keyPath, unique: !!unique, multiEntry: !!multiEntry };
        store.indexes[name] = sheet;
        this.__fill(sheet);

        return new IDBIndex(this, sheet);
    }

    __fill(sheet) {
        const { __transaction: transaction, __store: store } = this;
        const span = [store.id, 0, new Uint8Array(), DATA_END];
        const quiet = (send, read) => {
            const request = transaction.__run(this, send, read);
            request.addEventListener('error', () => {
                transaction.__stop(request.error);
            });
        };
        quiet((id, deal) => native.dataFind(id, deal, span, [], 0xffffffff, 1), (rows) => {
            for(const row of rows) {
                const links = linksFor({ indexes: { sheet } }, this.__value(row));
                if(links.length) {
                    quiet((id, deal) => native.dataFill(id, deal, store.id, new Uint8Array(row[1]), links), () => undefined);
                }
            }
        });
    }

    deleteIndex(name) {
        const sheet = this.index(name).__sheet;
        const { __transaction: transaction, __store: store } = this;
        delete store.indexes[name];
        transaction.__run(this, (id, deal) => native.dataForget(id, deal, store.id, sheet.id), () => undefined);
    }
}

class IDBIndex extends Shelf {
    constructor(shelf, sheet) {
        super();
        this.objectStore = shelf;
        keep(this, '__transaction', shelf.__transaction);
        keep(this, '__store', shelf.__store);
        keep(this, '__sheet', sheet);
        keep(this, '__index', sheet.id);
    }

    get name() { return this.__sheet.name; }
    get keyPath() { return this.__sheet.keyPath; }
    get unique() { return this.__sheet.unique; }
    get multiEntry() { return this.__sheet.multiEntry; }
}

class IDBCursor {
    constructor(source, request, range, direction) {
        Object.assign(this, { source, request, direction, key: undefined, primaryKey: undefined });
        keep(this, '__from', range.__from);
        keep(this, '__to', range.__to);
        keep(this, '__row', null);
        keep(this, '__skip', 0);
        keep(this, '__busy', false);
        keep(this, '__ahead', []);
    }

    get __store() { return this.source.__store; }

    __step() {
        const { source, request, direction, __transaction: transaction = source.__transaction } = this;
        const span = [source.__store.id, source.__index, this.__from, this.__to];
        const way = [direction.startsWith('prev'), direction.endsWith('unique')];
        const wanted = this instanceof IDBCursorWithValue ? 1 : 0;
        this.__busy = true;
        request.__state.isDone = false;
        transaction.__again(request, (id, deal) => native.dataFind(id, deal, span, way, this.__skip + 1, wanted), (rows) => {
            const row = rows[this.__skip];
            this.__skip = 0;
            this.__busy = false;
            this.__show(row);

            return row ? this : null;
        });
    }

    __show(row) {
        this.__row = row || null;
        this.key = row && unpackKey(row[0]);
        this.primaryKey = row && unpackKey(row[1]);
        if('value' in this) {
            this.value = row && this.source.__value(row);
        }
    }

    __move(from, skip = 0) {
        const { source, direction, __row: row } = this;
        source.__transaction.__need(false);
        if(this.__busy || !row) {
            throw new DOMException('The cursor is already moving.', 'InvalidStateError');
        }

        const [key, primary] = row;
        const isBackwards = direction.startsWith('prev');
        const isWhole = direction.endsWith('unique') || !source.__index;
        const place = isWhole ? new Uint8Array(key) : joinedPair(key, primary);
        if(isBackwards) {
            this.__to = from && compareBytes(from, place) < 0 ? from : place;
        }

        if(!isBackwards) {
            const next = joined(place, true);
            this.__from = from && compareBytes(from, next) > 0 ? from : next;
        }

        this.__skip = skip;
        this.__step();
    }

    continue(key) {
        const packed = key === undefined ? null : packKey(key);
        const isBackwards = this.direction.startsWith('prev');
        if(packed && this.__row && compareBytes(packed, new Uint8Array(this.__row[0])) * (isBackwards ? -1 : 1) <= 0) {
            throw new DOMException('The key is behind the cursor.', 'DataError');
        }

        this.__move(packed && joined(packed, isBackwards));
    }

    continuePrimaryKey(key, primary) { this.__move(joinedPair(packKey(key), packKey(primary))); }

    advance(count) {
        if(!(count > 0)) {
            throw new TypeError('The count must be positive.');
        }

        this.__move(null, Math.floor(count) - 1);
    }

    get __home() { return this.source instanceof IDBIndex ? this.source.objectStore : this.source; }

    update(value) {
        const { __home: home } = this;
        const key = home.keyPath === null ? this.primaryKey : undefined;

        return home.put(value, key);
    }

    delete() { return this.__home.delete(this.primaryKey); }
}

const joinedPair = (key, primary) => {
    const out = new Uint8Array(key.byteLength + primary.byteLength);
    out.set(new Uint8Array(key));
    out.set(new Uint8Array(primary), key.byteLength);

    return out;
};

class IDBCursorWithValue extends IDBCursor {
    value = undefined;
}

class IDBDatabase extends EventTarget {
    constructor(name, version, sheet, id) {
        super();
        Object.assign(this, { name, version });
        keep(this, '__sheet', sheet);
        keep(this, '__id', id);
        keep(this, '__closed', false);
        keep(this, '__upgrade', null);
    }

    get objectStoreNames() { return nameList(Object.keys(this.__sheet)); }

    transaction(stores, mode = 'readonly') {
        const names = [...new Set((typeof stores === 'string' ? [stores] : [...stores]).map(String))];
        if(this.__closed || this.__upgrade) {
            throw new DOMException('The database is closed or being upgraded.', 'InvalidStateError');
        }

        if(names.some((name) => !this.__sheet[name])) {
            throw new DOMException('One of the stores does not exist.', 'NotFoundError');
        }

        if(!names.length || !['readonly', 'readwrite'].includes(mode)) {
            throw names.length ? new TypeError("'" + mode + "' is not a mode.") : new DOMException('No stores were named.', 'InvalidAccessError');
        }

        const id = ask((kind, detail) => transaction.__finished(kind === 'failed' ? dataError(detail) : null));
        const transaction = new IDBTransaction(this, names, mode, id);
        native.dataBegin(id, this.__id, names.map((name) => this.__sheet[name].id), mode === 'readwrite');
        transaction.__rest();

        return transaction;
    }

    __alter() {
        if(!this.__upgrade) {
            throw new DOMException('Stores can only be changed during an upgrade.', 'InvalidStateError');
        }

        this.__upgrade.__need(true);

        return this.__upgrade;
    }

    createObjectStore(name, { keyPath = null, autoIncrement = false } = {}) {
        const transaction = this.__alter();
        const path = checkPath(keyPath);
        if(this.__sheet[name]) {
            throw new DOMException("A store named '" + name + "' already exists.", 'ConstraintError');
        }

        if(autoIncrement && (path === '' || Array.isArray(path))) {
            throw new DOMException('This key path does not go with generated keys.', 'InvalidAccessError');
        }

        const used = [this.__last || 0, ...Object.values(this.__sheet).map((store) => store.id)];
        const id = Math.max(...used) + 1;
        keep(this, '__last', id);
        this.__sheet[name] = { id, name: String(name), keyPath: path, autoIncrement: !!autoIncrement, indexes: {}, lastIndex: 0 };

        return transaction.objectStore(String(name));
    }

    deleteObjectStore(name) {
        const transaction = this.__alter();
        const store = transaction.objectStore(name).__store;
        delete this.__sheet[name];
        transaction.__stores.delete(name);
        transaction.__run(null, (id, deal) => native.dataForget(id, deal, store.id, null), () => undefined);
    }

    close() {
        if(!this.__closed) {
            this.__closed = true;
            askers.delete(this.__id);
            native.dataClose(this.__id);
        }
    }
}

handlerProperties(IDBDatabase.prototype, ['abort', 'close', 'error', 'versionchange']);

function startUpgrade(request, db, id, from, to) {
    const transaction = new IDBTransaction(db, [], 'versionchange', id);
    keep(transaction, '__before', JSON.stringify(db.__sheet));
    db.__upgrade = transaction;
    request.transaction = transaction;
    request.__settle(db);
    keep(transaction, '__after', (error) => {
        db.__upgrade = null;
        request.transaction = null;
        listenTo(db);
        if(error) {
            db.__closed = true;
        }

        request.__settle(error ? undefined : db, error);
        request.dispatchEvent(new Event(error ? 'error' : 'success', error ? { bubbles: true, cancelable: true } : {}));
    });
    request.dispatchEvent(new IDBVersionChangeEvent('upgradeneeded', { oldVersion: from, newVersion: to }));
    transaction.__rest();
}

function listenTo(db) {
    askers.set(db.__id, (kind, detail) => {
        if(kind === 'changing' && !db.__closed) {
            db.dispatchEvent(new IDBVersionChangeEvent('versionchange', { oldVersion: detail[0], newVersion: detail[1] ?? null }));
        }

        native.dataHeard(db.__id);
    });
}

class IDBFactory {
    open(name, version) {
        if(version !== undefined && !(Math.floor(version) > 0)) {
            throw new TypeError('The version must be a positive number.');
        }

        const request = new IDBOpenDBRequest();
        const id = ask((kind, detail) => {
            if(kind === 'blocked') {
                request.dispatchEvent(new IDBVersionChangeEvent('blocked', { oldVersion: detail[0], newVersion: detail[1] ?? null }));
                return;
            }

            if(kind === 'failed') {
                askers.delete(id);
                request.__settle(undefined, dataError(detail));
                request.dispatchEvent(new Event('error', { bubbles: true, cancelable: true }));
                return;
            }

            const [known, sheet, upgrade] = detail;
            const db = new IDBDatabase(String(name), upgrade ?? known, sheet ? JSON.parse(sheet) : {}, id);
            if(upgrade) {
                startUpgrade(request, db, id, known, upgrade);
                return;
            }

            listenTo(db);
            request.__settle(db);
            request.dispatchEvent(new Event('success'));
        });
        native.dataOpen(id, String(name), Math.floor(version || 0));

        return request;
    }

    deleteDatabase(name) {
        const request = new IDBOpenDBRequest();
        const id = ask((kind, detail) => {
            const [from, to = null] = [detail].flat();
            if(kind === 'blocked') {
                request.dispatchEvent(new IDBVersionChangeEvent('blocked', { oldVersion: from, newVersion: null }));
                return;
            }

            askers.delete(id);
            const error = kind === 'failed' ? dataError(detail) : null;
            request.__settle(undefined, error);
            request.dispatchEvent(error ? new Event('error', { bubbles: true }) : new IDBVersionChangeEvent('success', { oldVersion: from, newVersion: to }));
        });
        native.dataDrop(id, String(name));

        return request;
    }

    databases() {
        return new Promise((resolve, reject) => {
            const id = ask((kind, detail) => {
                askers.delete(id);
                kind === 'names' ? resolve(detail.filter(([name]) => !name.startsWith('\u0000')).map(([name, version]) => ({ name, version }))) : reject(dataError(detail));
            });
            native.dataList(id);
        });
    }

    cmp(one, other) { return compareBytes(packKey(one), packKey(other)); }
}

const indexedDB = new IDBFactory();
const storageRoom = {
    estimate: () => Promise.resolve({ usage: 0, quota: native.dataQuota() }),
    persist: () => Promise.resolve(false),
    persisted: () => Promise.resolve(false)
};
const dataClasses = {
    IDBFactory, IDBDatabase, IDBTransaction, IDBObjectStore, IDBIndex, IDBCursor, IDBCursorWithValue, IDBKeyRange, IDBRequest,
    IDBOpenDBRequest, IDBVersionChangeEvent
};
const dataHooks = {
    data(id, kind, detail) { askers.get(id)?.(kind, detail); }
};
