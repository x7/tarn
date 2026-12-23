const nodes = new Map();
const { observers } = shared;
const customs = new Map();
let upgrading = null;

function wrap(id) {
    if(!id) {
        return null;
    }

    const known = nodes.get(id);
    if(known) {
        return known;
    }

    if(id >>> 26 !== home) {
        return realmOf(id)?.wrap(id) ?? null;
    }

    const node = Object.create(prototypeFor(classFor(id)));
    Object.defineProperty(node, '__id', { value: id, writable: true });
    nodes.set(id, node);

    return node;
}

const lookups = new Map();

function withNames(prototype, find) {
    return new Proxy(Object.create(prototype), {
        get(target, name, self) {
            if(name in target || typeof name !== 'string') {
                return Reflect.get(target, name, self);
            }

            return find(self, name) ?? undefined;
        }
    });
}

function prototypeFor(Class) {
    if(Class !== HTMLFormElement) {
        return Class.prototype;
    }

    if(!lookups.has(Class)) {
        lookups.set(Class, withNames(Class.prototype, (form, name) => name.startsWith('__') ? null : form.elements.namedItem(name)));
    }

    return lookups.get(Class);
}

function classFor(id) {
    const plain = { 3: Text, 8: Comment, 9: Document, 11: DocumentFragment }[native.kind(id)];
    if(plain === DocumentFragment && native.shadowHost(id)) {
        return ShadowRoot;
    }

    if(plain) {
        return plain;
    }

    const space = native.space(id);
    if(space === 'http://www.w3.org/2000/svg') {
        return { svg: SVGSVGElement }[native.tag(id)] || SVGElement;
    }

    if(space !== 'http://www.w3.org/1999/xhtml') {
        return Element;
    }

    return tagClasses[native.tag(id)] || HTMLElement;
}

class NodeList extends Array {
    item(index) { return this[index] ?? null; }
    static get [Symbol.species]() { return Array; }
}

class HTMLCollection extends NodeList {
    namedItem(name) {
        const found = this.filter((node) => node.id === name || node.getAttribute('name') === name);

        return found.length > 1 && this.grouped ? RadioNodeList.from(found) : found[0] || null;
    }
}

class RadioNodeList extends NodeList {
    get value() { return this.find((node) => node.checked)?.value ?? ''; }

    set value(value) {
        const wanted = this.find((node) => node.value === String(value));
        if(wanted) {
            wanted.checked = true;
        }
    }
}

function live(query, grouped = false) {
    const list = new HTMLCollection();
    Object.defineProperty(list, 'grouped', { value: grouped });
    let seen = -1;
    const fresh = () => {
        const version = native.version();
        if(version !== seen) {
            seen = version;
            list.length = 0;
            query().forEach((id) => list.push(wrap(id)));
        }

        return list;
    };

    return new Proxy(list, {
        get(_, name) {
            const value = Reflect.get(fresh(), name);

            return value === undefined && typeof name === 'string' && !/^\d+$/.test(name) ? list.namedItem(name) ?? undefined : value;
        },
        has: (_, name) => Reflect.has(fresh(), name),
        ownKeys: () => Reflect.ownKeys(fresh()),
        getOwnPropertyDescriptor: (_, name) => Reflect.getOwnPropertyDescriptor(fresh(), name)
    });
}

const wrapAll = (ids) => NodeList.from(ids, wrap);
const collect = (ids) => HTMLCollection.from(ids, wrap);
const toNode = (value) => isNode(value) ? value : document.createTextNode(String(value));

function note(type, target, details) {
    let above = null;
    const isUnder = (other) => {
        above = above ?? new Set(native.lineage(target.__id));

        return above.has(other.__id);
    };

    for(const observer of observers) {
        observer.offer(type, target, details, isUnder);
    }
}

function noteChildren(target, added, removed) {
    if(observers.size && (added.length || removed.length)) {
        const around = { addedNodes: NodeList.from(added), removedNodes: NodeList.from(removed), previousSibling: null, nextSibling: null };
        note('childList', target, around);
    }
}

class MutationObserver {
    constructor(callback) {
        this.callback = callback;
        this.home = home;
        this.targets = [];
        this.records = [];
    }

    observe(target, options) {
        const settings = { ...options };
        settings.attributes = settings.attributes ?? !!(settings.attributeFilter || settings.attributeOldValue);
        settings.characterData = settings.characterData ?? !!settings.characterDataOldValue;
        this.targets = this.targets.filter((entry) => entry.target !== target);
        this.targets.push({ target, settings });
        observers.add(this);
    }

    disconnect() {
        this.targets = [];
        this.records = [];
        observers.delete(this);
    }

    takeRecords() {
        return this.records.splice(0);
    }

    offer(type, target, details, isUnder) {
        const wanted = this.targets.some((entry) => {
            const { settings } = entry;
            const names = type === 'attributes' && settings.attributeFilter;
            if(!settings[type] || names && !names.includes(details.attributeName)) {
                return false;
            }

            return entry.target === target || settings.subtree && isUnder(entry.target);
        });
        if(!wanted) {
            return;
        }

        const empty = { attributeName: null, oldValue: null, addedNodes: new NodeList(), removedNodes: new NodeList() };
        this.records.push({ type, target, ...empty, ...details });
        if(this.records.length === 1) {
            queueMicrotask(() => this.flush());
        }
    }

