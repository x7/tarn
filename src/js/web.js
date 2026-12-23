class URLSearchParams {
    constructor(source, changed) {
        const text = typeof source === 'object' && source ? '' : String(source ?? '').replace(/^\?/, '');
        const decode = (part) => attemptDecode(part.replace(/\+/g, ' '));
        keep(this, 'changed', changed);
        keep(this, 'items', text.split('&').filter(Boolean).map((pair) => {
            const at = pair.indexOf('=');

            return at < 0 ? [decode(pair), ''] : [decode(pair.slice(0, at)), decode(pair.slice(at + 1))];
        }));
        if(typeof source === 'object' && source) {
            const entries = source[Symbol.iterator] ? [...source] : Object.entries(source);
            this.items = entries.map(([name, value]) => [String(name), String(value)]);
        }
    }

    touch(items) {
        this.items = items;
        if(this.changed) {
            this.changed(this.toString());
        }
    }

    get size() { return this.items.length; }
    get(name) { const found = this.items.find((item) => item[0] === String(name)); return found ? found[1] : null; }
    getAll(name) { return this.items.filter((item) => item[0] === String(name)).map((item) => item[1]); }
    has(name) { return this.items.some((item) => item[0] === String(name)); }
    append(name, value) { this.touch([...this.items, [String(name), String(value)]]); }
    delete(name) { this.touch(this.items.filter((item) => item[0] !== String(name))); }

    set(name, value) {
        const at = this.items.findIndex((item) => item[0] === String(name));
        if(at < 0) {
            this.append(name, value);
            return;
        }

        const rest = this.items.filter((item, index) => index <= at || item[0] !== String(name));
        rest[at] = [String(name), String(value)];
        this.touch(rest);
    }

    sort() { this.touch([...this.items].sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); }
    forEach(run, self) { this.items.forEach((item) => run.call(self, item[1], item[0], this)); }
    keys() { return this.items.map((item) => item[0]).values(); }
    values() { return this.items.map((item) => item[1]).values(); }
    entries() { return this.items.map((item) => [...item]).values(); }
    [Symbol.iterator]() { return this.entries(); }

    toString() {
        const encode = (part) => encodeURIComponent(part).replace(/%20/g, '+').replace(/[!'()~]/g, (ch) => '%' + ch.charCodeAt(0).toString(16).toUpperCase());

        return this.items.map((item) => item.map(encode).join('=')).join('&');
    }
}

function attemptDecode(part) {
    try {
        return decodeURIComponent(part);
    } catch(error) {
        return part;
    }
}

const urlFields = ['href', ...urlParts];

class URL {
    constructor(address, base) {
        const parts = native.parseUrl(String(address), base === undefined ? '' : String(base));
        if(!parts.length) {
            throw new TypeError("Failed to construct 'URL': Invalid URL");
        }

        keep(this, 'parts', parts);
        keep(this, 'params', null);
    }

    get searchParams() {
        if(!this.params) {
            this.params = new URLSearchParams(this.search, (text) => { this.parts = native.changeUrl(this.href, 'search', text); });
        }

        return this.params;
    }

    toString() { return this.href; }
    toJSON() { return this.href; }
    static canParse(address, base) { return native.parseUrl(String(address), base === undefined ? '' : String(base)).length > 0; }
    static parse(address, base) { return URL.canParse(address, base) ? new URL(address, base) : null; }

    static createObjectURL(blob) {
        const address = 'blob:' + location.origin + '/' + crypto.randomUUID();
        native.keepBlob(address, blob.type, blob.bytes);

        return address;
    }

    static revokeObjectURL(address) { native.dropBlob(String(address)); }
}

urlFields.forEach((name, index) => Object.defineProperty(URL.prototype, name, {
    get() { return this.parts[index]; },
    set(value) {
        this.parts = native.changeUrl(this.href, name, String(value));
        this.params = null;
    },
    enumerable: true,
    configurable: true
}));

const location = {
    assign(address) { native.navigate(String(address), false); },
    replace(address) { native.navigate(String(address), true); },
    reload() { native.navigate(native.address(), true); },
    toString() { return native.address(); },
    get ancestorOrigins() { return []; }
};
urlFields.forEach((name) => Object.defineProperty(location, name, {
    get() { return new URL(native.address())[name]; },
    set(value) {
        if(name === 'href') {
            native.navigate(String(value), false);
            return;
        }

        const next = new URL(native.address());
        next[name] = value;
        native.navigate(next.href, false);
    },
    enumerable: true
}));

const states = new Map();
const history = {
    get length() { return native.place() + 1; },
    get state() { return states.get(native.place()) ?? null; },
    scrollRestoration: 'auto',
    pushState(state, title, address) { changeHistory(state, address, false); },
    replaceState(state, title, address) { changeHistory(state, address, true); },
    back() { native.travel(-1); },
    forward() { native.travel(1); },
    go(steps) { steps ? native.travel(steps) : location.reload(); }
};

function changeHistory(state, address, replace) {
    const target = address == null ? native.address() : new URL(String(address), native.base()).href;
    if(!native.setAddress(target, replace)) {
        throw new DOMException('A history state object with that address cannot be created.', 'SecurityError');
    }

    states.set(native.place(), structuredClone(state));
}

const encoder = { encode: (text = '') => new Uint8Array(native.encode(String(text).toWellFormed())) };
class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(text) { return encoder.encode(text); }

    encodeInto(text, target) {
        const bytes = encoder.encode(text).subarray(0, target.length);
        target.set(bytes);

        return { read: text.length, written: bytes.length };
    }
}

const SharedBuffer = SharedArrayBuffer;
const bytesOf = (source) => {
    if(isA(source, ArrayBuffer) || isA(source, SharedBuffer)) {
        return new Uint8Array(source);
    }

    return new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
};

class TextDecoder {
    constructor(label = 'utf-8') { this.encoding = String(label).toLowerCase(); }
    decode(source) { return source?.byteLength ? native.decode(bytesOf(source).slice(), this.encoding) : ''; }
}

class Blob {
    constructor(parts = [], options = {}) {
        const chunks = [...parts].map((part) => {
            if(isA(part, Blob)) {
                return part.bytes;
            }

            return isA(part, ArrayBuffer) || ArrayBuffer.isView(part) ? bytesOf(part) : encoder.encode(part);
        });
        const bytes = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.length, 0));
        let at = 0;
        for(const chunk of chunks) {
            bytes.set(chunk, at);
            at += chunk.length;
        }

        keep(this, 'bytes', bytes);
        this.type = String(options.type || '').toLowerCase();
    }

    get size() { return this.bytes.length; }
    slice(start, end, type) { return new Blob([this.bytes.slice(start, end)], { type }); }
    arrayBuffer() { return Promise.resolve(this.bytes.slice().buffer); }
    text() { return Promise.resolve(native.decode(this.bytes.slice(), 'utf-8')); }
    stream() { return streamOf(this.bytes); }
}

