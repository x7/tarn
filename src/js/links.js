function packStream(kind, run) {
    const formats = ['gzip', 'deflate', 'deflate-raw'];

    return { [kind]: class extends TransformStream {
        constructor(format) {
            if(!formats.includes(format)) {
                throw new TypeError("Unsupported compression format: '" + format + "'");
            }

            const parts = [];
            super({
                transform(chunk) { parts.push(...bytesOf(chunk)); },
                flush(control) {
                    const result = run(format, new Uint8Array(parts));
                    if(!result) {
                        throw new TypeError('The compressed data was not valid.');
                    }

                    control.enqueue(new Uint8Array(result));
                }
            });
        }
    } }[kind];
}

const CompressionStream = packStream('CompressionStream', (format, bytes) => native.deflate(format, bytes));
const DecompressionStream = packStream('DecompressionStream', (format, bytes) => native.inflate(format, bytes));

class CloseEvent extends eventClass(Event, { wasClean: false, code: 0, reason: '' }) {}
const postFormats = {
    undefined: () => undefined,
    number: (text) => Number(text),
    bigint: (text) => BigInt(text),
    date: (time) => new Date(time),
    regexp: ([source, flags]) => new RegExp(source, flags),
    error: ([name, message]) => Object.assign(new (window[name] || Error)(message), { name }),
    bytes: ([name, at], { parts }) => name === 'ArrayBuffer' ? parts[at] : new window[name](parts[at]),
    blob: ([type, at, name], { parts }) => name === null ? new Blob([parts[at]], { type }) : new File([parts[at]], name, { type }),
    picture: ([width, height, at], { parts }) => new ImageData(new Uint8ClampedArray(parts[at]), width, height),
    port: (id, { ports }) => ports.get(id),
    module: borrowModule,
    memory: borrowMemory,
    shared: borrowBuffer,
    view: ([name, start, length, buffer]) => new window[name](borrowBuffer(buffer), start, length)
};

function plainForm(value, box) {
    if(value === undefined) {
        return ['undefined', 0];
    }

    if(typeof value === 'number' || typeof value === 'bigint') {
        return [typeof value, Object.is(value, -0) ? '-0' : String(value)];
    }

    if(typeof value === 'function' || typeof value === 'symbol' || isNode(value)) {
        throw new DOMException(String(value) + ' could not be cloned.', 'DataCloneError');
    }

    if(isA(value, Date)) {
        return ['date', value.getTime()];
    }

    if(isA(value, RegExp)) {
        return ['regexp', [value.source, value.flags]];
    }

    if(isA(value, Error)) {
        return ['error', [value.name, value.message]];
    }

    if(isA(value, SharedBuffer)) {
        return ['shared', lendBuffer(value)];
    }

    if(ArrayBuffer.isView(value) && isA(value.buffer, SharedBuffer)) {
        return ['view', [value.constructor.name, value.byteOffset, value.length ?? value.byteLength, lendBuffer(value.buffer)]];
    }

    if(isA(value, ArrayBuffer) || ArrayBuffer.isView(value)) {
        return ['bytes', [value.constructor.name, box.parts.push(bytesOf(value)) - 1]];
    }

    if(isA(value, Blob)) {
        return ['blob', [value.type, box.parts.push(value.bytes) - 1, isA(value, File) ? value.name : null]];
    }

    if(isWasm(value, 'module')) {
        return ['module', lendModule(value)];
    }

    if(isWasm(value, 'memory')) {
        return ['memory', lendMemory(value)];
    }

    if(isA(value, MessagePort)) {
        if(!box.ports.has(value)) {
            throw new DOMException('A port has to be in the transfer list.', 'DataCloneError');
        }

        return ['port', box.ports.get(value)];
    }

    if(typeof ImageData === 'function' && isA(value, ImageData)) {
        return ['picture', [value.width, value.height, box.parts.push(bytesOf(value.data)) - 1]];
    }

    return null;
}

