const namedElement = (name) => typeof name === 'string' ? native.byId(name) : 0;
Object.setPrototypeOf(window, new Proxy(Object.create(EventTarget.prototype), {
    get: (target, name, self) => name in target ? Reflect.get(target, name, self) : wrap(namedElement(name)) ?? undefined,
    has: (target, name) => name in target || namedElement(name) > 0
}));
const customElements = new CustomElementRegistry();
const document = wrap(homeRoot);
nodes.set(1, document);
document.fonts = new FontFaceSet();
Object.setPrototypeOf(document, withNames(HTMLDocument.prototype, (page, name) => {
    return typeof name === 'string' && page === document ? wrap(native.byName(name)) : undefined;
}));
const localStorage = above?.localStorage ?? makeStorage(native.stored(false));
const sessionStorage = above?.sessionStorage ?? makeStorage(native.stored(true));
let readyState = native.stage();
let shownState = native.isShown();

const show = (part) => {
    if(typeof part === 'string') {
        return part;
    }

    if(isA(part, Error)) {
        return part + '\n' + part.stack;
    }

    if(typeof part !== 'object' || isNode(part)) {
        return String(part);
    }

    try {
        return JSON.stringify(part);
    } catch(error) {
        return String(part);
    }
};
const say = (...parts) => {
    if(native.isLogging()) {
        native.log(parts.map(show).join(' '));
    }
};
const console = Object.fromEntries('log info warn error debug trace dir table group groupCollapsed'.split(' ').map((name) => [name, say]));
for(const name of 'groupEnd time timeEnd timeLog count countReset assert clear profile profileEnd timeStamp'.split(' ')) {
    console[name] = () => {};
}

const nothing = Object.assign([], { item: () => null, namedItem: () => null, refresh() {} });
const refused = (message) => () => Promise.reject(new DOMException(message, 'NotAllowedError'));
class Navigator {}
const navigator = Object.assign(Object.create(Navigator.prototype), {
    userAgent: native.agent(), appVersion: native.agent().replace('Mozilla/', ''), appName: 'Netscape', appCodeName: 'Mozilla',
    product: 'Gecko', productSub: '20030107', vendor: '', platform: 'Linux x86_64', language: 'en-US',
    languages: Object.freeze(['en-US', 'en']), onLine: true, cookieEnabled: true, doNotTrack: null, maxTouchPoints: 0,
    hardwareConcurrency: 4, deviceMemory: 4, webdriver: false, pdfViewerEnabled: false, plugins: nothing, mimeTypes: nothing,
    clipboard: {
        writeText(text) { native.copyText(String(text)); return Promise.resolve(); },
        readText: refused('Reading the clipboard is not allowed.')
    },
    permissions: { query: (wanted) => Promise.resolve(Object.assign(new EventTarget(), { name: wanted.name, state: 'denied' })) },
    geolocation: {
        getCurrentPosition(done, failed) { setTimeout(() => failed && failed({ code: 1, message: 'Location is not available.' }), 0); },
        watchPosition: () => 0,
        clearWatch() {}
    },
    mediaDevices: { getUserMedia: refused('Cameras and microphones are not supported.'), enumerateDevices: () => Promise.resolve([]) },
    sendBeacon(address, body) { send('POST', address, new Headers(), body, () => {}, 'include'); return true; },
    javaEnabled: () => false,
    vibrate: () => false
});

const outcome = (value) => () => Promise.resolve(value);
const locks = new Map();
define(navigator, {
    vendorSub: '',
    userActivation: { hasBeenActive: true, isActive: true },
    connection: Object.assign(new EventTarget(), { effectiveType: '4g', downlink: 10, rtt: 50, saveData: false }),
    storage: storageRoom,
    mediaSession: { metadata: null, playbackState: 'none', setActionHandler() {}, setPositionState() {} },
    wakeLock: { request: refused('Keeping the screen on is not supported.') },
    mediaCapabilities: { decodingInfo: async(question) => describePlaying(question || {}) },
    requestMediaKeySystemAccess: () => Promise.reject(new DOMException('Copy protection is not supported.', 'NotSupportedError')),
    getGamepads: () => [],
    locks: {
        request(name, options, task) {
            const run = typeof options === 'function' ? options : task;
            const turn = (locks.get(name) || Promise.resolve()).then(() => run({ name, mode: 'exclusive' }));
            locks.set(name, turn.catch(() => {}));

            return turn;
        },
        query: outcome({ held: [], pending: [] })
    }
});