class File extends Blob {
    constructor(parts, name, options = {}) {
        super(parts, options);
        this.name = name;
        this.lastModified = options.lastModified || Date.now();
    }
}

class FileReader extends EventTarget {
    read(blob, convert) {
        this.readyState = 1;
        setTimeout(() => {
            this.result = convert(blob);
            this.readyState = 2;
            this.dispatchEvent(new ProgressEvent('load', { loaded: blob.size, total: blob.size }));
            this.dispatchEvent(new ProgressEvent('loadend'));
        }, 0);
    }

    readAsText(blob) { this.read(blob, () => native.decode(blob.bytes.slice(), 'utf-8')); }
    readAsArrayBuffer(blob) { this.read(blob, () => blob.bytes.slice().buffer); }
    readAsDataURL(blob) { this.read(blob, () => 'data:' + (blob.type || 'application/octet-stream') + ';base64,' + native.toBase64(blob.bytes.slice())); }
    abort() {}
}

handlerProperties(FileReader.prototype, ['load', 'loadend', 'loadstart', 'error', 'progress', 'abort']);

function streamOf(bytes) {
    const stream = new ReadableStream({
        start(control) {
            if(bytes.length) {
                control.enqueue(bytes);
            }

            control.close();
        }
    });
    keep(stream, '__whole', bytes);

    return stream;
}

class ReadableStream {
    constructor(source = {}) {
        const queue = [];
        const waiting = [];
        let isClosed = false;
        let failure = null;
        const settle = () => {
            while(waiting.length && (queue.length || isClosed || failure)) {
                const { resolve, reject } = waiting.shift();
                if(queue.length) {
                    resolve({ value: queue.shift(), done: false });
                    continue;
                }

                failure ? reject(failure) : resolve({ value: undefined, done: true });
            }
        };
        const control = {
            desiredSize: 1,
            enqueue(chunk) { queue.push(chunk); settle(); },
            close() { isClosed = true; settle(); },
            error(reason) { failure = reason || new TypeError('stream error'); settle(); }
        };
        this.locked = false;
        keep(this, '__whole', null);
        keep(this, 'pull', () => new Promise((resolve, reject) => {
            this.__whole = null;
            waiting.push({ resolve, reject });
            settle();
            if(waiting.length && source.pull) {
                Promise.resolve(source.pull(control)).catch(control.error);
            }
        }));
        keep(this, 'stop', (reason) => { control.close(); return source.cancel && source.cancel(reason); });
        if(source.start) {
            Promise.resolve(source.start(control)).catch(control.error);
        }
    }

    getReader() {
        if(this.locked) {
            throw new TypeError('The stream is already being read.');
        }

        this.locked = true;

        return {
            read: () => this.pull(),
            releaseLock: () => { this.locked = false; },
            cancel: (reason) => this.cancel(reason),
            closed: new Promise(() => {})
        };
    }

    cancel(reason) { return Promise.resolve(this.stop(reason)); }

    async *[Symbol.asyncIterator]() {
        let part = await this.pull();
        while(!part.done) {
            yield part.value;
            part = await this.pull();
        }
    }

    pipeThrough(pair) {
        this.pipeTo(pair.writable);

        return pair.readable;
    }

    async pipeTo(target) {
        const writer = target.getWriter();
        for await(const chunk of this) {
            await writer.write(chunk);
        }

        await writer.close();
    }

    tee() {
        if(this.__whole) {
            return [streamOf(this.__whole), streamOf(this.__whole)];
        }

        const branches = [];
        const copies = [0, 1].map((index) => new ReadableStream({ start(control) { branches[index] = control; } }));
        (async () => {
            for await(const chunk of this) {
                branches.forEach((branch) => branch.enqueue(chunk));
            }

            branches.forEach((branch) => branch.close());
        })();

        return copies;
    }
}

class WritableStream {
    constructor(sink = {}) { keep(this, 'sink', sink); }

