const wayTo = (place, target) => ({ send: ({ text, parts }, port) => native.post(place, text, parts, port, target) });

function postTo(place) {
    return (data, target, transfer) => {
        const wanted = typeof target === 'object' && target ? target.targetOrigin : target;
        post(wayTo(place, String(wanted ?? '/')), data, transfer || target?.transfer);
    };
}

const [frameDepth, frameName] = native.framing();
const framing = Boolean(frameDepth);

function outerWindow(place) {
    const go = (address) => native.navigateUp(String(address));
    const outer = {
        postMessage: postTo(place), closed: false, length: 1, opener: null, focus() {}, blur() {},
        location: { assign: go, replace: go, set href(address) { go(address); } }
    };
    Object.defineProperty(outer.location, 'toString', { value: () => '' });

    return new Proxy(outer, {
        get(target, key) {
            if(key === 'parent' || key === 'top') {
                return topWindow;
            }

            return key === 'self' || key === 'window' ? parentWindow : target[key];
        },
        set(target, key, value) {
            if(key === 'location') {
                go(value);
            }

            return true;
        }
    });
}

const parentWindow = above?.window ?? (framing ? outerWindow(-1) : window);
const topWindow = above?.top ?? (frameDepth > 1 ? outerWindow(-2) : parentWindow);

function innerWindow(frame) {
    const own = {
        postMessage: postTo(frame.__id), closed: false, length: 0, opener: null, parent: window, top: topWindow, name: frame.name,
        focus() {}, blur() {}
    };

    return new Proxy(own, {
        get: (target, key) => key === 'self' || key === 'window' ? shared.windows.get(frame.__id) : target[key],
        set(target, key, value) {
            if(key === 'location') {
                frame.src = String(value);
                return true;
            }

            target[key] = value;

            return true;
        }
    });
}

function frameRealm(frame) {
    return frame.isConnected ? shared.realms.get(native.enterFrame(frame.__id)) : null;
}

define(HTMLIFrameElement.prototype, {
    get contentWindow() {
        if(!this.isConnected) {
            return null;
        }

        const inside = frameRealm(this);
        if(inside) {
            return inside.window;
        }

        if(!shared.windows.has(this.__id)) {
            shared.windows.set(this.__id, native.makeWindow(innerWindow(this)));
        }

        return shared.windows.get(this.__id);
    },
    get contentDocument() { return frameRealm(this)?.document ?? null; },
    getSVGDocument() { return this.contentDocument; }
});

const ownOrigin = above?.origin ?? location.origin;

function isWanted(target) {
    const wanted = String((typeof target === 'object' && target ? target.targetOrigin : target) ?? '/');

    return wanted === '/' || wanted === '*' || new URL(wanted).origin === ownOrigin;
}

function sendAcross(tag, data, transfer) {
    const line = { send: ({ text, parts }, port) => shared.realms.get(tag)?.receive(text, parts, port, home) };
    post(line, data, transfer);
}

function receiveAcross(text, parts, port, from) {
    const sender = shared.realms.get(from);
    const copies = parts.map((part) => new Uint8Array(part).slice().buffer);
    const line = { send: ({ text, parts }, name) => sender.receive(text, parts, name, home) };
    setTimeout(() => arrive(line, window, text, copies, port, { origin: sender.origin, source: sender.window }), 0);
}

let isClosed = false;

function closing(stays) {
    shared.realms.delete(home);
    isClosed = true;
    [...observers].filter((observer) => observer.home === home).forEach((observer) => observers.delete(observer));
    if(shared.aimed.get(holderFrame) !== home) {
        return;
    }

    const isHeld = stays && above && shared.realms.get(holderFrame >>> 26) === above;
    if(isHeld) {
        native.aimWindow(window, above.limited(holderFrame));
        return;
    }

    shared.aimed.delete(holderFrame);
    shared.windows.delete(holderFrame);
}

function messageArrived(id, text, parts, port, origin) {
    const source = id ? wrap(id).contentWindow : parentWindow;
    const line = wayTo(id || -1, origin === 'null' ? '*' : origin);
    arrive(line, window, text, parts, port, { origin, source: id === 0 && !framing ? null : source });
}