    flush() {
        const records = this.takeRecords();
        if(records.length) {
            attempt(() => this.callback.call(this, records, this));
        }
    }
}

class Node extends EventTarget {
    get nodeType() { return native.kind(this.__id); }
    get nodeName() { return { 3: '#text', 8: '#comment', 9: '#document', 11: '#document-fragment' }[this.nodeType] || this.tagName; }
    get ownerDocument() { const own = realmOf(this.__id)?.document ?? document; return this === own ? null : own; }
    get baseURI() { return native.base(); }
    get isConnected() { return native.connected(this.__id); }
    get parentNode() { return wrap(native.step(this.__id, 0)); }
    get parentElement() { const parent = this.parentNode; return isA(parent, Element) ? parent : null; }
    get firstChild() { return wrap(native.step(this.__id, 1)); }
    get lastChild() { return wrap(native.step(this.__id, 2)); }
    get nextSibling() { return wrap(native.step(this.__id, 3)); }
    get previousSibling() { return wrap(native.step(this.__id, 4)); }
    get childNodes() { return wrapAll(native.children(this.__id, false)); }
    get textContent() { return this.nodeType === 9 ? null : native.text(this.__id); }

    set textContent(value) {
        const removed = observers.size ? [...this.childNodes] : [];
        if(customs.size && this.isConnected) {
            [...this.childNodes].forEach(disconnectCustoms);
        }

        native.setText(this.__id, value == null ? '' : String(value));
        noteChildren(this, observers.size ? [...this.childNodes] : [], removed);
    }

    get nodeValue() { return this instanceof CharacterData ? this.data : null; }

    set nodeValue(value) {
        if(this instanceof CharacterData) {
            this.data = value;
        }
    }

    appendChild(child) {
        return this.insertBefore(child, null);
    }

    insertBefore(child, sibling) {
        if(isForeign(this)) {
            return realmOf(this.__id).insertBefore.call(this, child, sibling);
        }

        if(!isNode(child)) {
            throw new TypeError("Failed to execute 'insertBefore' on 'Node': parameter 1 is not of type 'Node'.");
        }

        if(child === sibling) {
            return child;
        }

        if(child !== this && child.contains(this) || child === this) {
            throw new DOMException('The new child element contains the parent.', 'HierarchyRequestError');
        }

        adopt(child);
        const added = child.nodeType === 11 ? [...child.childNodes] : [child];
        const old = observers.size && child.nodeType !== 11 ? child.parentNode : null;
        const wasConnected = customs.size && child.isConnected;
        if(old) {
            noteChildren(old, [], [child]);
        }

        native.insert(this.__id, child.__id, sibling ? sibling.__id : 0);
        noteChildren(this, added, []);
        if(wasConnected) {
            disconnectCustoms(child);
        }

        if(customs.size && this.isConnected) {
            added.forEach(connectCustoms);
        }

        native.runInserted();

        return child;
    }

    removeChild(child) {
        if(!child || child.parentNode !== this) {
            throw new DOMException('The node to be removed is not a child of this node.', 'NotFoundError');
        }

        const wasConnected = customs.size && child.isConnected;
        native.remove(child.__id);
        noteChildren(this, [], [child]);
        if(wasConnected) {
            disconnectCustoms(child);
        }

        return child;
    }

    replaceChild(child, old) {
        const next = old.nextSibling;
        this.removeChild(old);
        this.insertBefore(child, next === child ? child.nextSibling : next);

        return old;
    }

    cloneNode(deep) {
        const copy = wrap(native.clone(this.__id, !!deep));
        if(customs.size && !isInert(this)) {
            customTree(copy).forEach(upgrade);
        }

        return copy;
    }

    hasChildNodes() { return !!native.step(this.__id, 1); }
    isSameNode(other) { return this === other; }
    getRootNode(options) {
        const isWhole = options && options.composed;

        return isWhole && native.connected(this.__id) ? document : wrap(native.rootOf(this.__id));
    }

    isEqualNode(other) {
        const show = (node) => isA(node, Element) ? node.outerHTML : node.nodeName + native.text(node.__id);

        return other instanceof Node && show(this) === show(other);
    }

    normalize() {
        for(const child of this.childNodes) {
            const previous = child.previousSibling;
            if(child instanceof Text && previous instanceof Text) {
                previous.data += child.data;
                child.remove();
            }

            child.normalize();
        }
    }

    contains(other) {
        return !!other && native.contains(this.__id, other.__id);
    }

    compareDocumentPosition(other) {
        if(this === other) {
            return 0;
        }

        if(this.contains(other)) {
            return 20;
        }

        if(other.contains(this)) {
            return 10;
        }

        return native.isBefore(this.__id, other.__id) ? 4 : 2;
    }

    lookupNamespaceURI() { return 'http://www.w3.org/1999/xhtml'; }
}

const nodeKinds = {
    ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, CDATA_SECTION_NODE: 4, PROCESSING_INSTRUCTION_NODE: 7, COMMENT_NODE: 8,
    DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11, DOCUMENT_POSITION_DISCONNECTED: 1,
    DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8,
    DOCUMENT_POSITION_CONTAINED_BY: 16
};
Object.assign(Node, nodeKinds);
Object.assign(Node.prototype, nodeKinds);

