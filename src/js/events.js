const listeners = Symbol.for('tarn.listeners');
const handlers = Symbol.for('tarn.handlers');
const started = Date.now();
const window = globalThis.globalThis;
const now = () => native.clock();
const urlParts = ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin', 'username', 'password'];

function keep(target, name, value) {
    Object.defineProperty(target, name, { value, configurable: true, writable: true });

    return value;
}

function define(target, members) {
    for(const [name, details] of Object.entries(Object.getOwnPropertyDescriptors(members))) {
        Object.defineProperty(target, name, { ...details, configurable: true });
    }
}

function report(error) {
    native.log('uncaught ' + error + '\n' + (error && error.stack || ''));
    if(report.busy || typeof ErrorEvent === 'undefined') {
        return;
    }

    report.busy = true;
    const message = 'Uncaught ' + error;
    const event = new ErrorEvent('error', { message, error, filename: '', lineno: 0, colno: 0, cancelable: true });
    if(window.dispatchEvent(event)) {
        native.fail?.(message);
    }

    report.busy = false;
}

function attempt(run) {
    try {
        return run();
    } catch(error) {
        report(error);
    }
}

function listenerOptions(options) {
    if(typeof options === 'object' && options) {
        return { capture: !!options.capture, once: !!options.once, passive: !!options.passive, signal: options.signal };
    }

    return { capture: !!options, once: false, passive: false };
}

class EventTarget {
    addEventListener(type, handler, options) {
        const settings = listenerOptions(options);
        if(!handler || settings.signal && settings.signal.aborted) {
            return;
        }

        const target = this ?? window;
        const known = target[listeners] || (target[listeners] = []);
        const isSame = (entry) => entry.type === type && entry.handler === handler && entry.capture === settings.capture;
        if(known.some(isSame)) {
            return;
        }

        known.push({ type: String(type), handler, ...settings });
        if(settings.signal) {
            settings.signal.addEventListener('abort', () => target.removeEventListener(type, handler, settings.capture));
        }
    }

    removeEventListener(type, handler, options) {
        const target = this ?? window;
        const { capture } = listenerOptions(options);
        const isSame = (entry) => entry.type === type && entry.handler === handler && entry.capture === capture;
        const found = (target[listeners] || []).find(isSame);
        if(found) {
            found.removed = true;
            target[listeners] = target[listeners].filter((entry) => entry !== found);
        }
    }

    dispatchEvent(event) {
        const target = this ?? window;
        const steps = eventSteps(target, event);
        const set = (name, value) => Object.defineProperty(event, name, { value, configurable: true, writable: true });
        const visit = (step, capture) => {
            const isTarget = step.node === step.target || steps.length === 1;
            if(!isTarget && !capture && !event.bubbles) {
                return;
            }

            set('target', step.target);
            set('srcElement', step.target);
            if(step.related) {
                set('relatedTarget', step.related);
            }

            event.eventPhase = isTarget ? 2 : capture ? 1 : 3;
            deliver(step.node, event, capture);
        };
        set('path', steps.map((step) => step.node));
        event.dispatching = true;
        steps.toReversed().forEach((step) => visit(step, true));
        steps.forEach((step) => visit(step, false));
        set('target', steps.at(-1).target);
        event.eventPhase = 0;
        event.currentTarget = null;
        event.dispatching = false;
        event.stopped = false;
        event.stoppedNow = false;

        return !event.defaultPrevented;
    }
}

function eventSteps(target, event) {
    if(!(target instanceof Node) || !native.hasShadows()) {
        const seen = target === window && event.type === 'load' ? document : target;

        return eventPath(target, event.type).map((node) => ({ node, target: seen }));
    }

    const related = event.relatedTarget instanceof Node ? event.relatedTarget.__id : 0;
    const steps = native.eventPath(target.__id, !!event.composed, related).map(([node, seen, other]) => {
        return { node: wrap(node), target: wrap(seen), related: wrap(other) };
    });
    const last = steps.at(-1);
    if(last && last.node === document && event.type !== 'load') {
        steps.push({ ...last, node: window });
    }

    return steps.length ? steps : [{ node: target, target }];
}