    getWriter() {
        return {
            ready: Promise.resolve(),
            write: (chunk) => Promise.resolve(this.sink.write && this.sink.write(chunk)),
            close: () => Promise.resolve(this.sink.close && this.sink.close()),
            abort: () => Promise.resolve(),
            releaseLock() {}
        };
    }
}

class TransformStream {
    constructor(change = {}) {
        let control;
        this.readable = new ReadableStream({ start(given) { control = given; } });
        this.writable = new WritableStream({
            write: (chunk) => change.transform ? change.transform(chunk, control) : control.enqueue(chunk),
            async close() {
                await (change.flush && change.flush(control));
                control.close();
            }
        });
    }
}

class TextEncoderStream extends TransformStream {
    constructor() {
        const encoder = new TextEncoder();
        super({ transform(chunk, control) { control.enqueue(encoder.encode(String(chunk))); } });
        this.encoding = 'utf-8';
    }
}

class TextDecoderStream extends TransformStream {
    constructor(label) {
        const decoder = new TextDecoder(label);
        super({ transform(chunk, control) { control.enqueue(decoder.decode(chunk)); } });
    }
}

class Headers {
    constructor(source) {
        keep(this, 'map', new Map());
        const entries = isA(source, Headers) || Array.isArray(source) ? [...source] : Object.entries(source || {});
        entries.forEach(([name, value]) => this.append(name, value));
    }

    get(name) { return this.map.get(String(name).toLowerCase()) ?? null; }
    set(name, value) { this.map.set(String(name).toLowerCase(), String(value).trim()); }
    has(name) { return this.map.has(String(name).toLowerCase()); }
    delete(name) { this.map.delete(String(name).toLowerCase()); }
    append(name, value) { this.set(name, this.has(name) ? this.get(name) + ', ' + value : value); }
    getSetCookie() { return []; }
    forEach(run, self) { this.map.forEach((value, name) => run.call(self, value, name, this)); }
    keys() { return this.map.keys(); }
    values() { return this.map.values(); }
    entries() { return this.map.entries(); }
    [Symbol.iterator]() { return this.map.entries(); }
}

class FormData {
    constructor(form, submitter) {
        keep(this, 'items', form ? native.formEntries(form.__id, submitter ? submitter.__id : 0).map(([name, value]) => [name, value]) : []);
    }

    append(name, value, file) { this.items.push([String(name), formValue(value, file)]); }
    set(name, value, file) { this.delete(name); this.append(name, value, file); }
    delete(name) { this.items = this.items.filter((item) => item[0] !== name); }
    get(name) { const found = this.items.find((item) => item[0] === name); return found ? found[1] : null; }
    getAll(name) { return this.items.filter((item) => item[0] === name).map((item) => item[1]); }
    has(name) { return this.items.some((item) => item[0] === name); }
    forEach(run, self) { this.items.forEach((item) => run.call(self, item[1], item[0], this)); }
    keys() { return this.items.map((item) => item[0]).values(); }
    values() { return this.items.map((item) => item[1]).values(); }
    entries() { return this.items.map((item) => [...item]).values(); }
    [Symbol.iterator]() { return this.entries(); }
}

function formValue(value, name) {
    return isA(value, Blob) ? new File([value], name || value.name || 'blob', { type: value.type }) : String(value);
}