const childMethods = {
    remove() {
        const parent = this.parentNode;
        if(parent) {
            parent.removeChild(this);
        }
    },
    before(...items) {
        const parent = this.parentNode;
        items.forEach((item) => parent && parent.insertBefore(toNode(item), this));
    },
    after(...items) {
        const parent = this.parentNode;
        const next = this.nextSibling;
        items.forEach((item) => parent && parent.insertBefore(toNode(item), next));
    },
    replaceWith(...items) {
        this.before(...items);
        this.remove();
    }
};

function siblingElement(node, direction) {
    let id = native.step(node.__id, direction);
    while(id && native.kind(id) !== 1) {
        id = native.step(id, direction);
    }

    return wrap(id);
}

const siblingGetters = {
    nextElementSibling: { get() { return siblingElement(this, 3); }, configurable: true },
    previousElementSibling: { get() { return siblingElement(this, 4); }, configurable: true }
};

class CharacterData extends Node {
    constructor(data, kind) {
        super();

        return wrap(kind === 8 ? native.createComment(String(data ?? '')) : native.createText(String(data ?? '')));
    }

    get assignedSlot() { return visibleSlot(this); }
    get data() { return native.text(this.__id); }

    set data(value) {
        const oldValue = this.data;
        native.setText(this.__id, value == null ? '' : String(value));
        note('characterData', this, { oldValue });
    }

    get textContent() { return this.data; }
    set textContent(value) { this.data = value; }
    get length() { return this.data.length; }
    substringData(start, count) { return this.data.substr(start, count); }
    appendData(text) { this.data += text; }
    insertData(start, text) { this.replaceData(start, 0, text); }
    deleteData(start, count) { this.replaceData(start, count, ''); }
    replaceData(start, count, text) { this.data = this.data.slice(0, start) + text + this.data.slice(start + count); }
}

class Text extends CharacterData {
    constructor(data) { super(data, 3); }
    get wholeText() { return this.data; }

    splitText(at) {
        const rest = document.createTextNode(this.data.slice(at));
        this.data = this.data.slice(0, at);
        if(this.parentNode) {
            this.parentNode.insertBefore(rest, this.nextSibling);
        }

        return rest;
    }
}

class Comment extends CharacterData {
    constructor(data) { super(data, 8); }
}

class CDATASection extends Text {}
class ProcessingInstruction extends CharacterData {}

Object.assign(CharacterData.prototype, childMethods);
Object.defineProperties(CharacterData.prototype, siblingGetters);

function checkSelector(selector) {
    if(!native.isSelector(selector)) {
        throw new DOMException("'" + selector + "' is not a valid selector.", 'SyntaxError');
    }
}

function select(node, selector, first) {
    const text = String(selector);
    const found = native.query(node.__id, text, first);
    if(!found.length) {
        checkSelector(text);
    }

    return found;
}

const parentMethods = {
    querySelector(selector) { return wrap(select(this, selector, true)[0]); },
    querySelectorAll(selector) { return wrapAll(select(this, selector, false)); },
    append(...items) { items.forEach((item) => this.appendChild(toNode(item))); },
    prepend(...items) {
        const first = this.firstChild;
        items.forEach((item) => this.insertBefore(toNode(item), first));
    },
    replaceChildren(...items) {
        this.textContent = '';
        this.append(...items);
    },
    getElementsByTagName(name) { return live(() => native.byTag(this.__id, String(name))); },
    getElementsByTagNameNS(space, name) { return this.getElementsByTagName(name); },
    getElementsByClassName(name) { return live(() => native.byClass(this.__id, String(name))); }
};
const parentGetters = {
    children: { get() { return live(() => native.children(this.__id, true)); }, configurable: true },
    firstElementChild: {
        get() {
            const first = native.step(this.__id, 1);

            return !first || native.kind(first) === 1 ? wrap(first) : siblingElement(wrap(first), 3);
        },
        configurable: true
    },
    lastElementChild: {
        get() {
            const last = native.step(this.__id, 2);

            return !last || native.kind(last) === 1 ? wrap(last) : siblingElement(wrap(last), 4);
        },
        configurable: true
    },
    childElementCount: { get() { return native.children(this.__id, true).length; }, configurable: true }
};

class DocumentType extends Node {
    remove() {}
}
const makeDoctype = (name, publicId = '', systemId = '') => {
    const parts = { name, publicId, systemId, nodeType: 10, nodeName: name, ownerDocument: document, parentNode: null };

    return Object.defineProperties(Object.create(DocumentType.prototype), Object.getOwnPropertyDescriptors(parts));
};

class DocumentFragment extends Node {
    constructor() {
        super();

        return wrap(native.createFragment());
    }

    getElementById(id) { return [...this.querySelectorAll('[id]')].find((node) => node.id === id) || null; }
    get innerHTML() { return native.html(this.__id, false); }
    set innerHTML(value) { fillMarkup(this, value); }
}

function fillMarkup(node, value) {
    const removed = observers.size ? [...node.childNodes] : [];
    const live = customs.size && node.isConnected;
    if(live) {
        [...node.childNodes].forEach(disconnectCustoms);
    }

    native.setHtml(node.__id, value == null ? '' : String(value));
    noteChildren(node, observers.size ? [...node.childNodes] : [], removed);
    if(live) {
        [...node.childNodes].forEach(connectCustoms);
        return;
    }

    if(customs.size && !isInert(node)) {
        customTree(node).forEach(upgrade);
    }
}