function getComputedStyle(element, pseudo) {
    const part = String(pseudo || '').replace(/^:+/, '');
    const read = (name) => native.computed(element.__id, dashed(String(name)), part);
    const styles = styleProxy({ text: () => '', read: () => new Map(), replace() {}, write() {} });

    return new Proxy(styles, {
        get(target, name) {
            if(name === 'getPropertyValue') {
                return read;
            }

            if(typeof name !== 'string' || name in styleMethods || name === 'length' || name === 'cssText' || /^\d+$/.test(name)) {
                return target[name];
            }

            return read(name === 'cssFloat' ? 'float' : name);
        }
    });
}

class Option {
    constructor(text = '', value, isDefault, isSelected) {
        const option = document.createElement('option');
        option.textContent = text;
        if(value !== undefined) {
            option.value = value;
        }

        if(isDefault || isSelected) {
            option.setAttribute('selected', '');
        }

        return option;
    }
}

class Screen {}
const screen = Object.assign(Object.create(Screen.prototype), { colorDepth: 24, pixelDepth: 24, availLeft: 0, availTop: 0 });
for(const [name, index] of [['width', 0], ['availWidth', 0], ['height', 1], ['availHeight', 1]]) {
    Object.defineProperty(screen, name, { get: () => native.view()[index], enumerable: true });
}

screen.orientation = Object.assign(new EventTarget(), { type: 'landscape-primary', angle: 0 });
const visualViewport = new EventTarget();
for(const [name, index] of [['width', 0], ['height', 1], ['pageLeft', 2], ['pageTop', 3]]) {
    Object.defineProperty(visualViewport, name, { get: () => native.view()[index] });
}

Object.assign(visualViewport, { offsetLeft: 0, offsetTop: 0, scale: 1 });

const scrollPage = (relative) => (x, y) => {
    const [left, top] = relative ? [0, 0] : [window.scrollX, window.scrollY];
    const [toX, toY] = scrollTarget(x, y, left, top);
    native.scroll(relative ? window.scrollX + toX : toX, relative ? window.scrollY + toY : toY);
};

