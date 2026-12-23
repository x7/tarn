const shared = native.shared ?? { realms: new Map(), windows: new Map(), aimed: new Map(), kinds: new WeakMap(), observers: new Set() };
const home = native.home();
const homeRoot = home * 2 ** 26 + 1;
const holderFrame = native.shared ? native.holder() : 0;
const above = shared.realms.get(holderFrame >>> 26);
const realmOf = (id) => shared.realms.get(id >>> 26);
const isForeign = (node) => node.__id >>> 26 !== home;
const isNode = (value) => value instanceof Node || typeof value?.__id === 'number' && realmOf(value.__id) !== undefined;

function isA(value, kind) {
    if(value instanceof kind) {
        return true;
    }

    const wanted = shared.realms.size > 1 && value && typeof value === 'object' && shared.kinds.get(kind.prototype);
    for(let step = wanted && Object.getPrototypeOf(value); step; step = Object.getPrototypeOf(step)) {
        if(shared.kinds.get(step) === wanted) {
            return true;
        }
    }

    return false;
}

if(above) {
    const known = shared.windows.get(holderFrame);
    if(known) {
        native.aimWindow(known, globalThis);
    }

    const own = known ?? native.makeWindow(globalThis);
    shared.windows.set(holderFrame, own);
    shared.aimed.set(holderFrame, home);
    native.becomeWindow(own);
}

function adopt(node) {
    if(!isForeign(node)) {
        return node;
    }

    const { nodes: known } = realmOf(node.__id);
    const names = native.adopt(node.__id);
    for(let at = 0; at < names.length; at += 2) {
        const moved = known.get(names[at]);
        known.delete(names[at]);
        if(moved) {
            moved.__id = names[at + 1];
            nodes.set(moved.__id, moved);
            Object.setPrototypeOf(moved, prototypeFor(classFor(moved.__id)));
        }
    }

    return node;
}