function packParts(value, pack) {
    if(isA(value, Map)) {
        return ['map', [...value].map((pair) => pair.map(pack))];
    }

    if(isA(value, Set)) {
        return ['set', [...value].map(pack)];
    }

    if(Array.isArray(value)) {
        return ['list', value.map(pack)];
    }

    return ['object', Object.keys(value).map((key) => [key, pack(value[key])])];
}

function packMessage(data, ports = new Map()) {
    const places = new Map();
    const items = [];
    const box = { parts: [], ports };
    const pack = (value) => {
        const isPlain = value === null || typeof value === 'string' || typeof value === 'boolean';
        if(isPlain || typeof value === 'number' && Number.isFinite(value) && !Object.is(value, -0)) {
            return value;
        }

        const form = plainForm(value, box);
        if(form) {
            return form;
        }

        if(places.has(value)) {
            return ['item', places.get(value)];
        }

        const at = items.push(null) - 1;
        places.set(value, at);
        items[at] = packParts(value, pack);

        return ['item', at];
    };
    const root = pack(data);

    return { text: JSON.stringify({ root, items, ports: [...ports.values()] }), parts: box.parts };
}

function unpackMessage(text, parts, line) {
    const { root, items, ports: ids } = JSON.parse(text);
    const ports = new Map(ids.map((id) => [id, moveIn(id, line)]));
    const box = { parts, ports };
    const made = new Map();
    const starts = { map: () => new Map(), set: () => new Set(), list: () => [], object: () => ({}) };
    const fills = {
        map: (target, pairs) => pairs.forEach(([key, value]) => target.set(unpack(key), unpack(value))),
        set: (target, values) => values.forEach((value) => target.add(unpack(value))),
        list: (target, values) => values.forEach((value) => target.push(unpack(value))),
        object: (target, pairs) => pairs.forEach(([key, value]) => { target[key] = unpack(value); })
    };
    const unpack = (value) => {
        if(!Array.isArray(value)) {
            return value;
        }

        const [kind, detail] = value;
        if(kind !== 'item') {
            return postFormats[kind](detail, box);
        }

        if(!made.has(detail)) {
            const [shape, inner] = items[detail];
            made.set(detail, starts[shape]());
            fills[shape](made.get(detail), inner);
        }

        return made.get(detail);
    };

    return { data: unpack(root), ports: [...ports.values()] };
}

const portWays = new Map();

class MessagePort extends EventTarget {
    constructor() {
        super();
        keep(this, '__queue', []);
        keep(this, '__other', null);
        keep(this, '__link', null);
        keep(this, '__open', false);
    }

    postMessage(data, transfer) {
        const line = this.__link?.line || { send: ({ text, parts }) => this.__other?.__take(unpackMessage(text, parts.map((part) => part.slice().buffer), line)) };
        post(line, data, transfer, this.__link?.id);
    }

    __take(message) {
        this.__queue.push(message);
        if(this.__open) {
            setTimeout(() => this.__flush(), 0);
        }
    }

    __flush() {
        if(!this.__open || !this.__queue.length) {
            return;
        }

        const message = this.__queue.shift();
        if(this.__queue.length) {
            setTimeout(() => this.__flush(), 0);
        }

        this.dispatchEvent(new MessageEvent('message', message));
    }

    start() {
        this.__open = true;
        this.__flush();
    }

    close() {
        this.__open = false;
        this.__other = null;
    }

    addEventListener(type, handler, options) {
        super.addEventListener(type, handler, options);
        this.__queue.length && this.__open && this.__flush();
    }
}

handlerProperties(MessagePort.prototype, ['message', 'messageerror']);
const portHandler = Object.getOwnPropertyDescriptor(MessagePort.prototype, 'onmessage');
Object.defineProperty(MessagePort.prototype, 'onmessage', {
    ...portHandler,
    set(value) {
        portHandler.set.call(this, value);
        this.__open = true;
        setTimeout(() => this.__flush(), 0);
    }
});

class MessageChannel {
    constructor() {
        this.port1 = new MessagePort();
        this.port2 = new MessagePort();
        this.port1.__other = this.port2;
        this.port2.__other = this.port1;
    }
}