function packBody(body) {
    if(body == null) {
        return { bytes: null, type: '' };
    }

    if(isA(body, URLSearchParams)) {
        return { bytes: encoder.encode(body), type: 'application/x-www-form-urlencoded;charset=UTF-8' };
    }

    if(isA(body, FormData)) {
        const mark = '----tarn' + crypto.randomUUID().replace(/-/g, '');
        const quote = (text) => text.replace(/"/g, '%22').replace(/\r?\n/g, '%0D%0A');
        const parts = body.items.flatMap(([name, value]) => {
            const head = '--' + mark + '\r\nContent-Disposition: form-data; name="' + quote(name) + '"';
            const file = isA(value, File) ? '; filename="' + quote(value.name) + '"\r\nContent-Type: ' + (value.type || 'application/octet-stream') : '';

            return [head + file + '\r\n\r\n', value, '\r\n'];
        });

        return { bytes: new Blob([...parts, '--' + mark + '--\r\n']).bytes, type: 'multipart/form-data; boundary=' + mark };
    }

    if(isA(body, Blob)) {
        return { bytes: body.bytes, type: body.type };
    }

    if(isA(body, ArrayBuffer) || ArrayBuffer.isView(body)) {
        return { bytes: bytesOf(body), type: '' };
    }

    return { bytes: encoder.encode(body), type: 'text/plain;charset=UTF-8' };
}

const requests = new Map();
let lastRequest = 0;

function send(method, address, headers, body, done, trust = 'same-origin', manner = 'cors', { initiatorType = 'xmlhttprequest', policy = '', referrer = 'about:client', mode = 'cors', redirect = 'follow' } = {}) {
    const id = ++lastRequest;
    const { bytes, type } = packBody(body);
    const entries = [...headers];
    if(type && !headers.has('content-type')) {
        entries.push(['content-type', type]);
    }

    const { href } = new URL(String(address), native.base());
    const from = now();
    requests.set(id, (answer) => {
        const { status, bytes } = answer;
        noteLoad({ name: href, initiatorType, from, to: now(), size: bytes?.byteLength || 0, status, isShown: status > 0 && manner !== 'no-cors' });
        done(answer);
    });
    native.request(id, method.toUpperCase(), href, entries, bytes ? bytes.slice() : null, trust, [manner, policy, mode, redirect, referrer].join('|'));

    return () => requests.delete(id);
}

class Body {
    keepBody(bytes, type) {
        keep(this, 'bytes', bytes);
        keep(this, 'kind', type);
        keep(this, 'used', false);
    }

    takeFrom(stream) {
        keep(this, '__stream', stream);
        keep(this, 'take', () => {
            if(this.used) {
                return Promise.reject(new TypeError('Body has already been consumed.'));
            }

            this.used = true;

            return drain(stream);
        });
    }

    splitBody() {
        if(!this.__stream) {
            return null;
        }

        const [own, other] = this.__stream.tee();
        this.takeFrom(own);

        return other;
    }

    get bodyUsed() { return this.used; }
    get body() {
        if(this.__stream || !this.bytes) {
            return this.__stream || null;
        }

        keep(this, '__stream', streamOf(this.bytes)).locked = this.used;

        return this.__stream;
    }


    take() {
        if(this.used) {
            return Promise.reject(new TypeError('Body has already been consumed.'));
        }

        if(this.bytes) {
            this.used = true;
            keep(this, '__stream', null);
        }

        return Promise.resolve(this.bytes || new Uint8Array());
    }

    text() { return this.take().then((bytes) => native.decode(bytes.slice(), 'utf-8')); }
    json() { return this.text().then(JSON.parse); }
    arrayBuffer() { return this.take().then((bytes) => bytes.slice().buffer); }
    blob() { return this.take().then((bytes) => new Blob([bytes], { type: this.headers.get('content-type') || this.kind })); }
    formData() { return this.text().then((text) => { const form = new FormData(); new URLSearchParams(text).forEach((value, name) => form.append(name, value)); return form; }); }
}

const requestDefaults = {
    credentials: 'same-origin', mode: 'cors', cache: 'default', redirect: 'follow', referrer: 'about:client', referrerPolicy: '', integrity: '', keepalive: false
};

const referrerPolicies = ['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url'];

function cleanReferrer(given) {
    if(given === '' || given === 'about:client') {
        return given;
    }

    const url = new URL(String(given), native.base());

    return url.href === 'about:client' || url.origin !== new URL(native.base()).origin ? 'about:client' : url.href;
}

class Request extends Body {
    constructor(source, options = {}) {
        super();
        const from = isA(source, Request) ? source : {};
        this.url = isA(source, Request) ? source.url : new URL(String(source), native.base()).href;
        if(/^\w+:\/\/[^/?#]*@/.test(this.url)) {
            throw new TypeError('A request address can\'t hold a name and password.');
        }

        this.method = String(options.method || from.method || 'GET').toUpperCase();
        this.headers = new Headers(options.headers || from.headers);
        this.signal = options.signal || from.signal || new AbortSignal();
        for(const [name, usual] of Object.entries(requestDefaults)) {
            this[name] = options[name] ?? from[name] ?? usual;
        }

        this.referrer = cleanReferrer(this.referrer);
        if(!referrerPolicies.includes(this.referrerPolicy)) {
            throw new TypeError('This referrer policy is unknown.');
        }

        this.destination = from.destination || '';
        if(this.mode === 'navigate' && Object.keys(options).length) {
            this.mode = 'same-origin';
        }

        if(isA(options.body, ReadableStream) && options.duplex !== 'half') {
            throw new TypeError('A streamed body needs the half duplex option.');
        }

        const stream = isA(options.body, ReadableStream) ? options.body : options.body === undefined ? from.__stream : null;
        const { bytes, type } = options.body === undefined && from.bytes ? { bytes: from.bytes, type: from.kind } : packBody(stream ? null : options.body);
        if(type && !this.headers.has('content-type')) {
            this.headers.set('content-type', type);
        }

        this.keepBody(bytes, type);
        if(stream && !bytes) {
            this.takeFrom(stream);
        }
    }

    clone() {
        if(this.used) {
            throw new TypeError('Body has already been consumed.');
        }

        return this.bytes ? new Request(this) : new Request(this, { body: this.splitBody() ?? undefined, duplex: 'half' });
    }
}

class Response extends Body {
    constructor(body, options = {}) {
        super();
        const isStream = isA(body, ReadableStream);
        const { bytes, type } = isStream ? { bytes: body.__whole, type: '' } : packBody(body);
        this.status = options.status ?? 200;
        this.statusText = options.statusText || '';
        this.headers = new Headers(options.headers);
        this.url = options.url || '';
        this.redirected = !!options.redirected;
        this.type = options.type || 'default';
        if(type && !this.headers.has('content-type')) {
            this.headers.set('content-type', type);
        }

        this.keepBody(bytes, type);
        if(isStream && !bytes) {
            this.takeFrom(body);
        }
    }

    get ok() { return this.status >= 200 && this.status < 300; }

    clone() {
        if(this.used) {
            throw new TypeError('Body has already been consumed.');
        }

        const { status, statusText, headers, url, type, redirected } = this;
        const copy = new Response(this.bytes ? this.bytes.slice() : this.splitBody(), { status, statusText, headers, url, type, redirected });
        for(const name of ['__from', '__to'].filter((key) => this[key])) {
            keep(copy, name, this[name]);
        }

        return copy;
    }

    static json(value, options = {}) { return new Response(JSON.stringify(value), { ...options, headers: { 'content-type': 'application/json', ...options.headers } }); }
    static error() { return new Response(null, { status: 0, type: 'error' }); }

    static redirect(address, status = 302) {
        if(!redirectCodes.includes(status)) {
            throw new RangeError('Invalid status code');
        }

        return new Response(null, { status, headers: { location: new URL(String(address), native.base()).href } });
    }
}

const redirectCodes = [301, 302, 303, 307, 308];

function hiddenResponse(type, name, value) {
    const response = new Response(null, { status: 0, type });
    keep(response, name, value);

    return response;
}

const opaqueResponse = (from) => hiddenResponse('opaque', '__from', from);
const isElsewhere = (address) => new URL(address).origin !== new URL(native.base()).origin;

function responseFor(request, answer) {
    const isStop = redirectCodes.includes(answer.status);
    const redirected = answer.url.split('#')[0] !== request.url.split('#')[0];
    if(request.redirect === 'manual' && (isStop || redirected)) {
        const [, target] = answer.headers.find(([name]) => name.toLowerCase() === 'location') || [];

        return hiddenResponse('opaqueredirect', '__to', isStop && target ? new URL(target, answer.url).href : '');
    }

    if(request.redirect === 'error' && (isStop || redirected)) {
        throw new TypeError('Failed to fetch');
    }

    const noBody = [204, 205, 304].includes(answer.status);

    return new Response(noBody ? null : answer.bytes, { ...answer, redirected, type: isElsewhere(answer.url) ? 'cors' : 'basic' });
}

async function drain(stream) {
    const parts = [];
    for await(const chunk of stream) {
        parts.push(chunk);
    }

    return new Blob(parts).bytes;
}

const plainTypes = ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'];

function isPlainHeader([name, value]) {
    if(name === 'content-type') {
        return plainTypes.includes(value.split(';')[0].trim().toLowerCase());
    }

    return ['accept', 'accept-language', 'content-language'].includes(name);
}

async function fetch(source, options) {
    const request = new Request(source, options);
    if(!request.bytes && request.__stream) {
        const bytes = await request.take();

        return fetchNow(new Request(request, { body: bytes }));
    }

    return fetchNow(request);
}

function fetchNow(request) {
    return new Promise((resolve, reject) => {
        request.signal.throwIfAborted();
        const isForeign = !/^(data|blob):/.test(request.url) && isElsewhere(request.url);
        if(request.mode === 'same-origin' && isForeign) {
            throw new TypeError('Failed to fetch');
        }

        const isBlind = request.mode === 'no-cors' && isForeign;
        const manner = isBlind ? 'no-cors' : request.redirect === 'follow' ? 'cors' : 'stay';
        const headers = isBlind ? new Headers([...request.headers].filter(isPlainHeader)) : request.headers;
        const cancel = send(request.method, request.url, headers, request.bytes, (answer) => {
            if(!answer.status) {
                reject(new TypeError('Failed to fetch'));
                return;
            }

            if(isBlind) {
                resolve(opaqueResponse(request.url));
                return;
            }

            new Promise((done) => done(responseFor(request, answer))).then(resolve, reject);
        }, request.credentials, manner, {
            initiatorType: 'fetch', policy: request.referrerPolicy, referrer: request.referrer, mode: request.mode, redirect: request.redirect
        });
        request.signal.addEventListener('abort', () => {
            cancel();
            reject(request.signal.reason);
        });
    });
}

class XMLHttpRequestEventTarget extends EventTarget {}
handlerProperties(XMLHttpRequestEventTarget.prototype, ['readystatechange', 'load', 'loadstart', 'loadend', 'error', 'abort', 'progress', 'timeout']);

class XMLHttpRequest extends XMLHttpRequestEventTarget {
    constructor() {
        super();
        Object.assign(this, { readyState: 0, status: 0, statusText: '', responseURL: '', responseType: '', timeout: 0, withCredentials: false });
        keep(this, 'answer', null);
        this.upload = new XMLHttpRequestEventTarget();
    }

    open(method, address, async = true) {
        keep(this, 'plan', { method, address: new URL(String(address), native.base()).href, async, headers: new Headers() });
        this.answer = null;
        this.status = 0;
        this.move(1);
    }

    move(state) {
        this.readyState = state;
        this.dispatchEvent(new Event('readystatechange'));
    }

    setRequestHeader(name, value) { this.plan.headers.append(name, value); }
    overrideMimeType(type) { keep(this, 'forced', type); }
    getResponseHeader(name) { return this.answer ? new Headers(this.answer.headers).get(name) : null; }
    getAllResponseHeaders() { return this.answer ? this.answer.headers.map(([name, value]) => name + ': ' + value + '\r\n').join('') : ''; }
    get responseText() { return this.answer ? native.decode(this.answer.bytes.slice(), 'utf-8') : ''; }

    get responseXML() {
        const type = this.forced || this.getResponseHeader('content-type') || '';

        return this.answer && /xml|html/.test(type) ? new DOMParser().parseFromString(this.responseText, type) : null;
    }

    get response() {
        if(!this.answer) {
            return this.responseType === '' || this.responseType === 'text' ? '' : null;
        }

        const makers = {
            json: () => attempt(() => JSON.parse(this.responseText)) ?? null,
            arraybuffer: () => this.answer.bytes.slice().buffer,
            blob: () => new Blob([this.answer.bytes], { type: this.getResponseHeader('content-type') || '' }),
            document: () => this.responseXML
        };
        const make = makers[this.responseType];

        return make ? make() : this.responseText;
    }

    send(body) {
        const { method, address, headers, async } = this.plan;
        const trust = this.withCredentials ? 'include' : 'same-origin';
        if(!async) {
            const { bytes } = packBody(body);
            this.finish(readAnswer(native.requestNow(method.toUpperCase(), address, [...headers], bytes ? bytes.slice() : null, trust)));
            return;
        }

        this.dispatchEvent(new ProgressEvent('loadstart'));
        keep(this, 'cancel', send(method, address, headers, method.toUpperCase() === 'GET' ? null : body, (answer) => this.finish(answer), trust));
        if(this.timeout) {
            setTimeout(() => this.readyState !== 4 && this.fail('timeout'), this.timeout);
        }
    }

    finish(answer) {
        if(!answer.status) {
            this.fail('error');
            return;
        }

        this.answer = answer;
        Object.assign(this, { status: answer.status, statusText: answer.status === 200 ? 'OK' : '', responseURL: answer.url });
        this.move(2);
        this.move(3);
        this.move(4);
        const amount = { lengthComputable: true, loaded: answer.bytes.length, total: answer.bytes.length };
        ['progress', 'load', 'loadend'].forEach((type) => this.dispatchEvent(new ProgressEvent(type, amount)));
    }

    fail(type) {
        this.cancel && this.cancel();
        this.move(4);
        [type, 'loadend'].forEach((name) => this.dispatchEvent(new ProgressEvent(name)));
    }

    abort() {
        if(this.readyState > 1 && this.readyState < 4 || this.cancel && this.readyState === 1) {
            this.fail('abort');
        }

        this.readyState = 0;
    }
}

Object.assign(XMLHttpRequest, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });
Object.assign(XMLHttpRequest.prototype, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });

function readAnswer([status, url, headers, bytes]) {
    return { status, url, headers, bytes: new Uint8Array(bytes || 0) };
}

class Storage {
    getItem(name) { return stores.get(this).get(String(name)) ?? null; }

    setItem(name, value) {
        const items = stores.get(this);
        const text = String(value);
        let total = String(name).length + text.length;
        items.forEach((item, key) => { total += key === String(name) ? 0 : key.length + item.length; });
        if(total > 5000000) {
            throw new DOMException('The storage quota has been exceeded.', 'QuotaExceededError');
        }

        items.set(String(name), text);
        native.store(this === sessionStorage, 1, String(name), text);
    }

    removeItem(name) {
        if(stores.get(this).delete(String(name))) {
            native.store(this === sessionStorage, 2, String(name), '');
        }
    }

    clear() {
        stores.get(this).clear();
        native.store(this === sessionStorage, 3, '', '');
    }

    key(index) { return [...stores.get(this).keys()][index] ?? null; }
    get length() { return stores.get(this).size; }
}

const stores = new Map();

function makeStorage(entries) {
    const target = Object.create(Storage.prototype);
    const own = (name) => typeof name === 'string' && !(name in Storage.prototype);
    const proxy = new Proxy(target, {
        get: (_, name) => own(name) ? proxy.getItem(name) ?? undefined : Reflect.get(target, name, proxy),
        set(_, name, value) {
            proxy.setItem(name, value);

            return true;
        },
        has: (_, name) => own(name) ? stores.get(proxy).has(name) : name in target,
        deleteProperty(_, name) {
            proxy.removeItem(name);

            return true;
        },
        ownKeys: () => [...stores.get(proxy).keys()],
        getOwnPropertyDescriptor(_, name) {
            const value = stores.get(proxy).get(name);

            return value === undefined ? undefined : { value, enumerable: true, configurable: true, writable: true };
        }
    });
    stores.set(proxy, new Map(entries));

    return proxy;
}

