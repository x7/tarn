const scopeName = native.workerName();
const parentLine = { send: ({ text, parts }, port) => native.postOut(text, parts, port) };
class DedicatedWorkerGlobalScope extends WorkerGlobalScope {}
class WorkerNavigator {}
class WorkerLocation {}

const say = (...parts) => native.log(parts.map((part) => isA(part, Error) ? part + '\n' + part.stack : String(part)).join(' '));
const console = Object.fromEntries('log info warn error debug trace dir table group groupCollapsed'.split(' ').map((name) => [name, say]));
for(const name of 'groupEnd time timeEnd timeLog count countReset assert clear'.split(' ')) {
    console[name] = () => {};
}

const navigator = Object.assign(Object.create(WorkerNavigator.prototype), {
    userAgent: native.agent(), appVersion: native.agent().replace('Mozilla/', ''), appName: 'Netscape', appCodeName: 'Mozilla',
    product: 'Gecko', platform: 'Linux x86_64', language: 'en-US', languages: Object.freeze(['en-US', 'en']), onLine: true,
    hardwareConcurrency: 4, deviceMemory: 4,
    storage: storageRoom
});
const workerPlace = Object.create(WorkerLocation.prototype);
for(const name of ['href', ...urlParts].filter((part) => !['username', 'password'].includes(part))) {
    Object.defineProperty(workerPlace, name, { get: () => new URL(native.address())[name], enumerable: true });
}

Object.defineProperty(workerPlace, 'toString', { value: () => native.address() });

const dedicatedScope = {
    functions: {
        postMessage(data, transfer) { post(parentLine, data, transfer); },
        close() { native.finish(); }
    },
    classes: { DedicatedWorkerGlobalScope },
    values: { name: scopeName },
    handlers: ['message', 'messageerror', 'error', 'unhandledrejection', 'rejectionhandled', 'online', 'offline', 'languagechange']
};
const scope = isService ? serviceScope : dedicatedScope;
const functions = {
    ...linkFunctions, ...scope.functions,
    importScripts(...addresses) {
        for(const address of addresses) {
            if(!native.runScript(String(address))) {
                throw new DOMException("The script at '" + address + "' failed to load.", 'NetworkError');
            }
        }
    }
};
const classes = {
    ...linkClasses, ...dataClasses, ...cacheClasses, ...scope.classes, Event, CustomEvent, ErrorEvent, MessageEvent, ProgressEvent, PromiseRejectionEvent, EventTarget, DOMException,
    AbortController, AbortSignal, URL, URLSearchParams, TextEncoder, TextDecoder, TextDecoderStream, Blob, File, FileReader, Headers, FormData,
    Request, Response, ReadableStream, WritableStream, TransformStream, TextEncoderStream, TextDecoderStream, URLPattern, XMLHttpRequest, XMLHttpRequestEventTarget, PerformanceObserver, ...timingClasses,
    Intl, WebAssembly, WorkerGlobalScope, WorkerNavigator, WorkerLocation
};
const origin = new URL(native.address()).origin;
const values = {
    ...scope.values, self: window, location: workerPlace, navigator, console, performance, crypto, indexedDB, origin,
    isSecureContext: native.isTrusted(), crossOriginIsolated: native.mayShare()
};
if(native.isTrusted()) {
    values.caches = new CacheStorage();
}

if(isService) {
    delete classes.XMLHttpRequest;
    delete classes.XMLHttpRequestEventTarget;
    delete URL.createObjectURL;
    delete URL.revokeObjectURL;
}

for(const [name, value] of [...Object.entries(functions), ...Object.entries(classes), ...Object.entries(values)]) {
    Object.defineProperty(window, name, { value, writable: true, configurable: true, enumerable: !(name in classes) });
}

for(const [name, value] of Object.entries(classes)) {
    if(typeof value === 'function' && value.prototype && !Object.hasOwn(value.prototype, Symbol.toStringTag)) {
        Object.defineProperty(value.prototype, Symbol.toStringTag, { value: name, configurable: true });
    }
}

Object.setPrototypeOf(window, (isService ? ServiceWorkerGlobalScope : DedicatedWorkerGlobalScope).prototype);
handlerProperties(window, scope.handlers);

const hooks = {
    ...linkHooks, ...dataHooks, ...(isService ? serviceScopeHooks : {}),
    arrived(id, ...parcel) {
        if(id) {
            linkHooks.arrived(id, ...parcel);
            return;
        }

        arrive(parentLine, window, ...parcel);
    }
};

export { hooks };
