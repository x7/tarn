const ariaNames = 'Atomic AutoComplete Busy BrailleLabel BrailleRoleDescription Checked ColCount ColIndex ColIndexText ColSpan Current ' +
    'Description Disabled Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation ' +
    'Placeholder PosInSet Pressed ReadOnly Relevant Required RoleDescription RowCount RowIndex RowIndexText RowSpan Selected SetSize ' +
    'Sort ValueMax ValueMin ValueNow ValueText';

for(const name of ['role', ...ariaNames.split(' ').map((item) => 'aria' + item)]) {
    const attribute = name === 'role' ? name : 'aria-' + name.slice(4).toLowerCase();
    Object.defineProperty(Element.prototype, name, {
        get() { return this.getAttribute(attribute); },
        set(value) { value == null ? this.removeAttribute(attribute) : this.setAttribute(attribute, value); },
        configurable: true,
        enumerable: true
    });
}

define(Element.prototype, {
    get part() { return this.__parts || keep(this, '__parts', new DOMTokenList(this, 'part')); },
    set part(value) { this.setAttribute('part', value); },
    get currentCSSZoom() { return 1; },
    getHTML() { return this.innerHTML; },
    setHTMLUnsafe(value) { this.innerHTML = value; },
    moveBefore(node, before) { this.insertBefore(node, before); },
    getAttributeNodeNS(space, name) { return this.getAttributeNode(name); },
    setAttributeNodeNS(attribute) { return this.setAttributeNode(attribute); },
    removeAttributeNode(attribute) { this.removeAttribute(attribute.name); return attribute; },
    scrollIntoViewIfNeeded() { native.reveal(this.__id, 'needed', 'nearest'); },
    requestPointerLock() { return Promise.reject(new DOMException('Pointer lock is not supported.', 'NotSupportedError')); }
});
define(NamedNodeMap.prototype, {
    getNamedItemNS(space, name) { return this.getNamedItem(name); },
    setNamedItem(attribute) { this.owner?.setAttribute(attribute.name, attribute.value); return null; },
    removeNamedItem(name) { const found = this.getNamedItem(name); found?.ownerElement.removeAttribute(name); return found; }
});

const topmost = [];

function enterTop(element, state) {
    native.setState(element.__id, state, true);
    topmost.push(element);
}

function leaveTop(element, state) {
    native.setState(element.__id, state, false);
    const index = topmost.indexOf(element);
    if(index >= 0) {
        topmost.splice(index, 1);
    }
}

function changePopover(element, isOpen, source) {
    if(element.getAttribute('popover') === null) {
        throw new DOMException('Not supported on elements that do not have a valid popover attribute.', 'NotSupportedError');
    }

    if(element.matches(':popover-open') === isOpen) {
        return;
    }

    const [oldState, newState] = isOpen ? ['closed', 'open'] : ['open', 'closed'];
    const before = new ToggleEvent('beforetoggle', { oldState, newState, source, cancelable: isOpen });
    if(!element.dispatchEvent(before)) {
        return;
    }

    if(!isOpen) {
        leaveTop(element, 'popover');
    }

    if(isOpen) {
        element.popover === 'auto' && closePopovers(element);
        enterTop(element, 'popover');
        element.querySelector('[autofocus]')?.focus();
    }

    setTimeout(() => element.dispatchEvent(new ToggleEvent('toggle', { oldState, newState, source })), 0);
}

function closePopovers(keeper) {
    for(const element of [...topmost].reverse()) {
        if(element.popover === 'auto' && !(keeper && element.contains(keeper)) && element.matches(':popover-open')) {
            changePopover(element, false, null);
        }
    }
}

class ToggleEvent extends eventClass(Event, { oldState: '', newState: '', source: null }) {}
class CommandEvent extends eventClass(Event, { command: '', source: null }) {}
class TouchEvent extends eventClass(UIEvent, { ...modifiers, touches: [], targetTouches: [], changedTouches: [] }) {}
class CompositionEvent extends eventClass(UIEvent, { data: '' }) {}
class BeforeUnloadEvent extends Event {}
class FormDataEvent extends eventClass(Event, { formData: null }) {}
class SecurityPolicyViolationEvent extends Event {}