function visibleSlot(node) {
    const slot = wrap(native.slotOf(node.__id));

    return slot && slot.getRootNode().mode === 'open' ? slot : null;
}

const adopting = {
    get() { return this.__adopted || adoptSheets(this, []); },
    set(sheets) { adoptSheets(this, sheets); },
    configurable: true
};

function adoptSheets(root, sheets) {
    const refresh = () => native.adoptSheets(root.__id, [...root.__adopted].filter((sheet) => !sheet.disabled).map(sheetText));
    const list = new Proxy([...sheets], {
        set(target, name, value) {
            const hasWorked = Reflect.set(target, name, value);
            value instanceof CSSStyleSheet && value.adopters.add(refresh);
            refresh();

            return hasWorked;
        }
    });
    const had = root.__adopted ? root.__adopted.length : 0;
    keep(root, '__adopted', list);
    list.forEach((sheet) => sheet.adopters.add(refresh));
    if(had || list.length) {
        refresh();
    }

    return list;
}

class ShadowRoot extends DocumentFragment {
    get host() { return wrap(native.shadowHost(this.__id)); }
    get mode() { return native.isOpen(this.__id) ? 'open' : 'closed'; }
    get delegatesFocus() { return !!this.__delegates; }
    get slotAssignment() { return 'named'; }
    get clonable() { return false; }
    get serializable() { return false; }
    get styleSheets() { return sheetsIn(this); }
    get fullscreenElement() { return innerTarget(wrap(native.fullscreen()), this); }
    get pictureInPictureElement() { return null; }
    get pointerLockElement() { return null; }
    get activeElement() { return innerTarget(wrap(native.focused()), this); }
    elementFromPoint(x, y) { return innerTarget(wrap(native.elementAt(x, y)), this); }
    elementsFromPoint(x, y) { return pointChain(this.elementFromPoint(x, y)); }
    getSelection() { return window.getSelection(); }
    getAnimations() { return []; }
    setHTMLUnsafe(value) { this.innerHTML = value; }
    getHTML() { return this.innerHTML; }
    cloneNode() { throw new DOMException('A shadow root cannot be cloned.', 'NotSupportedError'); }
}

Object.defineProperty(ShadowRoot.prototype, 'adoptedStyleSheets', adopting);

function innerTarget(node, root) {
    let current = node;
    while(current && current.getRootNode() !== root) {
        const home = current.getRootNode();
        current = home instanceof ShadowRoot ? home.host : null;
    }

    return current;
}

const pointChain = (top) => top ? eventPath(top).filter((node) => isA(node, Element)) : [];
const sheetsIn = (root) => StyleSheetList.from([...root.querySelectorAll('style, link[rel~="stylesheet"]')].map((node) => node.sheet).filter(Boolean));

class StyleSheetList extends Array {
    item(index) { return this[index] ?? null; }
    static get [Symbol.species]() { return Array; }
}

class DOMTokenList {
    constructor(element, name) {
        Object.defineProperty(this, 'element', { value: element });
        Object.defineProperty(this, 'name', { value: name });
    }

    get items() { return (this.element.getAttribute(this.name) || '').split(/\s+/).filter(Boolean); }
    get value() { return this.element.getAttribute(this.name) || ''; }
    set value(text) { this.element.setAttribute(this.name, text); }
    get length() { return new Set(this.items).size; }
    item(index) { return this.items[index] ?? null; }
    contains(item) { return this.items.includes(String(item)); }
    toString() { return this.value; }
    forEach(run, self) { this.items.forEach((item, index) => run.call(self, item, index, this)); }
    keys() { return this.items.keys(); }
    values() { return this.items.values(); }
    entries() { return this.items.entries(); }
    [Symbol.iterator]() { return this.items[Symbol.iterator](); }

    write(items) {
        const text = [...new Set(items)].join(' ');
        if(text !== this.value) {
            this.value = text;
        }
    }

    add(...items) { this.write([...this.items, ...items.map(String)]); }

    remove(...items) {
        const gone = items.map(String);
        this.write(this.items.filter((item) => !gone.includes(item)));
    }

    toggle(item, force) {
        const on = force === undefined ? !this.contains(item) : !!force;
        (on ? this.add : this.remove).call(this, item);

        return on;
    }

    replace(old, item) {
        if(!this.contains(old)) {
            return false;
        }

        this.write(this.items.map((known) => known === old ? String(item) : known));

        return true;
    }

    supports() { return true; }
}

const dashed = (name) => name.startsWith('--') ? name : name.replace(/^(webkit|moz|ms)(?=[A-Z])/, '-$1').replace(/[A-Z]/g, (letter) => '-' + letter.toLowerCase());