const timers = new Map();
let nextTimer = 1;

function startTimer(handler, delay, repeat, args) {
    const id = nextTimer++;
    const run = typeof handler === 'function' ? handler : new Function(String(handler));
    const wait = Math.max(Number(delay) || 0, repeat ? 4 : 0);
    timers.set(id, { run, args, wait, repeat });
    native.timer(id, wait);

    return id;
}

const stopTimer = (id) => { timers.delete(Number(id)); };
const frames = new Map();

function requestFrame(handler) {
    const id = nextTimer++;
    frames.set(id, handler);
    native.wantFrame();

    return id;
}

class Watcher {
    constructor(callback, options = {}) {
        keep(this, 'callback', callback);
        keep(this, 'options', options);
        keep(this, 'targets', new Map());
        keep(this, 'records', []);
    }

    observe(target) {
        this.targets.set(target, null);
        watchers.add(this);
        native.wantFrame();
    }

    unobserve(target) {
        this.targets.delete(target);
        if(!this.targets.size) {
            watchers.delete(this);
        }
    }

    disconnect() {
        this.targets.clear();
        watchers.delete(this);
    }

    takeRecords() { return this.records.splice(0); }

    check() {
        const entries = [];
        this.prepare?.();
        for(const [target, last] of this.targets) {
            const [key, describe] = this.look(target);
            if(key !== last) {
                this.targets.set(target, key);
                entries.push(describe());
            }
        }

        if(entries.length) {
            attempt(() => this.callback.call(this, entries, this));
        }
    }
}

const watchers = new Set();

const entryClass = (...names) => {
    class Entry {
        constructor(details) {
            keep(this, 'details', details);
        }
    }

    for(const name of names) {
        Object.defineProperty(Entry.prototype, name, { get() { return this.details[name]; }, enumerable: true, configurable: true });
    }

    return Entry;
};

class IntersectionObserverEntry extends entryClass(
    'target', 'isIntersecting', 'intersectionRatio', 'boundingClientRect', 'intersectionRect', 'rootBounds', 'time'
) {}