function moveIn(id, line) {
    const port = new MessagePort();
    port.__link = { line, id };
    portWays.set(id, (text, parts) => port.__take(unpackMessage(text, parts, line)));

    return port;
}

function moveOut(port, line) {
    const id = crypto.randomUUID();
    const { __link: link, __other: other } = port;
    const pass = (way, name) => (text, parts) => way.send({ text, parts: parts.map((part) => new Uint8Array(part)) }, name);
    if(link) {
        portWays.set(id, pass(link.line, link.id));
        portWays.set(link.id, pass(line, id));
    }

    if(other) {
        other.__link = { line, id };
        portWays.set(id, (text, parts) => other.__take(unpackMessage(text, parts, line)));
    }

    const waiting = port.__queue.splice(0);
    port.close();
    port.__link = null;

    return { id, waiting };
}

function post(line, data, transfer, name = '') {
    const list = Array.isArray(transfer) ? transfer : transfer?.transfer || [];
    const moved = new Map(list.filter((item) => isA(item, MessagePort)).map((port) => [port, moveOut(port, line)]));
    const parcel = packMessage(data, new Map([...moved].map(([port, { id }]) => [port, id])));
    line.send(parcel, name);
    for(const { id, waiting } of moved.values()) {
        waiting.forEach((message) => post(line, message.data, message.ports, id));
    }

    list.filter((item) => isA(item, ArrayBuffer) && !item.detached).forEach((buffer) => buffer.transfer?.());
}

function arrive(line, target, text, parts, port, extra) {
    if(port) {
        portWays.get(port)?.(text, parts);
        return;
    }

    target.dispatchEvent(new MessageEvent('message', { ...unpackMessage(text, parts, line), ...extra }));
}

const casts = new Set();

class BroadcastChannel extends EventTarget {
    constructor(name) {
        super();
        this.name = String(name);
        casts.add(this);
    }

    postMessage(data) {
        if(!casts.has(this)) {
            throw new DOMException('The channel is closed.', 'InvalidStateError');
        }

        const { text, parts } = packMessage(data);
        native.cast(this.name, text, parts);
        const copies = parts.map((part) => part.slice().buffer);
        setTimeout(() => castArrived(this.name, text, copies, this), 0);
    }

    close() { casts.delete(this); }
}

handlerProperties(BroadcastChannel.prototype, ['message', 'messageerror']);

function castArrived(name, text, parts, sender) {
    for(const channel of [...casts].filter((item) => item !== sender && item.name === name)) {
        const { data } = unpackMessage(text, parts);
        channel.dispatchEvent(new MessageEvent('message', { data, origin: location.origin }));
    }
}

const sockets = new Map();
const socketStates = { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 };
let lastSocket = 0;

class WebSocket extends EventTarget {
    constructor(address, protocols = []) {
        super();
        const url = new URL(String(address), native.base());
        url.protocol = { 'http:': 'ws:', 'https:': 'wss:' }[url.protocol] || url.protocol;
        const href = url.href.replace(/^http/, 'ws');
        const names = [protocols].flat().map(String);
        if(!/^wss?:/.test(href) || url.hash || new Set(names).size < names.length) {
            throw new DOMException("The address '" + address + "' can't be used for a socket.", 'SyntaxError');
        }

        Object.assign(this, { url: href, readyState: 0, bufferedAmount: 0, protocol: '', extensions: '', binaryType: 'blob' });
        keep(this, '__name', ++lastSocket);
        sockets.set(this.__name, this);
        native.openSocket(this.__name, href, names);
    }

    send(data) {
        if(this.readyState === 0) {
            throw new DOMException('The socket is not open yet.', 'InvalidStateError');
        }

        const isBytes = isA(data, Blob) || isA(data, ArrayBuffer) || ArrayBuffer.isView(data);
        const message = isBytes ? (isA(data, Blob) ? data.bytes : bytesOf(data)) : String(data);
        this.bufferedAmount += isBytes ? message.length : encoder.encode(message).length;
        if(this.readyState !== 1) {
            return;
        }

        isBytes ? native.sendBytes(this.__name, message) : native.sendText(this.__name, message);
    }