const functions = {
    ...linkFunctions, createImageBitmap, getComputedStyle, scrollTo: scrollPage(false), scroll: scrollPage(false),
    scrollBy: scrollPage(true),
    cancelIdleCallback: stopTimer,
    requestAnimationFrame: requestFrame,
    cancelAnimationFrame(id) { frames.delete(id); },
    requestIdleCallback: (handler) => startTimer(() => handler({ didTimeout: false, timeRemaining: () => 20 }), 1, false, []),
    matchMedia: (query) => new MediaQueryList(String(query)),
    getSelection: () => selection,
    alert: say,
    confirm: () => false,
    prompt: () => null,
    print() {},
    stop() {},
    focus() {},
    blur() {},
    close() {},
    moveTo() {},
    resizeTo() {},
    open(address) {
        if(address) {
            native.openTab(new URL(String(address), native.base()).href);
        }

        return null;
    },
    postMessage(data, target, transfer) {
        const sender = shared.realms.get(native.caller());
        if(!isWanted(target)) {
            return;
        }

        if(sender && sender.window !== window) {
            sender.sendAcross(home, data, transfer || target?.transfer);
            return;
        }

        const { text, parts } = packMessage(data);
        const ports = [transfer || target?.transfer || []].flat().filter((item) => isA(item, MessagePort));
        const message = { ...unpackMessage(text, parts.map((part) => part.slice().buffer)), ports };
        setTimeout(() => window.dispatchEvent(new MessageEvent('message', { ...message, origin: ownOrigin, source: window })), 0);
    }
};
const classes = {
    ...extraClasses, ...linkClasses, ...dataClasses, ...cacheClasses, MediaSource, SourceBuffer, SourceBufferList,
    ...eventClasses, ...elementClasses, EventTarget, Node, Element, CharacterData, DocumentType, Text, Comment, CDATASection, ProcessingInstruction, Document, HTMLDocument,
    DocumentFragment, ShadowRoot, NodeList, HTMLCollection, NamedNodeMap, Attr, DOMTokenList, RadioNodeList, DOMRect, DOMRectReadOnly: DOMRect,
    DOMException, DOMParser, XMLSerializer, NodeFilter, TreeWalker, NodeIterator, Range, CSSStyleDeclaration, CSSStyleSheet, StyleSheet,
    StyleSheetList, CSSRuleList, CSSRule, CSSStyleRule, CSSGroupingRule, CSSConditionRule, CSSMediaRule, CSSSupportsRule, CSSFontFaceRule,
    CSSImportRule, CSSKeyframesRule, CSSKeyframeRule, CSSLayerBlockRule, CSSContainerRule,
    MutationObserver, Animation, KeyframeEffect, FontFace, FontFaceSet, IntersectionObserver, IntersectionObserverEntry, ResizeObserver, ResizeObserverEntry, ResizeObserverSize, PerformanceObserver, ...timingClasses, CustomElementRegistry, URL, URLSearchParams,
    TextEncoder, TextDecoder, TextDecoderStream, Blob, File, FileReader, Headers, FormData, Request, Response, ReadableStream,
    WritableStream, TransformStream, TextEncoderStream, TextDecoderStream, URLPattern, AbortController, AbortSignal, XMLHttpRequest, XMLHttpRequestEventTarget, Storage,
    MediaQueryList, DOMMatrix, DOMMatrixReadOnly: DOMMatrix, DOMPoint, DOMPointReadOnly: DOMPoint,
    Path2D, CanvasRenderingContext2D, CanvasGradient, CanvasPattern, TextMetrics, ImageData, ImageBitmap, ImageBitmapRenderingContext, OffscreenCanvas, WebGLRenderingContext, WebGL2RenderingContext, WebGLUniformLocation, WebGLActiveInfo,
    WebGLShaderPrecisionFormat, WebGLContextEvent, WebGLObject, ...Object.fromEntries(Object.entries(glKinds).map(([kind, name]) => [name, glClasses[kind]])),
    Audio, TimeRanges, MediaError, TextTrackList, Navigator, Screen, Image, Option, CSS, Intl, WebAssembly
};
const values = {
    window, self: window, top: topWindow, parent: parentWindow, frames: window, document, location, history, navigator, console, performance,
    crypto, indexedDB, customElements, localStorage, sessionStorage, screen, visualViewport, clientInformation: navigator, opener: null,
    frameElement: above?.wrap(holderFrame) ?? null, name: frameName || '', status: '', isSecureContext: native.isTrusted(),
    crossOriginIsolated: native.mayShare(), origin: ownOrigin, screenX: 0, screenY: 0, screenLeft: 0, screenTop: 0
};
if(native.isTrusted()) {
    values.caches = new CacheStorage();
}

if(native.serviceState()) {
    Object.assign(classes, serviceClasses);
    define(navigator, { get serviceWorker() { return serviceContainer; } });
    applyServices(native.serviceState());
}

for(const [name, value] of [...Object.entries(functions), ...Object.entries(classes), ...Object.entries(values)]) {
    const enumerable = !(name in classes);
    Object.defineProperty(window, name, { value, writable: true, configurable: true, enumerable });
}