class ResizeObserverEntry extends entryClass('target', 'contentRect', 'contentBoxSize', 'borderBoxSize', 'devicePixelContentBoxSize') {}

class ResizeObserverSize extends entryClass('inlineSize', 'blockSize') {}

class IntersectionObserver extends Watcher {
    constructor(callback, options = {}) {
        super(callback, options);
        keep(this, 'thresholdList', [options.threshold ?? 0].flat());
        const margins = String(options.rootMargin || '0px').trim().split(/\s+/).map((part) => part.endsWith('%') ? [0, parseFloat(part) / 100] : [parseFloat(part) || 0, 0]);
        const [top, right = top, bottom = top, left = right] = margins;
        keep(this, 'margins', { top, right, bottom, left });
    }

    get root() { return this.options.root || null; }

    get rootMargin() {
        const { top, right, bottom, left } = this.margins;

        return [top, right, bottom, left].map(([fixed, share]) => share ? share * 100 + '%' : fixed + 'px').join(' ');
    }

    get thresholds() { return this.thresholdList; }

    prepare() {
        const { top, right, bottom, left } = this.margins;
        const [x, y, width, height] = isA(this.root, Element) ? native.rect(this.root.__id) : [0, 0, ...native.view()];
        const size = ([fixed, share], whole) => fixed + share * whole;
        const area = [x - size(left, width), y - size(top, height), x + width + size(right, width), y + height + size(bottom, height)];
        keep(this, 'area', area);
    }

    look(target) {
        const box = native.rect(target.__id);
        const [left, top, width, height] = box;
        const [areaLeft, areaTop, areaRight, areaBottom] = this.area;
        const x = Math.max(left, areaLeft);
        const y = Math.max(top, areaTop);
        const across = Math.min(left + width, areaRight) - x;
        const down = Math.min(top + height, areaBottom) - y;
        const isIntersecting = across >= 0 && down >= 0 && native.hasBox(target.__id);
        const whole = width * height;
        const ratio = !isIntersecting ? 0 : whole ? across * down / whole : 1;
        const passed = isIntersecting ? this.thresholdList.filter((threshold) => ratio >= threshold).length : 0;

        return [isIntersecting + ':' + passed, () => new IntersectionObserverEntry({
            target,
            isIntersecting,
            intersectionRatio: ratio,
            boundingClientRect: new DOMRect(...box),
            intersectionRect: isIntersecting ? new DOMRect(x, y, across, down) : new DOMRect(),
            rootBounds: new DOMRect(areaLeft, areaTop, areaRight - areaLeft, areaBottom - areaTop),
            time: now()
        })];
    }
}

class ResizeObserver extends Watcher {
    look(target) {
        const [width, height] = native.contentSize(target.__id);
        const size = (inlineSize, blockSize) => [new ResizeObserverSize({ inlineSize, blockSize })];

        return [width + 'x' + height, () => {
            const box = target.getBoundingClientRect();

            return new ResizeObserverEntry({
                target,
                contentRect: new DOMRect(0, 0, width, height),
                contentBoxSize: size(width, height),
                borderBoxSize: size(box.width, box.height),
                devicePixelContentBoxSize: size(width * window.devicePixelRatio, height * window.devicePixelRatio)
            });
        }];
    }
}

const crypto = {
    getRandomValues(target) {
        const bytes = new Uint8Array(native.random(target.byteLength));
        new Uint8Array(target.buffer, target.byteOffset, target.byteLength).set(bytes);

        return target;
    },
    randomUUID() {
        const bytes = new Uint8Array(native.random(16));
        bytes[6] = bytes[6] & 15 | 64;
        bytes[8] = bytes[8] & 63 | 128;
        const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

        return hex.replace(/^(.{8})(.{4})(.{4})(.{4})/, '$1-$2-$3-$4-');
    },
    subtle: {
        digest(kind, data) {
            const name = String(kind.name || kind).toUpperCase();
            const result = native.digest(name, bytesOf(data).slice());

            return result ? Promise.resolve(result) : Promise.reject(new DOMException('Unrecognized name.', 'NotSupportedError'));
        }
    }
};

function btoa(text) {
    const source = String(text);
    if(/[^\x00-\xff]/.test(source)) {
        throw new DOMException('The string contains characters outside of the Latin1 range.', 'InvalidCharacterError');
    }

    return native.toBase64(Uint8Array.from(source, (ch) => ch.charCodeAt(0)));
}

function atob(text) {
    const source = String(text).replace(/[\t\n\f\r ]/g, '').replace(/={1,2}$/, '');
    if(source.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(source)) {
        throw new DOMException('The string to be decoded is not correctly encoded.', 'InvalidCharacterError');
    }

    const bytes = new Uint8Array(native.fromBase64(source));
    let out = '';
    for(let at = 0; at < bytes.length; at += 8192) {
        out += String.fromCharCode(...bytes.subarray(at, at + 8192));
    }

    return out;
}