const oneOf = (attribute, values, fallback) => ({
    get() { const value = (this.getAttribute(attribute) || '').toLowerCase(); return values.includes(value) ? value : fallback; },
    set(value) { this.setAttribute(attribute, value); },
    configurable: true
});
const yesOrNo = (attribute, on, off) => ({
    get() { return this.getAttribute(attribute) === on; },
    set(value) { this.setAttribute(attribute, value ? on : off); },
    configurable: true
});

Object.defineProperty(HTMLElement.prototype, 'contentEditable', oneOf('contenteditable', ['true', 'false', 'plaintext-only'], 'inherit'));
Object.defineProperty(HTMLElement.prototype, 'draggable', yesOrNo('draggable', 'true', 'false'));
Object.defineProperty(HTMLElement.prototype, 'spellcheck', yesOrNo('spellcheck', 'true', 'false'));
Object.defineProperty(HTMLElement.prototype, 'translate', yesOrNo('translate', 'yes', 'no'));
define(HTMLElement.prototype, {
    get popover() {
        const value = this.getAttribute('popover');

        return value === null ? null : /^(hint|auto|)$/i.test(value) ? value.toLowerCase() || 'auto' : 'manual';
    },
    set popover(value) { value === null ? this.removeAttribute('popover') : this.setAttribute('popover', value); },
    get autocapitalize() { return this.getAttribute('autocapitalize') || ''; },
    set autocapitalize(value) { this.setAttribute('autocapitalize', value); },
    showPopover(options) { changePopover(this, true, options && options.source || null); },
    hidePopover() { changePopover(this, false, null); },
    togglePopover(options) {
        const wanted = typeof options === 'object' ? options.force : options;
        const isOpen = wanted === undefined ? !this.matches(':popover-open') : !!wanted;
        changePopover(this, isOpen, options && options.source || null);

        return isOpen;
    }
});

define(HTMLDialogElement.prototype, {
    get returnValue() { return this.__returned || ''; },
    set returnValue(value) { keep(this, '__returned', String(value)); },
    get closedBy() { return this.getAttribute('closedby') || (this.matches(':modal') ? 'closerequest' : 'none'); },
    set closedBy(value) { this.setAttribute('closedby', value); },
    show() { openDialog(this, false); },
    showModal() { openDialog(this, true); },
    requestClose(value) {
        if(this.open && this.dispatchEvent(new Event('cancel', { cancelable: true }))) {
            this.close(value);
        }
    },
    close(value) {
        if(!this.open) {
            return;
        }

        this.returnValue = value ?? this.returnValue;
        this.open = false;
        leaveTop(this, 'modal');
        this.__before?.isConnected && this.__before.focus();
        setTimeout(() => this.dispatchEvent(new Event('close')), 0);
    }
});

function openDialog(dialog, isModal) {
    if(dialog.open) {
        if(isModal !== dialog.matches(':modal')) {
            throw new DOMException('The dialog is already open.', 'InvalidStateError');
        }

        return;
    }

    keep(dialog, '__before', document.activeElement);
    dialog.open = true;
    if(isModal) {
        closePopovers(dialog);
        enterTop(dialog, 'modal');
    }

    const first = dialog.querySelector('[autofocus]') || dialog.querySelector('button, input:not([type=hidden]), select, textarea, a[href], [tabindex]');
    first?.focus({ preventScroll: true });
}

function runCommand(button) {
    const popover = document.getElementById(button.getAttribute('popovertarget'));
    const action = button.getAttribute('popovertargetaction') || 'toggle';
    if(popover && !button.disabled) {
        popover.togglePopover({ source: button, force: { show: true, hide: false }[action] });
        return true;
    }

    const target = document.getElementById(button.getAttribute('commandfor'));
    const command = button.getAttribute('command') || '';
    if(!target || button.disabled || !target.dispatchEvent(new CommandEvent('command', { command, source: button, cancelable: true }))) {
        return !!target;
    }

    const known = {
        'toggle-popover': () => target.togglePopover({ source: button }), 'show-popover': () => target.showPopover(), 'hide-popover': () => target.hidePopover(),
        'show-modal': () => target.showModal(), close: () => target.close(button.value || undefined), 'request-close': () => target.requestClose()
    };
    known[command]?.();

    return true;
}