Object.defineProperty(window, 'closed', {
    get: () => isClosed || Boolean(above) && !window.frameElement?.isConnected,
    enumerable: true,
    configurable: true
});
Object.defineProperty(window, 'location', {
    get: () => location,
    set(value) { location.href = value; },
    enumerable: true
});
Object.defineProperty(window, Symbol.toStringTag, { value: 'Window', configurable: true });
Object.defineProperty(Document.prototype, 'readyState', { get: () => readyState, configurable: true });
for(const [name, value] of Object.entries({ ...classes, Window: window })) {
    if(typeof value === 'function' && value.prototype && !Object.hasOwn(value.prototype, Symbol.toStringTag)) {
        Object.defineProperty(value.prototype, Symbol.toStringTag, { value: name, configurable: true });
    }
}

const viewNumbers = { innerWidth: 0, innerHeight: 1, outerWidth: 0, outerHeight: 1, scrollX: 2, scrollY: 3, pageXOffset: 2, pageYOffset: 3, devicePixelRatio: 4 };
for(const [name, index] of Object.entries(viewNumbers)) {
    Object.defineProperty(window, name, {
        get: () => native.view()[index],
        set(value) { Object.defineProperty(window, name, { value, writable: true, configurable: true }); },
        configurable: true,
        enumerable: true
    });
}

const frameAt = (index) => document.getElementsByTagName('iframe')[index];
Object.defineProperty(window, 'length', {
    get: () => document.getElementsByTagName('iframe').length,
    set(value) { Object.defineProperty(window, 'length', { value, writable: true, configurable: true }); },
    configurable: true
});
for(let index = 0; index < 8; index++) {
    Object.defineProperty(window, index, { get: () => frameAt(index)?.contentWindow, configurable: true });
}

function Window() { throw new TypeError('Illegal constructor'); }
Object.defineProperty(Window, Symbol.hasInstance, { value: (value) => value === window });
Object.defineProperty(window, 'Window', { value: Window, writable: true, configurable: true });
handlerProperties(window, [...eventNames, ...windowEventNames]);

function focusMoved(old, next) {
    if(old === next) {
        return;
    }

    const [from, to] = [wrap(old), wrap(next)];
    if(from) {
        from.dispatchEvent(new FocusEvent('blur', { relatedTarget: to }));
        from.dispatchEvent(new FocusEvent('focusout', { bubbles: true, relatedTarget: to }));
    }

    if(to) {
        to.dispatchEvent(new FocusEvent('focus', { relatedTarget: from }));
        to.dispatchEvent(new FocusEvent('focusin', { bubbles: true, relatedTarget: from }));
    }
}

function runFrame() {
    const due = [...frames.values()];
    frames.clear();
    const time = now();
    due.forEach((handler) => attempt(() => handler(time)));
    const [resizes, others] = [[], []];
    watchers.forEach((watcher) => (watcher instanceof ResizeObserver ? resizes : others).push(watcher));
    [...resizes, ...others].forEach((watcher) => watcher.check());

    return watchers.size > 0;
}

function holdTrees(roots) {
    return roots.map((ids) => {
        const known = ids.map((id) => nodes.get(id)).filter(Boolean);
        known.forEach((node) => keep(node, '__group', known));
        ids.forEach((id) => nodes.delete(id));

        return { ids, trace: known.length ? new WeakRef(known[0]) : null };
    });
}

let lastPoint = null;

function noteMove(event) {
    if(!/move$/.test(event.type)) {
        return;
    }

    const point = [event.screenX, event.screenY];
    keep(event, '__moved', lastPoint ? [point[0] - lastPoint[0], point[1] - lastPoint[1]] : [0, 0]);
    lastPoint = event.type === 'mousemove' ? point : lastPoint;
}