    close(code, reason = '') {
        if(code !== undefined && code !== 1000 && !(code >= 3000 && code < 5000)) {
            throw new DOMException('The code must be 1000, or between 3000 and 4999.', 'InvalidAccessError');
        }

        if(encoder.encode(reason).length > 123) {
            throw new DOMException('The reason is too long.', 'SyntaxError');
        }

        if(this.readyState < 2) {
            this.readyState = 2;
            native.closeSocket(this.__name, code ?? null, String(reason));
        }
    }

    __hear(kind, detail) {
        const news = {
            open: () => {
                if(this.readyState === 0) {
                    this.readyState = 1;
                    this.protocol = detail;
                    this.dispatchEvent(new Event('open'));
                }
            },
            message: () => {
                const isBlob = typeof detail !== 'string' && this.binaryType === 'blob';
                if(this.readyState === 1) {
                    this.dispatchEvent(new MessageEvent('message', { data: isBlob ? new Blob([detail]) : detail, origin: new URL(this.url).origin }));
                }
            },
            sent: () => { this.bufferedAmount = Math.max(this.bufferedAmount - detail, 0); },
            close: () => {
                const [code, reason, wasClean, hasFailed] = detail;
                this.readyState = 3;
                sockets.delete(this.__name);
                if(hasFailed) {
                    this.dispatchEvent(new Event('error'));
                }

                this.dispatchEvent(new CloseEvent('close', { code, reason, wasClean }));
            }
        };
        news[kind]();
    }
}

Object.assign(WebSocket, socketStates);
Object.assign(WebSocket.prototype, socketStates);
handlerProperties(WebSocket.prototype, ['open', 'message', 'error', 'close']);

const staff = new Map();

class Worker extends EventTarget {
    constructor(address, options = {}) {
        super();
        const id = native.startWorker(String(address), options.type === 'module', String(options.name || ''));
        if(!id) {
            throw new DOMException("The script at '" + address + "' can't be used for a worker.", 'SecurityError');
        }

        keep(this, '__name', id);
        keep(this, '__line', { send: ({ text, parts }, port) => native.postWorker(id, text, parts, port) });
        staff.set(id, this);
    }

    postMessage(data, transfer) { post(this.__line, data, transfer); }

    terminate() {
        staff.delete(this.__name);
        native.stopWorker(this.__name);
    }
}

handlerProperties(Worker.prototype, ['message', 'messageerror', 'error']);

const linkClasses = {
    Worker,
    MessagePort, MessageChannel, BroadcastChannel, WebSocket, CloseEvent, CompressionStream, DecompressionStream
};
const linkHooks = {
    respond(id, status, url, headers, bytes) {
        const done = requests.get(id);
        requests.delete(id);
        if(done) {
            attempt(() => done(readAnswer([status, url, headers, bytes])));
        }
    },
    timer(id) {
        const timer = timers.get(id);
        if(!timer) {
            return;
        }

        if(!timer.repeat) {
            timers.delete(id);
        }

        attempt(() => timer.run.apply(window, timer.args));
        if(timer.repeat && timers.has(id)) {
            native.timer(id, timer.wait);
        }
    },
    socket(id, kind, detail) { sockets.get(id)?.__hear(kind, detail); },
    cast: castArrived,
    arrived(id, text, parts, port) {
        const worker = staff.get(id);
        if(worker) {
            arrive(worker.__line, worker, text, parts, port);
        }
    },
    workerFailed(id, message) {
        staff.get(id)?.dispatchEvent(new ErrorEvent('error', { message, cancelable: true }));
    },
    compiled: codeArrived,
    woken: (id) => endWait(id, 'ok'),
    report
};
const linkFunctions = {
    fetch, structuredClone, btoa, atob,
    setTimeout: (handler, delay, ...args) => startTimer(handler, delay, false, args),
    setInterval: (handler, delay, ...args) => startTimer(handler, delay, true, args),
    clearTimeout: stopTimer, clearInterval: stopTimer,
    queueMicrotask: (run) => { Promise.resolve().then(() => attempt(run)); }
};