function afterClick(event) {
    const start = event.composedPath().find((node) => isA(node, Element));
    const button = start?.closest('button[popovertarget], button[commandfor], input[popovertarget]');
    const hasRun = button && runCommand(button);
    if(!hasRun && event.isTrusted) {
        closePopovers(start);
    }

    const dialog = topmost.at(-1);
    if(event.isTrusted && dialog === start && start instanceof HTMLDialogElement && dialog.closedBy === 'any') {
        dialog.requestClose();
    }
}

function afterEscape() {
    const top = topmost.at(-1);
    if(!top) {
        return;
    }

    const isDialog = top instanceof HTMLDialogElement;
    isDialog && top.closedBy !== 'none' && top.requestClose();
    !isDialog && top.popover !== 'manual' && top.hidePopover();
}

const formFields = { text: 'formEnctype formMethod formTarget dirName', flag: 'formNoValidate', link: 'formAction' };
reflect(HTMLButtonElement, formFields);
reflect(HTMLInputElement, { ...formFields, number: 'width height', text: formFields.text + ' useMap align' });
reflect(HTMLTextAreaElement, { text: 'dirName' });
reflect(HTMLFormElement, { text: 'encoding=enctype rel' });
reflect(HTMLImageElement, { text: 'name align', link: 'longDesc' });
reflect(HTMLLinkElement, { text: 'referrerPolicy fetchPriority imageSrcset imageSizes charset target' });
reflect(HTMLAnchorElement, { text: 'coords charset rev shape alt' });
reflect(HTMLTableElement, { text: 'align border frame rules summary width bgColor cellPadding cellSpacing' });
reflect(HTMLTableRowElement, { text: 'align vAlign bgColor' });
reflect(elementClasses.HTMLTableCellElement, { text: 'align height width vAlign bgColor abbr', flag: 'noWrap' });
reflect(elementClasses.HTMLOptGroupElement, { text: 'label', flag: 'disabled' });
reflect(elementClasses.HTMLOListElement, { text: 'type', flag: 'reversed' });
reflect(elementClasses.HTMLTimeElement, { text: 'dateTime' });
reflect(elementClasses.HTMLDataElement, { text: 'value' });
reflect(elementClasses.HTMLMapElement, { text: 'name' });
reflect(elementClasses.HTMLMetaElement, { text: 'media scheme' });
reflect(elementClasses.HTMLObjectElement, { text: 'type name useMap width height', link: 'data' });
reflect(elementClasses.HTMLSourceElement, { number: 'width height' });
reflect(elementClasses.HTMLFieldSetElement, { text: 'name', flag: 'disabled' });
reflect(elementClasses.HTMLOutputElement, { text: 'name' });
reflect(HTMLIFrameElement, { text: 'align scrolling frameBorder marginHeight marginWidth csp' });

const lengthLimit = (attribute) => ({
    get() { return parseInt(this.getAttribute(attribute) ?? -1, 10); },
    set(value) { this.setAttribute(attribute, value); },
    configurable: true
});
for(const Class of [HTMLInputElement, HTMLTextAreaElement]) {
    Object.defineProperty(Class.prototype, 'maxLength', lengthLimit('maxlength'));
    Object.defineProperty(Class.prototype, 'minLength', lengthLimit('minlength'));
}

const popoverTarget = {
    get popoverTargetElement() { return document.getElementById(this.getAttribute('popovertarget')); },
    set popoverTargetElement(element) { this.setAttribute('popovertarget', element ? element.id : ''); },
    get popoverTargetAction() { return this.getAttribute('popovertargetaction') || 'toggle'; },
    set popoverTargetAction(value) { this.setAttribute('popovertargetaction', value); }
};
define(HTMLButtonElement.prototype, popoverTarget);
define(HTMLInputElement.prototype, popoverTarget);
define(HTMLInputElement.prototype, {
    get indeterminate() { return !!this.__mixed; },
    set indeterminate(value) { keep(this, '__mixed', !!value); native.setState(this.__id, 'indeterminate', !!value); },
    get valueAsDate() { const date = new Date(this.value); return this.value && !isNaN(date) ? date : null; },
    set valueAsDate(date) { this.value = date ? date.toISOString().slice(0, 10) : ''; },
    showPicker() {}
});
HTMLSelectElement.prototype.showPicker = function() {};
HTMLSelectElement.prototype.namedItem = function(name) { return this.options.namedItem(name); };