function eventPath(target, type) {
    const path = [target];
    let node = target instanceof Node ? target.parentNode : null;
    while(node) {
        path.push(node);
        node = node.parentNode;
    }

    if(path[path.length - 1] === document && type !== 'load') {
        path.push(window);
    }

    return path;
}

function call(target, handler, event) {
    attempt(() => {
        const run = typeof handler === 'function' ? handler : handler.handleEvent;
        if(typeof run === 'function') {
            run.call(typeof handler === 'function' ? target : handler, event);
        }
    });
}

function compileHandler(target, type) {
    const isBody = target instanceof HTMLBodyElement && bodyEvents.includes(type);
    const element = target === window && bodyEvents.includes(type) ? document.body : target;
    const source = isA(element, Element) && !isBody ? element.getAttribute('on' + type) : null;
    if(!source) {
        return null;
    }

    const known = target[handlers] || (target[handlers] = {});
    if(!known[type] || known[type].source !== source) {
        const run = attempt(() => new Function('event', 'with(this) {' + source + '\n}'));
        known[type] = { source, run };
    }

    return known[type].run;
}

function inlineHandler(target, type) {
    const assigned = target['__on' + type];
    if(assigned !== undefined) {
        return assigned;
    }

    return compileHandler(target, type) || null;
}

function runInline(target, event) {
    const inline = inlineHandler(target, event.type);
    if(!inline) {
        return;
    }

    attempt(() => {
        const isError = event.type === 'error' && target === window;
        const result = isError
            ? inline.call(target, event.message, event.filename, event.lineno, event.colno, event.error)
            : inline.call(target, event);
        if(result === false || isError && result === true) {
            event.preventDefault();
        }
    });
}

function deliver(target, event, capture) {
    if(event.stopped) {
        return;
    }

    event.currentTarget = target;
    if(!capture) {
        runInline(target, event);
    }

    for(const entry of (target[listeners] || []).slice()) {
        if(event.stoppedNow) {
            return;
        }

        if(entry.removed || entry.type !== event.type || entry.capture !== capture) {
            continue;
        }

        if(entry.once) {
            target.removeEventListener(entry.type, entry.handler, entry.capture);
        }

        call(target, entry.handler, event);
    }
}

function handlerProperties(prototype, names) {
    for(const name of names) {
        Object.defineProperty(prototype, 'on' + name, {
            get() {
                return inlineHandler(this, name);
            },
            set(value) {
                Object.defineProperty(this, '__on' + name, { value: value || null, configurable: true, writable: true });
            },
            configurable: true,
            enumerable: true
        });
    }
}

const eventNames = [
    'abort', 'animationend', 'animationiteration', 'animationstart', 'auxclick', 'beforeinput', 'blur', 'cancel', 'canplay',
    'canplaythrough', 'change', 'click', 'close', 'contextmenu', 'copy', 'cut', 'dblclick', 'drag', 'dragend', 'dragenter',
    'dragleave', 'dragover', 'dragstart', 'drop', 'durationchange', 'emptied', 'ended', 'error', 'focus', 'focusin', 'focusout',
    'input', 'invalid', 'keydown', 'keypress', 'keyup', 'load', 'loadeddata', 'loadedmetadata', 'loadend', 'loadstart',
    'mousedown', 'mouseenter', 'mouseleave', 'mousemove', 'mouseout', 'mouseover', 'mouseup', 'mousewheel', 'paste', 'pause',
    'play', 'playing', 'pointercancel', 'pointerdown', 'pointerenter', 'pointerleave', 'pointermove', 'pointerout',
    'pointerover', 'pointerup', 'progress', 'ratechange', 'reset', 'resize', 'scroll', 'seeked', 'seeking', 'select', 'submit',
    'suspend', 'timeupdate', 'toggle', 'transitionend', 'volumechange', 'waiting', 'wheel'
];
const windowEventNames = [
    'beforeunload', 'hashchange', 'languagechange', 'message', 'offline', 'online', 'pagehide', 'pageshow', 'popstate',
    'rejectionhandled', 'storage', 'unhandledrejection', 'unload'
];