function splitStyle(text) {
    const entries = new Map();
    for(const [, name, value] of text.matchAll(/\s*([\w-]+)\s*:((?:[^;"'(]|"[^"]*"|'[^']*'|\((?:[^()"']|"[^"]*"|'[^']*'|\([^()]*\))*\)|\()*)(?:;|$)/g)) {
        const trimmed = value.trim();
        entries.set(name.startsWith('--') ? name : name.toLowerCase(), trimmed);
    }

    return entries;
}

const styleMethods = {
    getPropertyValue(name) { return (this.read().get(dashed(String(name))) || '').replace(/\s*!important$/, ''); },
    getPropertyPriority(name) { return /!important$/.test(this.read().get(dashed(String(name))) || '') ? 'important' : ''; },
    setProperty(name, value, priority) { this.write(dashed(String(name)), value, priority); },
    removeProperty(name) {
        const old = styleMethods.getPropertyValue.call(this, name);
        this.write(dashed(String(name)), '');

        return old;
    },
    item(index) { return [...this.read().keys()][index] || ''; }
};

function styleProxy(target) {
    Object.setPrototypeOf(target, CSSStyleDeclaration.prototype);

    return new Proxy(target, {
        get(known, name) {
            if(typeof name === 'symbol') {
                return name === Symbol.iterator ? () => known.read().keys() : known[name];
            }

            if(name in styleMethods) {
                return styleMethods[name].bind(known);
            }

            if(name === 'cssText') {
                return known.text();
            }

            if(name === 'length') {
                return known.read().size;
            }

            if(/^\d+$/.test(name)) {
                return styleMethods.item.call(known, Number(name)) || undefined;
            }

            const property = name === 'cssFloat' ? 'float' : dashed(name);
            const value = styleMethods.getPropertyValue.call(known, property);

            return value || native.knowsProperty(property) ? value : known[name];
        },
        set(known, name, value) {
            if(name === 'cssText') {
                known.replace(String(value));
                return true;
            }

            known.write(name === 'cssFloat' ? 'float' : dashed(String(name)), value);

            return true;
        },
        has: (known, name) => typeof name === 'string' && (name in styleMethods || name === 'cssText' || native.knowsProperty(dashed(name)))
    });
}

class CSSStyleDeclaration {}

const styleOf = (element) => textStyle(() => element.getAttribute('style') || '', (text) => element.setAttribute('style', text));

function textStyle(show, replace) {
    return styleProxy({
        text: show,
        read: () => splitStyle(show()),
        replace,
        write(name, value, priority) {
            const style = splitStyle(show());
            const text = value == null ? '' : String(value).trim();
            if(text && !native.isDeclaration(name, text.replace(/\s*!important$/, ''))) {
                return;
            }

            if(!text && !style.has(name)) {
                return;
            }

            style.delete(name);
            if(text) {
                style.set(name, priority ? text + ' !important' : text);
            }

            replace([...style].map(([key, item]) => key + ': ' + item + ';').join(' '));
        }
    });
}

class DOMRect {
    constructor(x = 0, y = 0, width = 0, height = 0) {
        Object.assign(this, { x, y, width, height });
    }

    get left() { return Math.min(this.x, this.x + this.width); }
    get top() { return Math.min(this.y, this.y + this.height); }
    get right() { return Math.max(this.x, this.x + this.width); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    static fromRect(other) { return new DOMRect(other.x, other.y, other.width, other.height); }

    toJSON() {
        const { x, y, width, height, left, top, right, bottom } = this;

        return { x, y, width, height, left, top, right, bottom };
    }
}

class Attr {
    constructor(element, name) {
        Object.assign(this, { ownerElement: element, name, nodeName: name, localName: name, specified: true, nodeType: 2, namespaceURI: null });
    }

    get value() { return this.ownerElement ? this.ownerElement.getAttribute(this.name) : this.stored || ''; }

    set value(text) {
        this.stored = text;
        if(this.ownerElement) {
            this.ownerElement.setAttribute(this.name, text);
        }
    }

    get nodeValue() { return this.value; }
    get textContent() { return this.value; }
}

class NamedNodeMap extends Array {
    getNamedItem(name) { return this.find((entry) => entry.name === name) || null; }
    item(index) { return this[index] ?? null; }
    static get [Symbol.species]() { return Array; }
}

class Element extends Node {
    get tagName() {
        const name = native.tag(this.__id);
        const prefix = native.prefix(this.__id);
        const whole = prefix ? prefix + ':' + name : name;

        return native.space(this.__id) === 'http://www.w3.org/1999/xhtml' ? whole.toUpperCase() : whole;
    }

    get localName() { return native.tag(this.__id); }
    get prefix() { return native.prefix(this.__id) || null; }
    get namespaceURI() { return native.space(this.__id) || null; }
    get innerHTML() { return native.html(this.__id, false); }

    set innerHTML(value) { fillMarkup(this, value); }
    get assignedSlot() { return visibleSlot(this); }
    get shadowRoot() { const root = native.shadow(this.__id); return native.isOpen(root) ? wrap(root) : null; }

    get outerHTML() { return native.html(this.__id, true); }
    set outerHTML(value) { this.insertAdjacentHTML('beforebegin', value); this.remove(); }
    get id() { return this.getAttribute('id') || ''; }
    set id(value) { this.setAttribute('id', value); }
    get slot() { return this.getAttribute('slot') || ''; }
    set slot(value) { this.setAttribute('slot', value); }
    get classList() { return this.__classes || keep(this, '__classes', new DOMTokenList(this, 'class')); }
    set classList(value) { this.setAttribute('class', value); }
    get className() { return this.getAttribute('class') || ''; }
    set className(value) { this.setAttribute('class', value); }
    get attributes() { return NamedNodeMap.from(native.attributes(this.__id), (name) => new Attr(this, name)); }
    getAttributeNames() { return native.attributes(this.__id); }
    getAttribute(name) { return native.attribute(this.__id, attributeName(this, name)) ?? null; }
    getAttributeNS(space, name) { return this.getAttribute(name); }
    hasAttribute(name) { return this.getAttribute(name) !== null; }
    hasAttributeNS(space, name) { return this.hasAttribute(name); }
    hasAttributes() { return native.attributes(this.__id).length > 0; }
    setAttributeNS(space, name, value) { this.setAttribute(name, value); }
    removeAttributeNS(space, name) { this.removeAttribute(name); }
    getAttributeNode(name) { return this.hasAttribute(name) ? new Attr(this, String(name)) : null; }
    setAttributeNode(attribute) { this.setAttribute(attribute.name, attribute.value); }

    setAttribute(name, value) {
        const key = attributeName(this, name);
        if(!/^[^\s"'<>/=]+$/.test(key)) {
            throw new DOMException("'" + name + "' is not a valid attribute name.", 'InvalidCharacterError');
        }

        this.changeAttribute(key, String(value));
    }

    removeAttribute(name) {
        const key = attributeName(this, name);
        if(native.attribute(this.__id, key) != null) {
            this.changeAttribute(key, null);
        }
    }

    changeAttribute(name, value) {
        const watched = observers.size || customs.size;
        const oldValue = watched ? this.getAttribute(name) : null;
        if(value === null) {
            native.removeAttribute(this.__id, name);
        }

        if(value !== null) {
            native.setAttribute(this.__id, name, value);
        }

        if(!watched) {
            return;
        }

        note('attributes', this, { attributeName: name, oldValue });
        const names = this.__custom && this.constructor.observedAttributes;
        if(names && names.includes(name) && this.attributeChangedCallback) {
            attempt(() => this.attributeChangedCallback(name, oldValue, value, null));
        }
    }

    toggleAttribute(name, force) {
        const on = force === undefined ? !this.hasAttribute(name) : !!force;
        if(on && !this.hasAttribute(name)) {
            this.setAttribute(name, '');
        }

        if(!on) {
            this.removeAttribute(name);
        }

        return on;
    }

    matches(selector) {
        const found = native.matches(this.__id, String(selector));
        if(!found) {
            checkSelector(String(selector));
        }

        return found;
    }

    closest(selector) {
        const found = native.closest(this.__id, String(selector));
        if(!found) {
            checkSelector(String(selector));
        }

        return wrap(found);
    }

    insertAdjacentElement(where, element) {
        const spots = {
            beforebegin: () => this.parentNode && this.parentNode.insertBefore(element, this),
            afterbegin: () => this.insertBefore(element, this.firstChild),
            beforeend: () => this.appendChild(element),
            afterend: () => this.parentNode && this.parentNode.insertBefore(element, this.nextSibling)
        };

        return spots[where.toLowerCase()]();
    }

    insertAdjacentText(where, text) { this.insertAdjacentElement(where, document.createTextNode(text)); }

    insertAdjacentHTML(where, html) {
        const outside = /^(beforebegin|afterend)$/i.test(where);
        const context = outside && this.parentElement ? this.parentElement : this;
        const holder = document.createElement(context.localName);
        native.setHtml(holder.__id, String(html));
        const fragment = document.createDocumentFragment();
        fragment.append(...holder.childNodes);
        this.insertAdjacentElement(where, fragment);
    }

    getBoundingClientRect() { return new DOMRect(...native.rect(this.__id)); }
    getClientRects() { return native.hasBox(this.__id) ? NodeList.of(this.getBoundingClientRect()) : new NodeList(); }
    checkVisibility() { return native.hasBox(this.__id); }
    get clientWidth() { return native.metrics(this.__id)[0]; }
    get clientHeight() { return native.metrics(this.__id)[1]; }
    get scrollWidth() { return native.metrics(this.__id)[2]; }
    get scrollHeight() { return native.metrics(this.__id)[3]; }
    get scrollLeft() { return native.metrics(this.__id)[4]; }
    set scrollLeft(value) { this.scrollTo(Number(value) || 0, this.scrollTop); }
    get scrollTop() { return native.metrics(this.__id)[5]; }
    set scrollTop(value) { this.scrollTo(this.scrollLeft, Number(value) || 0); }
    get clientLeft() { return native.metrics(this.__id)[6]; }
    get clientTop() { return native.metrics(this.__id)[7]; }

    scrollIntoView(how = true) {
        const { block = 'start', inline = 'nearest' } = typeof how === 'object' && how ? how : { block: how === false ? 'end' : 'start' };
        native.reveal(this.__id, String(block), String(inline));
    }

    scrollTo(x, y) {
        const [left, top] = scrollTarget(x, y, this.scrollLeft, this.scrollTop);
        native.scrollBox(this.__id, left, top);
    }

    scroll(x, y) { this.scrollTo(x, y); }

    scrollBy(x, y) {
        const [left, top] = scrollTarget(x, y, 0, 0);
        this.scrollTo(this.scrollLeft + left, this.scrollTop + top);
    }

    attachShadow(options) {
        if(!options || !/^(open|closed)$/.test(options.mode)) {
            throw new TypeError("Failed to execute 'attachShadow' on 'Element': a mode of 'open' or 'closed' is required.");
        }

        const declared = native.shadow(this.__id);
        const id = native.attachShadow(this.__id, options.mode === 'open');
        if(!id && (!declared || wrap(declared).__claimed)) {
            throw new DOMException('Shadow root cannot be created on a host which already hosts a shadow tree.', 'NotSupportedError');
        }

        const root = wrap(id || declared);
        if(!id) {
            root.textContent = '';
        }

        keep(root, '__delegates', !!options.delegatesFocus);

        return keep(root, '__claimed', true) && root;
    }

    animate(frames, options) { return new Animation(new KeyframeEffect(this, frames, options)).begin(); }
    getAnimations() { return [...this.__motions || []]; }
    setPointerCapture() {}
    releasePointerCapture() {}
    hasPointerCapture() { return false; }
    requestFullscreen() {
        return fullscreenTurn(() => {
            if(!native.askFullscreen(this.__id)) {
                queueMicrotask(() => fullscreenChanged(0));
            }
        });
    }
}

Object.assign(Element.prototype, { webkitMatchesSelector: Element.prototype.matches });

for(const target of [Element, DocumentFragment]) {
    Object.assign(target.prototype, parentMethods);
    Object.defineProperties(target.prototype, parentGetters);
}

Object.assign(Element.prototype, childMethods);
Object.defineProperties(Element.prototype, siblingGetters);

function attributeName(element, name) {
    const text = String(name);

    return element instanceof HTMLElement ? text.toLowerCase() : text;
}

function scrollTarget(x, y, left, top) {
    if(typeof x === 'object' && x) {
        return [Number(x.left ?? left), Number(x.top ?? top)];
    }

    return [Number(x) || 0, Number(y) || 0];
}

const cssName = (name) => {
    const known = { cssFloat: 'float', cssOffset: 'offset' };

    return known[name] || (name.startsWith('--') ? name : name.replace(/[A-Z]/g, (letter) => '-' + letter.toLowerCase()));
};

function frameList(frames) {
    if(!frames) {
        return [];
    }

    if(typeof frames[Symbol.iterator] === 'function') {
        return [...frames].map((frame) => ({ ...frame }));
    }

    const special = ['offset', 'easing', 'composite'];
    const names = Object.keys(frames).filter((name) => !special.includes(name));
    const list = [];
    for(const name of names) {
        const values = [frames[name]].flat();
        values.forEach((value, idx) => list.push({ [name]: value, offset: values.length > 1 ? idx / (values.length - 1) : 1 }));
    }

    if(typeof frames.easing === 'string') {
        list.forEach((frame) => frame.easing = frames.easing);
    }

    return list;
}

class KeyframeEffect {
    constructor(target, frames, options = {}) {
        const timing = typeof options === 'number' ? { duration: options } : options || {};
        this.target = target;
        this.timing = { delay: 0, endDelay: 0, fill: 'none', iterations: 1, direction: 'normal', easing: 'linear', ...timing };
        this.timing.duration = Number(this.timing.duration) || 0;
        this.setKeyframes(frames);
    }

    get length() { return this.timing.delay + this.timing.duration * this.timing.iterations + this.timing.endDelay; }
    getKeyframes() { return this.frames.map((frame) => ({ ...frame })); }
    setKeyframes(frames) { this.frames = frameList(frames); }
    getTiming() { return { ...this.timing }; }
    updateTiming(timing) { Object.assign(this.timing, timing); }

    getComputedTiming() {
        return { ...this.timing, activeDuration: this.timing.duration * this.timing.iterations, endTime: this.length, progress: null };
    }

    rule(name) {
        const last = this.frames.length - 1;
        const text = this.frames.map((frame, idx) => {
            const { offset, easing, composite, computedOffset, ...values } = frame;
            const at = offset ?? (last > 0 ? idx / last : 1);
            const lines = Object.entries(values).map(([key, value]) => cssName(key) + ':' + value);
            if(easing) {
                lines.push('animation-timing-function:' + easing);
            }

            return at * 100 + '%{' + lines.join(';') + '}';
        });

        return '@keyframes ' + name + '{' + text.join('') + '}';
    }
}

let motionCount = 0;

class Animation extends EventTarget {
    constructor(effect) {
        super();
        Object.assign(this, { effect, id: effect?.timing.id || '', playState: 'idle', playbackRate: 1, pending: false, startTime: null });
        this.ready = Promise.resolve(this);
        this.renew();
    }

    renew() {
        this.finished = new Promise((resolve) => keep(this, '__settle', resolve));
    }

    get currentTime() {
        if(this.playState === 'finished') {
            return this.effect.length;
        }

        return this.playState === 'idle' ? null : this.__held ?? (performance.now() - this.startTime) * this.playbackRate;
    }

    set currentTime(time) {
        if(time >= this.effect.length) {
            this.finish();
            return;
        }

        this.startTime = performance.now() - time;
        this.begin(time);
    }

    begin(from = 0) {
        const { target } = this.effect || {};
        this.stop();
        if(!target) {
            return this;
        }

        this.startTime = performance.now() - from;
        this.playState = 'running';
        keep(this, '__held', null);
        keep(this, '__name', 'tarn-motion-' + ++motionCount);
        const sheet = document.createElement('style');
        sheet.textContent = this.effect.rule(this.__name);
        document.head.append(sheet);
        keep(this, '__sheet', sheet);
        const list = target.__motions || keep(target, '__motions', new Set());
        list.add(this);
        this.show(from);
        const rest = (this.effect.length - from) / Math.abs(this.playbackRate || 1);
        if(Number.isFinite(rest)) {
            keep(this, '__timer', setTimeout(() => this.finish(), rest));
        }

        return this;
    }

    show(from = 0) {
        const { target } = this.effect;
        const parts = [...target.__motions].map((motion) => motion.css(motion === this ? from : 0));
        target.style.animation = parts.join(', ');
    }

    css(from) {
        const { duration, delay, easing, iterations, direction, fill } = this.effect.timing;
        const speed = Math.abs(this.playbackRate || 1);
        const times = iterations === Infinity ? 'infinite' : iterations;
        const facing = this.playbackRate < 0 ? 'reverse' : direction;
        const state = this.playState === 'paused' ? 'paused' : 'running';

        return [duration / speed + 'ms', easing, (delay - from) / speed + 'ms', times, facing, fill === 'auto' ? 'none' : fill, state, this.__name].join(' ');
    }

    stop() {
        clearTimeout(this.__timer);
        const motions = this.effect?.target?.__motions;
        if(!motions?.delete(this)) {
            return;
        }

        this.__sheet.remove();
        if(motions.size) {
            [...motions][0].show();
            return;
        }

        this.effect.target.style.animation = '';
    }

    play() {
        if(this.playState === 'paused') {
            const held = this.__held;
            this.begin(held);
        }

        if(this.playState !== 'running') {
            this.renew();
            this.begin();
        }
    }

    pause() {
        if(this.playState !== 'running') {
            return;
        }

        keep(this, '__held', this.currentTime);
        this.playState = 'paused';
        clearTimeout(this.__timer);
        this.show(this.__held);
    }

    finish() {
        const holds = ['forwards', 'both'].includes(this.effect.timing.fill);
        clearTimeout(this.__timer);
        this.playState = 'finished';
        if(!holds) {
            this.stop();
        }

        this.__settle(this);
        this.dispatchEvent(Object.assign(new Event('finish'), { currentTime: this.currentTime }));
    }

    cancel() {
        this.stop();
        if(this.playState === 'idle') {
            return;
        }

        this.playState = 'idle';
        this.renew();
        this.dispatchEvent(new Event('cancel'));
    }

    reverse() {
        this.updatePlaybackRate(-this.playbackRate);
        this.begin();
    }

    updatePlaybackRate(rate) { this.playbackRate = rate; }
    persist() {}

    commitStyles() {
        const { target, frames } = this.effect;
        const { offset, easing, composite, ...values } = frames.at(-1) || {};
        Object.entries(values).forEach(([key, value]) => target.style.setProperty(cssName(key), String(value)));
    }
}

handlerProperties(Animation.prototype, ['finish', 'cancel', 'remove']);

function customTree(node) {
    return node instanceof Node ? native.customs(node.__id).map(wrap).filter((item) => customs.has(item.localName)) : [];
}

const inertRoots = new WeakSet();

function isInert(node) {
    const root = node.getRootNode();

    return inertRoots.has(root) || root instanceof HTMLTemplateElement || root.nodeType === 9 && root !== document;
}

function connectCustoms(node) {
    for(const element of customTree(node)) {
        upgrade(element);
        if(element.isConnected && element.connectedCallback) {
            attempt(() => element.connectedCallback());
        }
    }
}

function disconnectCustoms(node) {
    for(const element of customTree(node)) {
        if(element.__custom && element.disconnectedCallback) {
            attempt(() => element.disconnectedCallback());
        }
    }
}

function upgrade(element) {
    const Class = customs.get(element.localName);
    if(element.__custom || !Class) {
        return;
    }

    keep(element, '__custom', true);
    Object.setPrototypeOf(element, Class.prototype);
    upgrading = element;
    attempt(() => new Class());
    upgrading = null;
    native.setDefined(element.__id);
    for(const name of Class.observedAttributes || []) {
        const value = element.getAttribute(name);
        if(value !== null && element.attributeChangedCallback) {
            attempt(() => element.attributeChangedCallback(name, null, value, null));
        }
    }
}

const waitingForCustoms = new Map();
class CustomElementRegistry {
    define(name, Class) {
        if(customs.has(name)) {
            throw new DOMException("'" + name + "' has already been defined.", 'NotSupportedError');
        }

        customs.set(name, Class);
        for(const element of customTree(document).filter((item) => item.localName === name)) {
            connectCustoms(element);
        }

        if(waitingForCustoms.has(name)) {
            waitingForCustoms.get(name).resolve(Class);
        }
    }

    get(name) { return customs.get(name); }
    getName(Class) { return [...customs].find((entry) => entry[1] === Class)?.[0] || null; }
    upgrade(node) { customTree(node).forEach(upgrade); }

    whenDefined(name) {
        if(customs.has(name)) {
            return Promise.resolve(customs.get(name));
        }

        if(!waitingForCustoms.has(name)) {
            waitingForCustoms.set(name, Promise.withResolvers());
        }

        return waitingForCustoms.get(name).promise;
    }
}

const fullscreenTurns = [];

function fullscreenTurn(start) {
    return new Promise((resolve, reject) => {
        const before = native.fullscreen();
        fullscreenTurns.push(() => native.fullscreen() !== before ? resolve() : reject(new TypeError('Fullscreen is not allowed here.')));
        start();
    });
}

function fullscreenChanged(id) {
    const turns = fullscreenTurns.splice(0);
    const hasFailed = turns.length > 0 && !native.fullscreen() && !id;
    const target = wrap(id) || document;
    target.dispatchEvent(new Event(hasFailed ? 'fullscreenerror' : 'fullscreenchange', { bubbles: true, composed: true }));
    turns.forEach((turn) => turn());
}