const formOwner = { get form() { return this.closest('form'); } };
const steady = {
    get validity() { return { valid: true }; },
    get validationMessage() { return ''; },
    get willValidate() { return false; },
    checkValidity: () => true,
    reportValidity: () => true,
    setCustomValidity() {}
};
for(const name of ['FieldSet', 'Label', 'Legend', 'Object', 'Output']) {
    define(elementClasses['HTML' + name + 'Element'].prototype, formOwner);
}

for(const name of ['FieldSet', 'Object', 'Output']) {
    define(elementClasses['HTML' + name + 'Element'].prototype, steady);
}

define(HTMLOptionElement.prototype, formOwner);
define(elementClasses.HTMLFieldSetElement.prototype, {
    get type() { return 'fieldset'; },
    get elements() { return HTMLCollection.from(this.querySelectorAll('input, select, textarea, button, fieldset, output')); }
});
define(elementClasses.HTMLOutputElement.prototype, {
    get type() { return 'output'; },
    get value() { return this.textContent; },
    set value(text) { this.textContent = text; },
    get defaultValue() { return this.textContent; },
    get htmlFor() { return new DOMTokenList(this, 'for'); }
});
define(elementClasses.HTMLDataListElement.prototype, { get options() { return HTMLCollection.from(this.querySelectorAll('option')); } });
define(elementClasses.HTMLMapElement.prototype, { get areas() { return HTMLCollection.from(this.querySelectorAll('area')); } });

const decimal = (attribute, fallback) => ({
    get() { const value = parseFloat(this.getAttribute(attribute)); return isNaN(value) ? fallback : value; },
    set(value) { this.setAttribute(attribute, value); },
    configurable: true
});
const { HTMLMeterElement, HTMLProgressElement, HTMLOListElement, HTMLLIElement } = elementClasses;
for(const [Class, fields] of [
    [HTMLMeterElement, { value: 0, min: 0, max: 1, low: 0, high: 1, optimum: 0.5 }], [HTMLProgressElement, { value: 0, max: 1 }],
    [HTMLOListElement, { start: 1 }], [HTMLLIElement, { value: 0 }]
]) {
    Object.entries(fields).forEach(([name, fallback]) => Object.defineProperty(Class.prototype, name, decimal(name, fallback)));
}

define(HTMLProgressElement.prototype, { get position() { return this.hasAttribute('value') ? Math.min(this.value / this.max, 1) : -1; } });

const child = (table, tag) => table.children.find((item) => item.localName === tag) || null;

function tablePart(tag, before) {
    return function() {
        const known = tag !== 'tbody' && child(this, tag);
        const part = known || document.createElement(tag);

        return known || this.insertBefore(part, before(this)) && part;
    };
}

const dropPart = (tag) => function() { child(this, tag)?.remove(); };
define(HTMLTableElement.prototype, {
    get caption() { return child(this, 'caption'); },
    get tFoot() { return child(this, 'tfoot'); },
    createCaption: tablePart('caption', (table) => table.firstChild),
    createTHead: tablePart('thead', (table) => table.children.find((item) => !/^(caption|colgroup)$/.test(item.localName)) || null),
    createTBody: tablePart('tbody', (table) => child(table, 'tfoot')),
    createTFoot: tablePart('tfoot', () => null),
    deleteCaption: dropPart('caption'),
    deleteTHead: dropPart('thead'),
    deleteTFoot: dropPart('tfoot'),
    deleteRow(index) { this.rows.at(index)?.remove(); }
});
define(HTMLTableRowElement.prototype, {
    get sectionRowIndex() { return this.parentNode.children.indexOf(this); },
    deleteCell(index) { this.cells.at(index)?.remove(); }
});
define(elementClasses.HTMLTableCellElement.prototype, { get cellIndex() { return this.parentNode ? this.parentNode.cells.indexOf(this) : -1; } });
define(elementClasses.HTMLTableSectionElement.prototype, {
    get rows() { return HTMLCollection.from(this.children.filter((item) => item.localName === 'tr')); },
    insertRow(index = -1) { return this.insertBefore(document.createElement('tr'), this.rows[index] || null); },
    deleteRow(index) { this.rows.at(index)?.remove(); }
});