const bodyEvents = [...windowEventNames, 'blur', 'error', 'focus', 'load', 'resize', 'scroll'];

class Event {
    constructor(type, init) {
        this.type = String(type);
        this.bubbles = false;
        this.cancelable = false;
        this.composed = false;
        this.defaultPrevented = false;
        this.eventPhase = 0;
        this.target = null;
        this.currentTarget = null;
        this.isTrusted = false;
        this.timeStamp = now();
        this.fill(init);
    }

    fill(init) {
        for(const name in init) {
            this[name] = init[name];
        }
    }

    preventDefault() {
        if(this.cancelable) {
            this.defaultPrevented = true;
        }
    }

    stopPropagation() {
        this.stopped = true;
    }

    stopImmediatePropagation() {
        this.stopped = true;
        this.stoppedNow = true;
    }

    composedPath() {
        return this.path ? this.path.slice() : [];
    }

    initEvent(type, bubbles, cancelable) {
        Object.assign(this, { type, bubbles: !!bubbles, cancelable: !!cancelable });
    }

    get returnValue() {
        return !this.defaultPrevented;
    }

    set returnValue(value) {
        if(value === false) {
            this.preventDefault();
        }
    }

    get cancelBubble() {
        return !!this.stopped;
    }

    set cancelBubble(value) {
        this.stopped = this.stopped || !!value;
    }
}

Object.assign(Event, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });

function eventClass(Parent, defaults) {
    return class extends Parent {
        fill(init) {
            super.fill({ ...defaults, ...init });
        }
    };
}

class CustomEvent extends eventClass(Event, { detail: null }) {
    initCustomEvent(type, bubbles, cancelable, detail) {
        this.initEvent(type, bubbles, cancelable);
        this.detail = detail;
    }
}

const modifiers = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
const place = { clientX: 0, clientY: 0, screenX: 0, screenY: 0, button: 0, buttons: 0, relatedTarget: null };
class UIEvent extends eventClass(Event, { detail: 0, view: null }) {}

class MouseEvent extends eventClass(UIEvent, { ...modifiers, ...place }) {
    get x() { return this.clientX; }
    get y() { return this.clientY; }
    get pageX() { return this.clientX + window.scrollX; }
    get pageY() { return this.clientY + window.scrollY; }
    get offsetX() { return this.clientX - (isA(this.target, Element) ? this.target.getBoundingClientRect().left : 0); }
    get offsetY() { return this.clientY - (isA(this.target, Element) ? this.target.getBoundingClientRect().top : 0); }
    get which() { return this.type.endsWith('move') ? 0 : this.button + 1; }
    getModifierState(name) { return !!this[{ Control: 'ctrlKey', Shift: 'shiftKey', Alt: 'altKey', Meta: 'metaKey' }[name]]; }
}

const contact = { pointerId: 1, width: 1, height: 1, pressure: 0, tiltX: 0, tiltY: 0, pointerType: 'mouse', isPrimary: true };
class PointerEvent extends eventClass(MouseEvent, contact) {}
class WheelEvent extends eventClass(MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 }) {}
class DragEvent extends eventClass(MouseEvent, { dataTransfer: null }) {}

const oldKeyCodes = {
    Backspace: 8, Tab: 9, Enter: 13, Shift: 16, Control: 17, Alt: 18, Escape: 27, ' ': 32, PageUp: 33, PageDown: 34, End: 35,
    Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Delete: 46
};
class KeyboardEvent extends eventClass(UIEvent, { ...modifiers, key: '', code: '', location: 0, repeat: false, isComposing: false }) {
    get keyCode() {
        const letter = this.key.length === 1 ? this.key.toUpperCase().charCodeAt(0) : 0;

        return this.type === 'keypress' ? this.key.charCodeAt(0) : oldKeyCodes[this.key] || letter;
    }