let held = [];
const hooks = {
    shared, closing, ...linkHooks, ...dataHooks, ...streamHooks, ...serviceHooks,
    dispatch(id, name, type, detail) {
        const target = id ? wrap(id) : window;
        const init = JSON.parse(detail);
        for(const key of ['relatedTarget', 'submitter']) {
            if(key in init) {
                init[key] = wrap(init[key]);
            }
        }

        const event = new classes[name](type, { view: window, ...init });
        event.isTrusted = true;
        noteMove(event);
        const isAllowed = target.dispatchEvent(event);
        if(isAllowed && type === 'click') {
            afterClick(event);
        }

        if(isAllowed && type === 'keydown' && event.key === 'Escape') {
            afterEscape();
        }

        return isAllowed;
    },
    ready(state) {
        readyState = state;
        document.dispatchEvent(new Event('readystatechange'));
        if(state === 'interactive') {
            document.dispatchEvent(new Event('DOMContentLoaded', { bubbles: true }));
            hearServices();
            return;
        }

        window.dispatchEvent(new Event('load'));
        window.dispatchEvent(new PageTransitionEvent('pageshow'));
    },
    frame(isPageScrolled, scrolled) {
        if(isPageScrolled) {
            document.dispatchEvent(new Event('scroll', { bubbles: true }));
        }

        scrolled.forEach((id) => wrap(id).dispatchEvent(new Event('scroll')));

        return runFrame();
    },
    focusMoved,
    reviewForm(id) { return HTMLFormElement.prototype.reportValidity.call(wrap(id)); },
    finishDialog(id, value) { wrap(id).closest('dialog')?.close(value); },
    fullscreen: fullscreenChanged,
    travel(isHash, oldURL, newURL) {
        window.dispatchEvent(new PopStateEvent('popstate', { state: history.state }));
        if(isHash) {
            window.dispatchEvent(new HashChangeEvent('hashchange', { oldURL, newURL }));
        }
    },
    resized() {
        window.dispatchEvent(new UIEvent('resize'));
        visualViewport.dispatchEvent(new Event('resize'));
        [...mediaLists].forEach((list) => list.check());
    },
    shown(isShown) {
        if(isShown !== shownState) {
            shownState = isShown;
            document.dispatchEvent(new Event('visibilitychange', { bubbles: true }));
        }
    },
    posted: messageArrived,
    hover(old, next, detail) {
        const init = { view: window, bubbles: true, cancelable: true, composed: true, ...JSON.parse(detail) };
        const [from, to] = [wrap(old), wrap(next)];
        const chain = (node) => node ? eventPath(node).filter((item) => isA(item, Element)) : [];
        const [before, after] = [chain(from), chain(to)];
        const tell = (node, name, relatedTarget, bubbles) => {
            const isPlain = name.startsWith('mouse');
            node.dispatchEvent(new (isPlain ? MouseEvent : PointerEvent)(name, { ...init, bubbles, relatedTarget }));
        };
        for(const kind of ['pointer', 'mouse']) {
            if(from !== to && from) {
                tell(from, kind + 'out', to, true);
                before.filter((node) => !after.includes(node)).forEach((node) => tell(node, kind + 'leave', to, false));
            }

            if(from !== to && to) {
                tell(to, kind + 'over', from, true);
                after.filter((node) => !before.includes(node)).reverse().forEach((node) => tell(node, kind + 'enter', from, false));
            }

            if(to) {
                tell(to, kind + 'move', null, true);
            }
        }
    },
    loosen(roots) {
        held = holdTrees(roots);
    },
    settle() {
        const gone = [];
        for(const { ids, trace } of held) {
            const known = trace && trace.deref();
            if(!known) {
                gone.push(...ids);
                continue;
            }

            for(const node of known.__group) {
                nodes.set(node.__id, node);
            }

            const group = known.__group;
            group.forEach((node) => { delete node.__group; });
        }

        held = [];

        return gone;
    }
};

const sharedKinds = [
    Request, Response, Headers, Blob, File, FormData, URLSearchParams, ReadableStream, ArrayBuffer, SharedBuffer, Map,
    Set, Date, RegExp, Error, ImageData, MessagePort, HTMLImageElement, HTMLVideoElement, URLPattern, Element, MediaSource
];
sharedKinds.forEach((kind, at) => shared.kinds.set(kind.prototype, at + 1));
shared.realms.set(home, {
    window, document, nodes, wrap, localStorage, sessionStorage, sendAcross, top: topWindow, origin: ownOrigin,
    receive: receiveAcross, insertBefore: Node.prototype.insertBefore, limited: (id) => innerWindow(wrap(id))
});

export { hooks };