const wheelTurn = (delta) => delta ? -Math.sign(delta) * 120 : 0;
define(WheelEvent.prototype, {
    get wheelDeltaX() { return wheelTurn(this.deltaX); },
    get wheelDeltaY() { return wheelTurn(this.deltaY); },
    get wheelDelta() { return this.wheelDeltaY || this.wheelDeltaX; }
});
define(MouseEvent.prototype, {
    get layerX() { return this.offsetX; },
    get layerY() { return this.offsetY; },
    get movementX() { return this.__moved ? this.__moved[0] : 0; },
    get movementY() { return this.__moved ? this.__moved[1] : 0; },
    get fromElement() { return this.type.endsWith('out') ? this.target : this.relatedTarget; },
    get toElement() { return this.type.endsWith('out') ? this.relatedTarget : this.target; },
    initMouseEvent(type, bubbles, cancelable, view, detail, screenX, screenY, clientX, clientY) {
        this.initEvent(type, bubbles, cancelable);
        Object.assign(this, { view, detail, screenX, screenY, clientX, clientY });
    }
});
define(PointerEvent.prototype, { getCoalescedEvents() { return [this]; }, getPredictedEvents: () => [] });
define(InputEvent.prototype, { getTargetRanges: () => [] });
const eventNumbers = { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 };
const wheelNumbers = { DOM_DELTA_PIXEL: 0, DOM_DELTA_LINE: 1, DOM_DELTA_PAGE: 2 };
const keyNumbers = { DOM_KEY_LOCATION_STANDARD: 0, DOM_KEY_LOCATION_LEFT: 1, DOM_KEY_LOCATION_RIGHT: 2, DOM_KEY_LOCATION_NUMPAD: 3 };
const readerNumbers = { EMPTY: 0, LOADING: 1, DONE: 2 };
const mediaNumbers = { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3 };
const rangeNumbers = { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 };
for(const [Class, numbers] of [
    [Event, eventNumbers], [WheelEvent, wheelNumbers], [KeyboardEvent, keyNumbers], [FileReader, readerNumbers],
    [HTMLMediaElement, mediaNumbers], [Range, rangeNumbers]
]) {
    define(Class, numbers);
    define(Class.prototype, numbers);
}

Object.assign(FileReader.prototype, { readyState: 0, result: null, error: null });
FileReader.prototype.readAsBinaryString = function(blob) {
    this.read(blob, () => Array.from(blob.bytes, (byte) => String.fromCharCode(byte)).join(''));
};
Response.redirect = (address, status = 302) => new Response(null, { status, headers: { location: String(new URL(address, location.href)) } });

const positionIn = (node) => [...node.parentNode.childNodes].indexOf(node);

function comparePoints(node, offset, other, otherOffset) {
    if(node === other) {
        return Math.sign(offset - otherOffset);
    }

    const inner = [...node.childNodes].find((item) => item.contains(other));
    if(inner) {
        return positionIn(inner) < offset ? 1 : -1;
    }

    if(other.contains(node)) {
        return -comparePoints(other, otherOffset, node, offset);
    }

    return node.compareDocumentPosition(other) & 4 ? -1 : 1;
}

function cutRange(range, take) {
    const { startContainer: start, startOffset: from, endContainer: end, endOffset: to } = range;
    const visit = (node) => {
        const isText = node instanceof CharacterData;
        const isInside = comparePoints(start, from, node, 0) <= 0 && comparePoints(node, isText ? node.length : node.childNodes.length, end, to) <= 0;
        if(isInside && node !== start && node !== end && !node.contains(start) && !node.contains(end)) {
            return take.whole(node);
        }

        if(isText) {
            return take.text(node, node === start ? from : 0, node === end ? to : node.length);
        }

        return take.partial(node, touched(node).map(visit).filter(Boolean));
    };
    const touched = (node) => [...node.childNodes].filter((item) => range.intersectsNode(item));
    const top = range.commonAncestorContainer;

    return top instanceof CharacterData ? [visit(top)].filter(Boolean) : touched(top).map(visit).filter(Boolean);
}

const partOf = (node, kids) => { const copy = node.cloneNode(false); copy.append(...kids); return copy; };

function gather(nodes) {
    const fragment = document.createDocumentFragment();
    fragment.append(...nodes);

    return fragment;
}