function structuredClone(value, options, seen = new Map()) {
    if(typeof value === 'function' || typeof value === 'symbol' || isNode(value)) {
        throw new DOMException('The object could not be cloned.', 'DataCloneError');
    }

    if(typeof value !== 'object' || value === null) {
        return value;
    }

    if(seen.has(value)) {
        return seen.get(value);
    }

    const copyInto = (target, fill) => {
        seen.set(value, target);
        fill(target);

        return target;
    };
    const copy = (item) => structuredClone(item, null, seen);
    if(isA(value, Date)) {
        return new Date(value);
    }

    if(isA(value, RegExp)) {
        return new RegExp(value.source, value.flags);
    }

    if(isA(value, SharedBuffer)) {
        return borrowBuffer(lendBuffer(value));
    }

    if(isWasm(value, 'memory')) {
        return borrowMemory(lendMemory(value));
    }

    if(ArrayBuffer.isView(value) && isA(value.buffer, SharedBuffer)) {
        return new value.constructor(copy(value.buffer), value.byteOffset, value.length ?? value.byteLength);
    }

    if(isA(value, ArrayBuffer) || ArrayBuffer.isView(value)) {
        return value.slice ? value.slice() : new DataView(value.buffer.slice());
    }

    if(isA(value, Map)) {
        return copyInto(new Map(), (target) => value.forEach((item, key) => target.set(copy(key), copy(item))));
    }

    if(isA(value, Set)) {
        return copyInto(new Set(), (target) => value.forEach((item) => target.add(copy(item))));
    }

    if(isA(value, Error)) {
        return Object.assign(new value.constructor(value.message), { stack: value.stack });
    }

    if(isA(value, Blob) || isWasm(value, 'module')) {
        return value;
    }

    const empty = Array.isArray(value) ? new Array(value.length) : {};

    return copyInto(empty, (target) => Object.keys(value).forEach((key) => { target[key] = copy(value[key]); }));
}

const CSS = {
    escape(text) {
        return String(text).replace(/^-?\d|^-$|[^\w\u0080-\uffff-]/g, (part) => {
            const last = part.slice(-1);

            return part.slice(0, -1) + (/\d/.test(last) ? '\\3' + last + ' ' : '\\' + last);
        });
    },
    supports(name, value) {
        if(value !== undefined) {
            return native.isDeclaration(String(name), String(value));
        }

        return native.supports(String(name));
    }
};

const mediaLists = new Set();

class MediaQueryList extends EventTarget {
    constructor(query) {
        super();
        this.media = query;
        keep(this, 'last', native.media(query));
    }

    get matches() { return native.media(this.media); }

    addEventListener(...args) {
        super.addEventListener(...args);
        mediaLists.add(this);
    }

    addListener(handler) { this.addEventListener('change', handler); }
    removeListener(handler) { this.removeEventListener('change', handler); }

    check() {
        const { matches, media } = this;
        if(matches !== this.last) {
            this.last = matches;
            this.dispatchEvent(Object.assign(new Event('change'), { matches, media }));
        }
    }
}

handlerProperties(MediaQueryList.prototype, ['change']);

const familyOf = (name) => name.replace(/^["']|["']$/g, '');

function whenFontsSettle(check) {
    return new Promise((resolve) => {
        const look = () => native.fontsLoading() ? setTimeout(look, 30) : resolve(check());
        look();
    });
}

class FontFace {
    constructor(family, source, descriptors = {}) {
        const defaults = { style: 'normal', weight: 'normal', stretch: 'normal', unicodeRange: 'U+0-10FFFF', display: 'auto' };
        Object.assign(this, defaults, descriptors, { family: String(family), status: 'unloaded' });
        keep(this, '__source', typeof source === 'string' ? source : 'url(' + URL.createObjectURL(new Blob([source])) + ')');
        this.loaded = new Promise((resolve) => keep(this, '__settle', resolve));
    }

    get __css() {
        const { style, weight, unicodeRange, display } = this;
        const name = JSON.stringify(familyOf(this.family));

        return `@font-face{font-family:${name};src:${this.__source};font-style:${style};font-weight:${weight};unicode-range:${unicodeRange};font-display:${display}}`;
    }

    async load() {
        if(this.status === 'loaded') {
            return this;
        }

        this.status = 'loading';
        document.fonts.__show(this);
        native.wantFont(familyOf(this.family), ' a');
        await whenFontsSettle(() => null);
        this.status = 'loaded';
        this.__settle(this);

        return this;
    }
}

class FontFaceSet extends EventTarget {
    constructor() {
        super();
        keep(this, '__faces', new Map());
    }

    get ready() { return whenFontsSettle(() => this); }
    get status() { return native.fontsLoading() ? 'loading' : 'loaded'; }
    get size() { return this.__faces.size; }

    __show(face) {
        if(this.__faces.has(face)) {
            return;
        }

        const sheet = document.createElement('style');
        sheet.textContent = face.__css;
        document.head.append(sheet);
        this.__faces.set(face, sheet);
    }

    add(face) {
        this.__show(face);

        return this;
    }

    delete(face) {
        this.__faces.get(face)?.remove();

        return this.__faces.delete(face);
    }

    clear() { [...this.__faces.keys()].forEach((face) => this.delete(face)); }
    has(face) { return this.__faces.has(face); }
    forEach(run) { this.__faces.forEach((_, face) => run(face, face, this)); }
    [Symbol.iterator]() { return this.__faces.keys(); }
    values() { return this.__faces.keys(); }
    check() { return !native.fontsLoading(); }

    load(font, text = ' a') {
        const names = String(font).replace(/^.*?\d[\w.%]*(\/\S+)?\s+/, '').split(',').map((name) => familyOf(name.trim()));
        names.forEach((name) => native.wantFont(name, text));

        return whenFontsSettle(() => [...this.__faces.keys()].filter((face) => names.includes(familyOf(face.family))));
    }
}

handlerProperties(FontFaceSet.prototype, ['loading', 'loadingdone', 'loadingerror']);