    get which() { return this.keyCode; }
    get charCode() { return this.type === 'keypress' ? this.key.charCodeAt(0) : 0; }
    getModifierState(name) { return !!this[{ Control: 'ctrlKey', Shift: 'shiftKey', Alt: 'altKey', Meta: 'metaKey' }[name]]; }
}

class FocusEvent extends eventClass(UIEvent, { relatedTarget: null }) {}
class InputEvent extends eventClass(UIEvent, { data: null, inputType: '', isComposing: false }) {}
class ErrorEvent extends eventClass(Event, { message: '', filename: '', lineno: 0, colno: 0, error: null }) {}
class MessageEvent extends eventClass(Event, { data: null, origin: '', lastEventId: '', source: null, ports: [] }) {}
class PopStateEvent extends eventClass(Event, { state: null }) {}
class HashChangeEvent extends eventClass(Event, { oldURL: '', newURL: '' }) {}
class PageTransitionEvent extends eventClass(Event, { persisted: false }) {}
class ProgressEvent extends eventClass(Event, { lengthComputable: false, loaded: 0, total: 0 }) {}
class SubmitEvent extends eventClass(Event, { submitter: null }) {}
class StorageEvent extends eventClass(Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null }) {}
class TransitionEvent extends eventClass(Event, { propertyName: '', elapsedTime: 0, pseudoElement: '' }) {}
class AnimationEvent extends eventClass(Event, { animationName: '', elapsedTime: 0, pseudoElement: '' }) {}
class ClipboardEvent extends eventClass(Event, { clipboardData: null }) {}
class PromiseRejectionEvent extends eventClass(Event, { promise: null, reason: undefined }) {}

const eventClasses = {
    Event, CustomEvent, UIEvent, MouseEvent, PointerEvent, WheelEvent, DragEvent, KeyboardEvent, FocusEvent, InputEvent,
    ErrorEvent, MessageEvent, PopStateEvent, HashChangeEvent, PageTransitionEvent, ProgressEvent, SubmitEvent, StorageEvent,
    TransitionEvent, AnimationEvent, ClipboardEvent, PromiseRejectionEvent
};

const errorCodes = {
    IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8,
    NotSupportedError: 9, InUseAttributeError: 10, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14,
    InvalidAccessError: 15, TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21,
    QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25
};

class DOMException extends Error {
    constructor(message, name) {
        super(message || '');
        Object.defineProperty(this, 'name', { value: name || 'Error', configurable: true });
    }

    get code() { return errorCodes[this.name] || 0; }
}

for(const [name, code] of Object.entries(errorCodes)) {
    const label = name.replace(/Error$/, '').replace(/(?<=[a-z])(?=[A-Z])/g, '_').toUpperCase() + '_ERR';
    DOMException[label] = code;
    DOMException.prototype[label] = code;
}

class AbortSignal extends EventTarget {
    constructor() {
        super();
        Object.assign(this, { aborted: false, reason: undefined });
    }

    throwIfAborted() {
        if(this.aborted) {
            throw this.reason;
        }
    }

    static abort(reason) {
        const control = new AbortController();
        control.abort(reason);

        return control.signal;
    }

    static timeout(delay) {
        const control = new AbortController();
        setTimeout(() => control.abort(new DOMException('The operation timed out', 'TimeoutError')), delay);

        return control.signal;
    }

    static any(signals) {
        const control = new AbortController();
        for(const signal of signals) {
            if(signal.aborted) {
                control.abort(signal.reason);
            }

            signal.addEventListener('abort', () => control.abort(signal.reason));
        }

        return control.signal;
    }
}

handlerProperties(AbortSignal.prototype, ['abort']);

class AbortController {
    constructor() {
        this.signal = new AbortSignal();
    }

    abort(reason) {
        if(this.signal.aborted) {
            return;
        }

        this.signal.aborted = true;
        this.signal.reason = reason === undefined ? new DOMException('The operation was aborted', 'AbortError') : reason;
        this.signal.dispatchEvent(new Event('abort'));
    }
}