define(Range.prototype, {
    intersectsNode(node) {
        if(!node.parentNode) {
            return true;
        }

        const at = positionIn(node);

        return comparePoints(node.parentNode, at, this.endContainer, this.endOffset) < 0
            && comparePoints(node.parentNode, at + 1, this.startContainer, this.startOffset) > 0;
    },
    comparePoint(node, offset) {
        if(comparePoints(node, offset, this.startContainer, this.startOffset) < 0) {
            return -1;
        }

        return comparePoints(node, offset, this.endContainer, this.endOffset) > 0 ? 1 : 0;
    },
    isPointInRange(node, offset) { return this.comparePoint(node, offset) === 0; },
    compareBoundaryPoints(how, other) {
        const start = (range) => [range.startContainer, range.startOffset];
        const end = (range) => [range.endContainer, range.endOffset];
        const [mine, theirs] = [[start, start], [end, start], [end, end], [start, end]][how];

        return comparePoints(...mine(this), ...theirs(other));
    },
    cloneContents() {
        return gather(cutRange(this, { whole: (node) => node.cloneNode(true), text: (node, from, to) => new Text(node.data.slice(from, to)), partial: partOf }));
    },
    extractContents() {
        const text = (node, from, to) => {
            const piece = new Text(node.data.slice(from, to));
            node.data = node.data.slice(0, from) + node.data.slice(to);

            return piece;
        };
        const part = gather(cutRange(this, { whole: (node) => node, text, partial: partOf }));
        this.collapse(true);

        return part;
    },
    deleteContents() { this.extractContents(); },
    surroundContents(parent) {
        parent.replaceChildren(this.extractContents());
        this.insertNode(parent);
        this.selectNode(parent);
    },
    toString() { return this.cloneContents().textContent; }
});

define(selection, {
    direction: 'none',
    modify() {},
    collapseToStart() {},
    collapseToEnd() {},
    deleteFromDocument() {},
    setBaseAndExtent() {},
    setPosition() {},
    getComposedRanges: () => []
});

class EventSource extends EventTarget {
    constructor(address) {
        super();
        Object.assign(this, { url: String(new URL(address, location.href)), withCredentials: false, readyState: 0 });
        setTimeout(() => { this.readyState = 2; this.dispatchEvent(new Event('error')); }, 0);
    }

    close() { this.readyState = 2; }
}

handlerProperties(EventSource.prototype, ['open', 'message', 'error']);

class DataTransfer {
    constructor() {
        Object.assign(this, { dropEffect: 'none', effectAllowed: 'all', files: [], items: [] });
        keep(this, 'data', new Map());
    }

    get types() { return [...this.data.keys()]; }
    getData(type) { return this.data.get(type === 'text' ? 'text/plain' : type) || ''; }
    setData(type, value) { this.data.set(type === 'text' ? 'text/plain' : type, String(value)); }
    clearData(type) { type ? this.data.delete(type) : this.data.clear(); }
    setDragImage() {}
}

class ElementInternals {
    constructor(element) {
        keep(this, 'element', element);
        this.states = new Set();
    }

    get shadowRoot() { return wrap(native.shadow(this.element.__id)); }
    get form() { return this.element.closest('form'); }
    get labels() { return new NodeList(); }
    get willValidate() { return false; }
    get validity() { return { valid: true }; }
    get validationMessage() { return ''; }
    checkValidity() { return true; }
    reportValidity() { return true; }
    setFormValue() {}
    setValidity() {}
}

HTMLElement.prototype.attachInternals = function() { return new ElementInternals(this); };

define(HTMLVideoElement.prototype, {
    requestVideoFrameCallback(run) {
        return requestAnimationFrame((now) => run(now, { mediaTime: this.currentTime, width: this.videoWidth, height: this.videoHeight, presentationTime: now }));
    },
    cancelVideoFrameCallback(id) { cancelAnimationFrame(id); }
});

const extraClasses = {
    ToggleEvent, CommandEvent, TouchEvent, CompositionEvent, BeforeUnloadEvent, FormDataEvent, SecurityPolicyViolationEvent,
    EventSource, DataTransfer, ElementInternals, MutationRecord: class MutationRecord {},
    AbstractRange: Range, HTMLAreaElement: HTMLAnchorElement, HTMLHeadingElement: elementClasses.HTMLHeadingElement,
    Clipboard: class Clipboard {}, StaticRange: Range
};
