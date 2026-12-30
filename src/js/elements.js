class HTMLElement extends Element {
    constructor() {
        super();
        if(upgrading) {
            const element = upgrading;
            upgrading = null;

            return element;
        }

        const name = customElements.getName(new.target);
        if(!name) {
            throw new TypeError('Illegal constructor');
        }

        const element = wrap(native.create(name));
        Object.setPrototypeOf(element, new.target.prototype);

        return keep(element, '__custom', true) && element;
    }

    get style() { return this.__style || keep(this, '__style', styleOf(this)); }
    set style(value) { this.setAttribute('style', value); }
    get dataset() { return this.__data || keep(this, '__data', datasetOf(this)); }
    get innerText() { return native.shownText(this.__id); }
    set innerText(value) { this.textContent = value; }
    get outerText() { return this.innerText; }
    get isContentEditable() { return false; }
    get offsetParent() { return wrap(native.offsets(this.__id)[4]); }
    get offsetLeft() { return native.offsets(this.__id)[0]; }
    get offsetTop() { return native.offsets(this.__id)[1]; }
    get offsetWidth() { return native.offsets(this.__id)[2]; }
    get offsetHeight() { return native.offsets(this.__id)[3]; }
    get tabIndex() { return Number(this.getAttribute('tabindex') ?? (this.matches('a[href], button, input, select, textarea') ? 0 : -1)); }
    set tabIndex(value) { this.setAttribute('tabindex', value); }
    focus(options) { shiftFocus(this, true, options); }
    blur() { shiftFocus(this, false); }

    click() {
        if(/^(checkbox|radio)$/.test(this.type) && this instanceof HTMLInputElement) {
            this.clickBox();
            return;
        }

        const event = new MouseEvent('click', { bubbles: true, cancelable: true, composed: true, view: window, detail: 1 });
        if(this.dispatchEvent(event)) {
            native.click(this.__id);
            afterClick(event);
        }
    }

}

function shiftFocus(element, on, options) {
    const old = native.focused();
    native.focus(element.__id, on);
    const next = native.focused();
    if(old !== next && on && !(options && options.preventScroll)) {
        native.reveal(element.__id, 'needed', 'nearest');
    }

    focusMoved(old, next);
}

class SVGElement extends Element {
    get style() { return this.__style || keep(this, '__style', styleOf(this)); }
    get dataset() { return this.__data || keep(this, '__data', datasetOf(this)); }
    get className() { return { baseVal: this.getAttribute('class') || '', animVal: this.getAttribute('class') || '' }; }
    get ownerSVGElement() { return this.parentElement ? this.parentElement.closest('svg') : null; }
    getBBox() { return this.getBoundingClientRect(); }
    focus() {}
    blur() {}
}

class SVGSVGElement extends SVGElement {}

function datasetOf(element) {
    const attribute = (name) => 'data-' + String(name).replace(/[A-Z]/g, (letter) => '-' + letter.toLowerCase());
    const names = () => element.getAttributeNames().filter((name) => name.startsWith('data-'));
    const property = (name) => name.slice(5).replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());

    return new Proxy({}, {
        get: (_, name) => typeof name === 'symbol' ? undefined : element.getAttribute(attribute(name)) ?? undefined,
        has: (_, name) => typeof name !== 'symbol' && element.hasAttribute(attribute(name)),
        ownKeys: () => names().map(property),
        getOwnPropertyDescriptor(_, name) {
            const value = element.getAttribute(attribute(name));

            return value === null ? undefined : { value, enumerable: true, configurable: true, writable: true };
        },
        set(_, name, value) {
            element.setAttribute(attribute(name), value);

            return true;
        },
        deleteProperty(_, name) {
            element.removeAttribute(attribute(name));

            return true;
        }
    });
}

function reflect(Class, kinds) {
    const makers = {
        text: (attribute) => ({
            get() { return this.getAttribute(attribute) || ''; },
            set(value) { this.setAttribute(attribute, value); }
        }),
        flag: (attribute) => ({
            get() { return this.hasAttribute(attribute); },
            set(value) { this.toggleAttribute(attribute, !!value); }
        }),
        number: (attribute) => ({
            get() { return parseInt(this.getAttribute(attribute), 10) || 0; },
            set(value) { this.setAttribute(attribute, value); }
        }),
        link: (attribute) => ({
            get() {
                const value = this.getAttribute(attribute);

                return value === null ? '' : native.resolve(value) || value;
            },
            set(value) { this.setAttribute(attribute, value); }
        })
    };
    for(const [kind, names] of Object.entries(kinds)) {
        for(const entry of names.split(' ')) {
            const [name, attribute] = entry.split('=');
            const accessors = makers[kind](attribute || name.toLowerCase());
            Object.defineProperty(Class.prototype, name, { ...accessors, configurable: true, enumerable: true });
        }
    }
}

const neverMissing = /^(hidden|range|color|submit|image|reset|button|file)$/;
const plainText = /^(text|search|url|tel|email|password)$/;
const isEmail = (text) => /^[^\s@]+@[^\s@]+$/.test(text.trim());

const isOff = (element) => {
    let set = element.closest('fieldset[disabled]');
    while(set) {
        const legend = [...set.children].find((child) => child.localName === 'legend');
        if(!legend || !legend.contains(element)) {
            return true;
        }

        set = set.parentElement?.closest('fieldset[disabled]');
    }

    return element.disabled;
};

const radioGroup = (element) => {
    const { name, form } = element;
    if(!name) {
        return [element];
    }

    const others = form ? native.fields(form.__id).map(wrap) : [...element.getRootNode().querySelectorAll('input')].filter((other) => !other.form);

    return others.filter((other) => other.type === 'radio' && other.name === name);
};

const isUnanswered = (element, value) => {
    const { type } = element;
    if(type === 'radio') {
        const group = radioGroup(element);

        return group.some((other) => other.hasAttribute('required')) && !group.some((other) => other.checked);
    }

    if(!element.hasAttribute('required') || neverMissing.test(type)) {
        return false;
    }

    if(element.localName === 'select') {
        const [first] = element.options;
        const [chosen] = element.selectedOptions;
        const hasPrompt = !element.multiple && element.size < 2 && first?.value === '' && first.parentNode === element;

        return !chosen || hasPrompt && chosen === first;
    }

    return type === 'checkbox' ? !element.checked : !value;
};

const isMismatched = (element, value) => {
    const pattern = element.getAttribute('pattern');
    if(!pattern || !value || element.localName !== 'input' || !plainText.test(element.type)) {
        return false;
    }

    try {
        return !new RegExp('^(?:' + pattern + ')$', 'v').test(value);
    } catch {
        return false;
    }
};

const validity = (element) => {
    const value = element.value ?? '';
    const isMissing = element.willValidate && isUnanswered(element, value);
    const emails = element.type === 'email' && value ? element.hasAttribute('multiple') ? value.split(',') : [value] : [];
    const isWrongType = !emails.every(isEmail) || element.type === 'url' && !!value && !URL.canParse(value.trim());
    const isMismatch = isMismatched(element, value);
    const customError = !!element.__problem;

    return {
        valueMissing: isMissing, typeMismatch: isWrongType, patternMismatch: isMismatch, customError, badInput: false,
        tooShort: false, tooLong: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false,
        valid: !isMissing && !isWrongType && !isMismatch && !customError
    };
};

const problemOf = (element) => {
    const { valid, valueMissing, typeMismatch, patternMismatch } = validity(element);
    if(valid || !element.willValidate) {
        return '';
    }

    if(element.__problem) {
        return element.__problem;
    }

    if(valueMissing) {
        const wanted = { checkbox: 'Please tick this box.', radio: 'Please choose one of these.' };

        return wanted[element.type] || (element.localName === 'select' ? 'Please choose from the list.' : 'Please fill in this field.');
    }

    if(typeMismatch) {
        return element.type === 'email' ? 'Please enter an email address.' : 'Please enter a full web address.';
    }

    return patternMismatch && element.title ? 'Please match the format: ' + element.title : 'Please check this field.';
};

const findFaults = (fields) => {
    const faults = fields.filter((field) => field.willValidate && !validity(field).valid);
    const untold = faults.filter((field) => field.dispatchEvent(new Event('invalid', { cancelable: true })));

    return { isValid: !faults.length, untold };
};

const reportFaults = (fields) => {
    const { isValid, untold } = findFaults(fields);
    const first = untold.find((field) => native.hasBox(field.__id));
    if(first) {
        first.focus();
        native.reveal(first.__id, 'needed', 'nearest');
        native.explain(first.__id, problemOf(first) || 'Please check this field.');
    }

    return isValid;
};

const fieldMembers = {
    form: { get() { return document.getElementById(this.getAttribute('form') || '') || this.closest('form'); } },
    labels: { get() { return document.querySelectorAll('label[for="' + CSS.escape(this.id) + '"]'); } },
    validity: { get() { return validity(this); } },
    willValidate: {
        get() {
            const isFixed = /^(input|textarea)$/.test(this.localName) && this.hasAttribute('readonly');

            return !isFixed && !/^(hidden|button|reset)$/.test(this.type) && !isOff(this) && !this.closest('datalist');
        }
    },
    validationMessage: { get() { return problemOf(this); } },
    checkValidity: { value() { return findFaults([this]).isValid; } },
    reportValidity: { value() { return reportFaults([this]); } },
    setCustomValidity: { value(text) { keep(this, '__problem', String(text)); } }
};
for(const member of Object.values(fieldMembers)) {
    member.configurable = true;
}

const textMembers = {
    value: { get() { return native.value(this.__id); }, set(value) { native.setValue(this.__id, value == null ? '' : String(value)); } },
    textLength: { get() { return this.value.length; } },
    selectionStart: { get() { return native.caret(this.__id)[0]; }, set(at) { this.setSelectionRange(at, Math.max(at, this.selectionEnd)); } },
    selectionEnd: { get() { return native.caret(this.__id)[1]; }, set(at) { this.setSelectionRange(Math.min(at, this.selectionStart), at); } },
    selectionDirection: { get() { return 'none'; } },
    setSelectionRange: { value(start, end) { native.setCaret(this.__id, start, end); } },
    select: { value() { this.focus(); this.setSelectionRange(0, this.value.length); } },
    setRangeText: {
        value(text, start = this.selectionStart, end = this.selectionEnd) {
            this.value = this.value.slice(0, start) + text + this.value.slice(end);
        }
    }
};
for(const member of Object.values(textMembers)) {
    member.configurable = true;
}

class HTMLInputElement extends HTMLElement {
    get type() { return (this.getAttribute('type') || 'text').toLowerCase(); }
    set type(value) { this.setAttribute('type', value); }
    get defaultValue() { return this.getAttribute('value') || ''; }
    set defaultValue(value) { this.setAttribute('value', value); }
    get checked() { return native.checked(this.__id); }
    set checked(value) { native.setChecked(this.__id, !!value); }
    get valueAsNumber() { return this.value === '' ? NaN : Number(this.value); }
    set valueAsNumber(value) { this.value = String(value); }
    get files() { return this.type === 'file' ? [] : null; }
    get list() { return document.getElementById(this.getAttribute('list')); }

    clickBox() {
        if(this.disabled) {
            return;
        }

        const old = native.toggle(this.__id);
        const event = new MouseEvent('click', { bubbles: true, cancelable: true, composed: true, view: window, detail: 1 });
        if(!this.dispatchEvent(event)) {
            native.untoggle(this.__id, old);
            return;
        }

        this.dispatchEvent(new Event('input', { bubbles: true }));
        this.dispatchEvent(new Event('change', { bubbles: true }));
    }

    stepUp(count = 1) { this.value = String((Number(this.value) || 0) + count * (Number(this.step) || 1)); }
    stepDown(count = 1) { this.stepUp(-count); }
}

class HTMLTextAreaElement extends HTMLElement {
    get type() { return 'textarea'; }
    get defaultValue() { return this.textContent; }
    set defaultValue(value) { this.textContent = value; }
}

class HTMLSelectElement extends HTMLElement {
    get type() { return this.multiple ? 'select-multiple' : 'select-one'; }
    get options() { return HTMLCollection.from(this.querySelectorAll('option')); }
    get length() { return this.options.length; }
    get value() { return native.value(this.__id); }
    set value(value) { native.setValue(this.__id, String(value)); }
    get selectedIndex() { return this.options.findIndex((option) => option.selected); }

    set selectedIndex(index) {
        if(this.multiple) {
            this.options.forEach((option, at) => native.pick(option.__id, at === Number(index)));
            return;
        }

        this.value = this.options[index] ? this.options[index].value : '';
    }

    get selectedOptions() { return this.options.filter((option) => option.selected); }
    add(option, before) { this.insertBefore(option, typeof before === 'number' ? this.options[before] : before || null); }
    item(index) { return this.options[index] || null; }

    remove(index) {
        if(index === undefined) {
            childMethods.remove.call(this);
            return;
        }

        this.options[index]?.remove();
    }
}

class HTMLOptionElement extends HTMLElement {
    get value() { return this.getAttribute('value') ?? this.text; }
    set value(value) { this.setAttribute('value', value); }
    get text() { return this.textContent.split(/[\t\n\f\r ]+/).filter(Boolean).join(' '); }
    set text(value) { this.textContent = value; }
    get label() { return this.getAttribute('label') || this.text; }
    get index() { const list = this.closest('select'); return list ? list.options.indexOf(this) : 0; }
    get selected() { return native.isSelected(this.__id); }

    set selected(value) {
        const list = this.closest('select');
        if(list && list.multiple) {
            native.pick(this.__id, !!value);
        } else if(value && list) {
            list.value = this.value;
        }
    }
}

class HTMLButtonElement extends HTMLElement {
    get type() { return (this.getAttribute('type') || 'submit').toLowerCase(); }
    set type(value) { this.setAttribute('type', value); }
}

for(const Class of [HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLButtonElement]) {
    Object.defineProperties(Class.prototype, fieldMembers);
}

Object.defineProperties(HTMLInputElement.prototype, textMembers);
Object.defineProperties(HTMLTextAreaElement.prototype, textMembers);

class HTMLFormElement extends HTMLElement {
    get elements() {
        return this.__elements || keep(this, '__elements', live(() => {
            const fields = 'input:not([type=image]), select, textarea, button, fieldset, output';
            const outside = this.id ? native.query(1, '[form="' + CSS.escape(this.id) + '"]', false) : [];

            return [...native.query(this.__id, fields, false), ...outside];
        }, true));
    }

    get length() { return this.elements.length; }
    submit() { native.submit(this.__id); }
    checkValidity() { return findFaults(native.fields(this.__id).map(wrap)).isValid; }
    reportValidity() { return reportFaults(native.fields(this.__id).map(wrap)); }

    requestSubmit(submitter) {
        const isLoose = this.noValidate || !!submitter && submitter.hasAttribute('formnovalidate');
        if(!isLoose && !this.reportValidity()) {
            return;
        }

        if(this.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null }))) {
            native.submit(this.__id);
        }
    }

    reset() {
        if(this.dispatchEvent(new Event('reset', { bubbles: true, cancelable: true }))) {
            native.resetForm(this.__id);
        }
    }
}

class HTMLAnchorElement extends HTMLElement {
    get text() { return this.textContent; }
    set text(value) { this.textContent = value; }
    toString() { return this.href; }
}

for(const name of urlParts) {
    Object.defineProperty(HTMLAnchorElement.prototype, name, {
        get() { return URL.canParse(this.href) ? new URL(this.href)[name] : ''; },
        set(value) {
            const url = new URL(this.href);
            url[name] = value;
            this.href = url.href;
        },
        configurable: true
    });
}

class HTMLImageElement extends HTMLElement {
    get complete() { return !this.getAttribute('src') || native.imageState(this.__id)[0] > 0; }
    get naturalWidth() { return native.imageState(this.__id)[1]; }
    get naturalHeight() { return native.imageState(this.__id)[2]; }
    get currentSrc() { return this.src; }
    get width() { return native.hasBox(this.__id) ? Math.round(this.getBoundingClientRect().width) : parseInt(this.getAttribute('width'), 10) || this.naturalWidth; }
    set width(value) { this.setAttribute('width', value); }
    get height() { return native.hasBox(this.__id) ? Math.round(this.getBoundingClientRect().height) : parseInt(this.getAttribute('height'), 10) || this.naturalHeight; }
    set height(value) { this.setAttribute('height', value); }

    decode() {
        if(this.complete) {
            return this.naturalWidth ? Promise.resolve() : Promise.reject(new DOMException('The image cannot be decoded.', 'EncodingError'));
        }

        return new Promise((resolve, reject) => {
            this.addEventListener('load', () => resolve(), { once: true });
            this.addEventListener('error', () => reject(new DOMException('The image cannot be decoded.', 'EncodingError')), { once: true });
        });
    }
}

function Image(width, height) {
    const image = document.createElement('img');
    if(width !== undefined) {
        image.setAttribute('width', width);
    }

    if(height !== undefined) {
        image.setAttribute('height', height);
    }

    return image;
}

Image.prototype = HTMLImageElement.prototype;

class HTMLScriptElement extends HTMLElement {
    get text() { return this.textContent; }
    set text(value) { this.textContent = value; }
    static supports(kind) { return ['classic', 'module', 'importmap'].includes(kind); }
}

class HTMLTemplateElement extends HTMLElement {
    get content() {
        if(!this.__content) {
            const fragment = document.createDocumentFragment();
            native.moveChildren(this.__id, fragment.__id);
            inertRoots.add(fragment);
            keep(this, '__content', fragment);
        }

        return this.__content;
    }

    get innerHTML() { return this.content.innerHTML; }
    set innerHTML(value) { this.content.innerHTML = value; }

    cloneNode(deep) {
        const copy = super.cloneNode(false);
        if(deep) {
            copy.content.append(this.content.cloneNode(true));
        }

        return copy;
    }
}

class HTMLStyleElement extends HTMLElement {
    get sheet() { return this.__sheet || keep(this, '__sheet', new CSSStyleSheet(this)); }
}

class HTMLLinkElement extends HTMLElement {
    get relList() { return new DOMTokenList(this, 'rel'); }
    get sheet() { return /stylesheet/i.test(this.rel) ? this.__sheet || keep(this, '__sheet', new CSSStyleSheet(this)) : null; }
}

const sheetText = (sheet) => sheet.rules.map((rule) => rule.cssText).join('\n');
const ruleClasses = {};
class StyleSheet {}
class CSSRuleList extends Array {
    item(index) { return this[index] ?? null; }
    static get [Symbol.species]() { return Array; }
}

class CSSRule {
    constructor(details, sheet, parent) {
        const { type, rules, style, ...rest } = details;
        Object.assign(keep(this, 'info', rest) && this, { type });
        keep(this, 'body', style);
        keep(this, 'parentStyleSheet', sheet);
        keep(this, 'parentRule', parent || null);
        if(rules) {
            this.cssRules = makeRules(rules, sheet, this);
        }
    }

    get cssText() { return this.info.cssText; }
    set cssText(value) {}

    rewrite(text) {
        this.info.cssText = text;
        let top = this;
        while(top.parentRule) {
            top = top.parentRule;
            top.info.cssText = top.info.cssText.split('{')[0] + '{ ' + top.cssRules.map((rule) => rule.cssText).join('\n') + ' }';
        }

        this.parentStyleSheet.swap(top);
    }
}

class CSSStyleRule extends CSSRule {
    get selectorText() { return this.info.selectorText; }

    set selectorText(value) {
        if(native.isSelector(value)) {
            this.info.selectorText = value;
            this.rewrite(value + ' { ' + this.body + ' }');
        }
    }

    get style() {
        return this.__style || keep(this, '__style', textStyle(() => this.body, (text) => {
            this.body = text;
            this.rewrite((this.info.selectorText || this.info.keyText || '@font-face') + ' { ' + text + ' }');
        }));
    }

    set style(value) { this.style.cssText = value; }
    get styleMap() { return undefined; }
}

class CSSGroupingRule extends CSSRule {
    insertRule(text, index = 0) {
        const [rule] = makeRules(JSON.parse(native.parseRules(text)), this.parentStyleSheet, this);
        this.cssRules.splice(index, 0, rule);
        rule.rewrite(rule.cssText);

        return index;
    }

    deleteRule(index) {
        this.cssRules.splice(index, 1);
        const text = this.cssText.split('{')[0] + '{ ' + this.cssRules.map((rule) => rule.cssText).join('\n') + ' }';
        this.rewrite(text);
    }
}

class CSSConditionRule extends CSSGroupingRule { get conditionText() { return this.info.conditionText || ''; } }
class CSSMediaRule extends CSSConditionRule { get media() { return { mediaText: this.conditionText, length: 1 }; } }
class CSSSupportsRule extends CSSConditionRule {}
class CSSFontFaceRule extends CSSStyleRule {}
class CSSImportRule extends CSSRule { get href() { return this.info.href; } }
class CSSKeyframesRule extends CSSRule { get name() { return this.info.name; } }
class CSSKeyframeRule extends CSSStyleRule { get keyText() { return this.info.keyText; } }
class CSSLayerBlockRule extends CSSGroupingRule {}
class CSSContainerRule extends CSSConditionRule {}
Object.assign(ruleClasses, {
    1: CSSStyleRule, 3: CSSImportRule, 4: CSSMediaRule, 5: CSSFontFaceRule, 7: CSSKeyframesRule, 8: CSSKeyframeRule,
    12: CSSSupportsRule, 16: CSSLayerBlockRule, 18: CSSContainerRule
});
const ruleTypes = { STYLE_RULE: 1, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, SUPPORTS_RULE: 12 };
Object.assign(CSSRule, ruleTypes);
Object.assign(CSSRule.prototype, ruleTypes);

function makeRules(list, sheet, parent) {
    return CSSRuleList.from(list.map(({ kind, ...rule }) => new (ruleClasses[kind] || CSSRule)(rule, sheet, parent)));
}

class CSSStyleSheet extends StyleSheet {
    constructor(owner) {
        super();
        const node = isA(owner, Element) ? owner : null;
        keep(this, 'ownerNode', node);
        keep(this, 'adopters', new Set());
        keep(this, 'known', node ? null : new CSSRuleList());
        keep(this, 'isOff', !node && !!(owner && owner.disabled));
    }

    get type() { return 'text/css'; }
    get title() { return this.ownerNode && this.ownerNode.title || null; }
    get parentStyleSheet() { return null; }
    get ownerRule() { return null; }
    get media() { return { mediaText: this.ownerNode && this.ownerNode.getAttribute('media') || '', length: 0 }; }
    get href() { return this.ownerNode && this.ownerNode.href || null; }
    get disabled() { return this.ownerNode ? this.ownerNode.hasAttribute('disabled') : this.isOff; }

    set disabled(value) {
        if(this.ownerNode) {
            this.ownerNode.toggleAttribute('disabled', !!value);
            return;
        }

        this.isOff = !!value;
        this.refresh();
    }

    get rules() {
        const stamp = this.ownerNode ? native.sheetStamp(this.ownerNode.__id) : 0;
        if(!this.known || this.ownerNode && this.stamp !== stamp) {
            this.known = makeRules(JSON.parse(native.sheetRules(this.ownerNode.__id)), this);
            keep(this, 'stamp', stamp);
        }

        return this.known;
    }

    get cssRules() {
        if(this.href && new URL(this.href).origin !== location.origin) {
            throw new DOMException('Cannot access rules of a stylesheet from another site.', 'SecurityError');
        }

        return this.rules;
    }

    insertRule(text, index = 0) {
        const [rule] = makeRules(JSON.parse(native.parseRules(String(text))), this);
        const hasRoom = index <= this.rules.length;
        if(!rule || !hasRoom || this.ownerNode && !native.insertRule(this.ownerNode.__id, String(text), index)) {
            throw new DOMException("Failed to parse the rule '" + text + "'.", hasRoom ? 'SyntaxError' : 'IndexSizeError');
        }

        this.rules.splice(index, 0, rule);
        this.refresh();

        return index;
    }

    deleteRule(index) {
        if(!(index in this.rules)) {
            throw new DOMException('The index is outside the list of rules.', 'IndexSizeError');
        }

        this.rules.splice(index, 1);
        if(this.ownerNode) {
            native.deleteRule(this.ownerNode.__id, index);
        }

        this.refresh();
    }

    addRule(selector, style, index = this.rules.length) { this.insertRule(selector + ' { ' + style + ' }', index); return -1; }
    removeRule(index = 0) { this.deleteRule(index); }

    swap(rule) {
        const index = this.rules.indexOf(rule);
        if(this.ownerNode && index >= 0) {
            native.deleteRule(this.ownerNode.__id, index);
            native.insertRule(this.ownerNode.__id, rule.cssText, index);
        }

        this.refresh();
    }

    replaceSync(text) {
        this.known = makeRules(JSON.parse(native.parseRules(String(text))), this);
        this.refresh();
    }

    replace(text) {
        this.replaceSync(text);

        return Promise.resolve(this);
    }

    refresh() { this.adopters.forEach((run) => run()); }
}

class HTMLSlotElement extends HTMLElement {
    get name() { return this.getAttribute('name') || ''; }
    set name(value) { this.setAttribute('name', value); }

    assignedNodes(options) {
        const own = native.slotted(this.__id).map(wrap);
        if(!options || !options.flatten) {
            return own;
        }

        const inShadow = this.getRootNode() instanceof ShadowRoot;
        const shown = own.length || !inShadow ? own : [...this.childNodes];

        return shown.flatMap((node) => node instanceof HTMLSlotElement ? node.assignedNodes(options) : [node]);
    }

    assignedElements(options) { return this.assignedNodes(options).filter((node) => isA(node, Element)); }
    assign() {}
}

class HTMLDetailsElement extends HTMLElement {}

class HTMLDialogElement extends HTMLElement {}

class HTMLIFrameElement extends HTMLElement {}

class HTMLTableElement extends HTMLElement {
    get rows() { return HTMLCollection.from(this.querySelectorAll('tr')); }
    get tBodies() { return this.children.filter((child) => child.localName === 'tbody'); }
    get tHead() { return this.children.find((child) => child.localName === 'thead') || null; }

    insertRow(index = -1) {
        const row = document.createElement('tr');
        const after = this.rows[index];
        (after ? after.parentNode : this.tBodies[0] || this).insertBefore(row, after || null);

        return row;
    }
}

class HTMLTableRowElement extends HTMLElement {
    get cells() { return this.children.filter((child) => /^t[dh]$/.test(child.localName)); }
    get rowIndex() { return this.closest('table').rows.indexOf(this); }

    insertCell(index = -1) {
        return this.insertBefore(document.createElement('td'), this.cells[index] || null);
    }
}

class HTMLCanvasElement extends HTMLElement {}
class HTMLMediaElement extends HTMLElement {}
class HTMLVideoElement extends HTMLMediaElement {}
class HTMLAudioElement extends HTMLMediaElement {}

class HTMLBodyElement extends HTMLElement {}
class HTMLHtmlElement extends HTMLElement {}
class HTMLUnknownElement extends HTMLElement {}

const plainTags = {
    Head: 'head', Title: 'title', Meta: 'meta', Base: 'base', Div: 'div', Span: 'span', Paragraph: 'p', Pre: 'pre',
    Heading: 'h1 h2 h3 h4 h5 h6', UList: 'ul', OList: 'ol', LI: 'li', DList: 'dl', Label: 'label', FieldSet: 'fieldset',
    Legend: 'legend', TableCell: 'td th', TableSection: 'thead tbody tfoot', TableCaption: 'caption', TableCol: 'col colgroup',
    BR: 'br', HR: 'hr', Quote: 'blockquote q', Picture: 'picture', Source: 'source', Track: 'track', Object: 'object',
    Embed: 'embed', Param: 'param', Map: 'map', Progress: 'progress', Meter: 'meter', Output: 'output', DataList: 'datalist',
    OptGroup: 'optgroup', Menu: 'menu', Time: 'time', Data: 'data', Mod: 'ins del', Font: 'font'
};
const tagClasses = {
    a: HTMLAnchorElement, area: HTMLAnchorElement, input: HTMLInputElement, textarea: HTMLTextAreaElement,
    select: HTMLSelectElement, option: HTMLOptionElement, button: HTMLButtonElement, form: HTMLFormElement,
    img: HTMLImageElement, script: HTMLScriptElement, template: HTMLTemplateElement, style: HTMLStyleElement,
    link: HTMLLinkElement, details: HTMLDetailsElement, dialog: HTMLDialogElement, iframe: HTMLIFrameElement,
    table: HTMLTableElement, tr: HTMLTableRowElement, body: HTMLBodyElement, html: HTMLHtmlElement,
    slot: HTMLSlotElement, canvas: HTMLCanvasElement, video: HTMLVideoElement, audio: HTMLAudioElement
};
const elementClasses = {
    HTMLElement, SVGElement, SVGSVGElement, HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement,
    HTMLButtonElement, HTMLFormElement, HTMLAnchorElement, HTMLImageElement, HTMLScriptElement, HTMLTemplateElement,
    HTMLStyleElement, HTMLLinkElement, HTMLDetailsElement, HTMLDialogElement, HTMLIFrameElement, HTMLTableElement,
    HTMLTableRowElement, HTMLBodyElement, HTMLHtmlElement, HTMLUnknownElement, HTMLSlotElement,
    HTMLCanvasElement, HTMLMediaElement, HTMLVideoElement, HTMLAudioElement
};
for(const [name, tags] of Object.entries(plainTags)) {
    const full = 'HTML' + name + 'Element';
    elementClasses[full] = { [full]: class extends HTMLElement {} }[full];
    tags.split(' ').forEach((tag) => { tagClasses[tag] = elementClasses[full]; });
}

reflect(HTMLElement, { text: 'title lang dir accessKey nonce inputMode enterKeyHint', flag: 'hidden inert autofocus' });
reflect(HTMLInputElement, {
    text: 'name placeholder alt accept min max step pattern autocomplete',
    flag: 'disabled required readOnly multiple defaultChecked=checked', number: 'size', link: 'src'
});
reflect(HTMLTextAreaElement, { text: 'name placeholder wrap autocomplete', flag: 'disabled required readOnly', number: 'rows cols' });
reflect(HTMLSelectElement, { text: 'name autocomplete', flag: 'disabled required multiple', number: 'size' });
reflect(HTMLOptionElement, { flag: 'disabled defaultSelected=selected' });
reflect(HTMLButtonElement, { text: 'name value', flag: 'disabled' });
reflect(HTMLFormElement, { text: 'name method target enctype autocomplete acceptCharset=accept-charset', flag: 'noValidate', link: 'action' });
reflect(HTMLAnchorElement, { text: 'target rel download hreflang type name ping referrerPolicy', link: 'href' });
reflect(HTMLImageElement, { text: 'alt srcset sizes loading decoding crossOrigin useMap fetchPriority referrerPolicy', flag: 'isMap', link: 'src' });
reflect(HTMLScriptElement, { text: 'type charset crossOrigin integrity fetchPriority referrerPolicy', flag: 'async defer noModule', link: 'src' });
reflect(HTMLLinkElement, { text: 'rel type media as crossOrigin integrity hreflang', flag: 'disabled', link: 'href' });
reflect(HTMLStyleElement, { text: 'media type', flag: 'disabled' });
reflect(HTMLDetailsElement, { flag: 'open', text: 'name' });
reflect(HTMLDialogElement, { flag: 'open' });
reflect(HTMLIFrameElement, { text: 'name allow width height sandbox srcdoc loading referrerPolicy', link: 'src', flag: 'allowFullscreen' });
reflect(elementClasses.HTMLMetaElement, { text: 'name content httpEquiv=http-equiv' });
reflect(elementClasses.HTMLBaseElement, { text: 'target', link: 'href' });
reflect(elementClasses.HTMLLabelElement, { text: 'htmlFor=for' });
reflect(elementClasses.HTMLSourceElement, { text: 'type srcset sizes media', link: 'src' });
reflect(elementClasses.HTMLTableCellElement, { number: 'colSpan rowSpan', text: 'headers scope' });
reflect(elementClasses.HTMLProgressElement, { number: 'value max' });
reflect(elementClasses.HTMLFieldSetElement, { flag: 'disabled', text: 'name' });
reflect(elementClasses.HTMLLIElement, { number: 'value' });
Object.defineProperty(elementClasses.HTMLLabelElement.prototype, 'control', {
    get() { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector('input, select, textarea, button'); }
});
handlerProperties(HTMLElement.prototype, eventNames);
handlerProperties(SVGElement.prototype, eventNames);

class Document extends Node {
    get documentElement() { return this.firstElementChild; }
    get head() { return this.querySelector('head'); }
    get body() { return this.querySelector('body'); }
    set body(value) { this.body.replaceWith(value); }
    get title() { return this === document ? native.title() : this.querySelector('title')?.textContent || ''; }

    set title(value) {
        let element = this.querySelector('title');
        if(!element && this.head) {
            element = this.head.appendChild(this.createElement('title'));
        }

        if(element) {
            element.textContent = value;
        }

        native.setTitle(String(value));
    }

    get URL() { return native.address(); }
    get documentURI() { return native.address(); }
    get domain() { return location.hostname; }
    set domain(value) {}
    get referrer() { return native.referrer(); }
    get cookie() { return native.cookies(); }
    set cookie(value) { native.setCookie(String(value)); }
    get activeElement() { return innerTarget(wrap(native.focused()), this) || this.body; }
    get defaultView() { const own = realmOf(this.__id); return own && this === own.document ? own.window : null; }
    get compatMode() { return native.quirks() ? 'BackCompat' : 'CSS1Compat'; }
    get contentType() { return this === document ? native.contentType() : 'text/html'; }
    get characterSet() { return 'UTF-8'; }
    get charset() { return 'UTF-8'; }
    get inputEncoding() { return 'UTF-8'; }
    get lastModified() { return new Date().toLocaleString(); }
    get location() { return location; }
    set location(value) { location.href = value; }
    get visibilityState() { return native.isShown() ? 'visible' : 'hidden'; }
    get hidden() { return !native.isShown(); }
    get designMode() { return 'off'; }
    get dir() { return this.documentElement.dir; }
    get forms() { return live(() => native.byTag(this.__id, 'form')); }
    get images() { return live(() => native.byTag(this.__id, 'img')); }
    get scripts() { return live(() => native.byTag(this.__id, 'script')); }
    get links() { return HTMLCollection.from(this.querySelectorAll('a[href], area[href]')); }
    get anchors() { return HTMLCollection.from(this.querySelectorAll('a[name]')); }
    get embeds() { return new HTMLCollection(); }
    get scrollingElement() { return this.documentElement; }
    get currentScript() { return wrap(native.currentScript()); }
    get doctype() { return native.quirks() ? null : this.__doctype ??= makeDoctype('html'); }
    get fullscreenElement() { return innerTarget(wrap(native.fullscreen()), this); }
    get fullscreenEnabled() { return native.mayFill(); }
    get fullscreen() { return native.fullscreen() > 0; }
    get pointerLockElement() { return null; }
    get styleSheets() { return sheetsIn(this); }

    getElementById(id) {
        if(this === document) {
            return wrap(native.byId(String(id)));
        }

        return [...this.querySelectorAll('[id]')].find((node) => node.id === String(id)) || null;
    }

    getElementsByName(name) { return this.querySelectorAll('[name="' + CSS.escape(name) + '"]'); }

    createElement(name) {
        const tag = String(name);
        if(!/^[a-zA-Z_:][^\s/>]*$/.test(tag)) {
            throw new DOMException("The tag name provided ('" + tag + "') is not a valid name.", 'InvalidCharacterError');
        }

        const element = wrap(native.create(tag.toLowerCase()));
        if(customs.has(element.localName)) {
            upgrade(element);
        }

        return element;
    }

    createElementNS(space, name) {
        const tag = String(name).replace(/^\w+:/, '');

        return !space || space === 'http://www.w3.org/1999/xhtml' ? this.createElement(tag) : wrap(native.createIn(String(space), tag));
    }

    createTextNode(text) { return wrap(native.createText(String(text))); }
    createComment(text) { return wrap(native.createComment(String(text))); }
    createDocumentFragment() { return wrap(native.createFragment()); }
    createAttribute(name) { return new Attr(null, name); }
    createRange() { return new Range(); }
    createTreeWalker(root, show, filter) { return new TreeWalker(root, show, filter); }
    createNodeIterator(root, show, filter) { return new NodeIterator(root, show, filter); }
    importNode(node, deep) {
        const copy = adopt(node.cloneNode(deep));
        if(customs.size) {
            customTree(copy).forEach(upgrade);
        }

        return copy;
    }

    adoptNode(node) {
        node.parentNode?.removeChild(node);

        return adopt(node);
    }

    createEvent(name) {
        const Class = eventClasses[name] || eventClasses[name.replace(/s$/, '')] || { HTMLEvents: Event }[name] || Event;

        return new Class('');
    }

    hasFocus() { return native.isShown(); }
    getSelection() { return selection; }
    elementFromPoint(x, y) { return innerTarget(wrap(native.elementAt(x, y)), this); }
    elementsFromPoint(x, y) { return pointChain(this.elementFromPoint(x, y)); }
    execCommand(name) { return name === 'copy' && (native.copy(), true); }
    queryCommandSupported(name) { return name === 'copy'; }
    exitFullscreen() {
        if(!native.fullscreen()) {
            return Promise.reject(new TypeError('Nothing is shown in fullscreen.'));
        }

        return fullscreenTurn(() => native.leaveFullscreen());
    }
    hasStorageAccess() { return Promise.resolve(false); }
    getAnimations() { return []; }
    open() {
        if(above && this === document && !native.currentScript()) {
            written = '';
            readyState = 'loading';
            [...this.childNodes].forEach((node) => node.remove());
        }

        return this;
    }

    close() { finishWriting(); }

    write(...parts) {
        if(!above || native.currentScript()) {
            native.write(parts.join(''));
            return;
        }

        if(written === null) {
            this.open();
        }

        written += parts.join('');
        writeRest(written);
    }

    writeln(...parts) { this.write(...parts, '\n'); }

    get implementation() {
        return {
            hasFeature: () => true,
            createHTMLDocument(title) {
                const page = wrap(native.parseDocument('<!doctype html><html><head></head><body></body></html>'));
                if(title !== undefined) {
                    page.head.appendChild(document.createElement('title')).textContent = title;
                }

                return page;
            },
            createDocument(space, name) {
                const page = wrap(native.parseXml('<none/>'));
                page.firstChild.remove();
                if(name) {
                    page.appendChild(document.createElementNS(space, name));
                }

                return page;
            },
            createDocumentType: makeDoctype
        };
    }
}

Object.defineProperty(Document.prototype, 'adoptedStyleSheets', adopting);

let written = null;

function writeRest(text) {
    const start = text.toLowerCase().lastIndexOf('<script');
    const isWhole = start < 0 || /<\/script\s*>/i.test(text.slice(start));
    native.rewrite(isWhole ? text : text.slice(0, start));
    native.runInserted();
}

function finishWriting() {
    if(written !== null) {
        writeRest(written);
        written = null;
        native.finishWriting();
    }
}

class HTMLDocument extends Document {}
Object.assign(Document.prototype, parentMethods);
Object.defineProperties(Document.prototype, parentGetters);
handlerProperties(Document.prototype, [...eventNames, 'readystatechange', 'visibilitychange', 'selectionchange', 'fullscreenchange', 'fullscreenerror', 'DOMContentLoaded']);

class DOMParser {
    parseFromString(text, kind) {
        const markup = String(text);
        if(kind === 'text/html' || kind === undefined) {
            return wrap(native.parseDocument(markup));
        }

        return wrap(native.parseXml(markup) || native.parseXml('<parsererror xmlns="http://www.w3.org/1999/xhtml">This page contains an error.</parsererror>'));
    }
}

class XMLSerializer {
    serializeToString(node) { return isA(node, Element) ? node.outerHTML : native.html(node.__id, false); }
}

const NodeFilter = {
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1, SHOW_TEXT: 4, SHOW_COMMENT: 128,
    SHOW_DOCUMENT: 256, SHOW_DOCUMENT_FRAGMENT: 1024
};

class TreeWalker {
    constructor(root, show = NodeFilter.SHOW_ALL, filter = null) {
        Object.assign(this, { root, whatToShow: show, filter, currentNode: root });
    }

    judge(node) {
        if(!(1 << node.nodeType - 1 & this.whatToShow)) {
            return NodeFilter.FILTER_SKIP;
        }

        const test = typeof this.filter === 'function' ? this.filter : this.filter && this.filter.acceptNode.bind(this.filter);

        return test ? test(node) : NodeFilter.FILTER_ACCEPT;
    }

    follow(node, enter) {
        let next = enter ? node.firstChild : null;
        while(!next && node && node !== this.root) {
            next = node.nextSibling;
            node = node.parentNode;
        }

        return next;
    }

    nextNode() {
        let node = this.follow(this.currentNode, true);
        while(node) {
            const verdict = this.judge(node);
            if(verdict === NodeFilter.FILTER_ACCEPT) {
                return this.currentNode = node;
            }

            node = this.follow(node, verdict !== NodeFilter.FILTER_REJECT);
        }

        return null;
    }

    previousNode() {
        let node = this.currentNode;
        while(node && node !== this.root) {
            let last = node.previousSibling;
            while(last && last.lastChild) {
                last = last.lastChild;
            }

            node = last || node.parentNode;
            if(node && this.judge(node) === NodeFilter.FILTER_ACCEPT) {
                return this.currentNode = node;
            }
        }

        return null;
    }

    parentNode() {
        let node = this.currentNode;
        while(node && node !== this.root) {
            node = node.parentNode;
            if(node && this.judge(node) === NodeFilter.FILTER_ACCEPT) {
                return this.currentNode = node;
            }
        }

        return null;
    }

    pick(node, step) {
        while(node && this.judge(node) !== NodeFilter.FILTER_ACCEPT) {
            node = node[step];
        }

        if(node) {
            this.currentNode = node;
        }

        return node;
    }

    firstChild() { return this.pick(this.currentNode.firstChild, 'nextSibling'); }
    lastChild() { return this.pick(this.currentNode.lastChild, 'previousSibling'); }
    nextSibling() { return this.pick(this.currentNode.nextSibling, 'nextSibling'); }
    previousSibling() { return this.pick(this.currentNode.previousSibling, 'previousSibling'); }
}

class NodeIterator extends TreeWalker {
    nextNode() {
        if(!this.begun) {
            this.begun = true;
            if(this.judge(this.root) === NodeFilter.FILTER_ACCEPT) {
                return this.root;
            }
        }

        return super.nextNode();
    }

    detach() {}
}

class Range {
    constructor() {
        this.setStart(document, 0);
        this.collapse(true);
    }

    setStart(node, offset) {
        Object.assign(this, { startContainer: node, startOffset: offset });
        this.endContainer = this.endContainer || node;
        this.endOffset = this.endOffset || offset;
    }

    setEnd(node, offset) { Object.assign(this, { endContainer: node, endOffset: offset }); }
    setStartBefore(node) { this.setStart(node.parentNode, [...node.parentNode.childNodes].indexOf(node)); }
    setStartAfter(node) { this.setStart(node.parentNode, [...node.parentNode.childNodes].indexOf(node) + 1); }
    setEndBefore(node) { this.setEnd(node.parentNode, [...node.parentNode.childNodes].indexOf(node)); }
    setEndAfter(node) { this.setEnd(node.parentNode, [...node.parentNode.childNodes].indexOf(node) + 1); }
    selectNode(node) { this.setStartBefore(node); this.setEndAfter(node); }

    selectNodeContents(node) {
        this.setStart(node, 0);
        this.setEnd(node, node instanceof CharacterData ? node.length : node.childNodes.length);
    }

    collapse(toStart) {
        if(toStart) {
            this.setEnd(this.startContainer, this.startOffset);
            return;
        }

        this.setStart(this.endContainer, this.endOffset);
    }

    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }

    get commonAncestorContainer() {
        let node = this.startContainer;
        while(node && !node.contains(this.endContainer)) {
            node = node.parentNode;
        }

        return node || document;
    }

    covered() {
        const { startContainer: start, startOffset: from, endContainer: end, endOffset: to } = this;

        return start === end && !(start instanceof CharacterData) ? start.childNodes.slice(from, to) : [];
    }

    cloneRange() { return Object.assign(new Range(), this); }
    cloneContents() { const part = document.createDocumentFragment(); part.append(...this.covered().map((node) => node.cloneNode(true))); return part; }
    extractContents() { const part = document.createDocumentFragment(); part.append(...this.covered()); return part; }
    deleteContents() { this.covered().forEach((node) => node.remove()); }

    insertNode(node) {
        const { startContainer: start, startOffset: at } = this;
        if(start instanceof Text) {
            start.parentNode.insertBefore(node, start.splitText(at));
            return;
        }

        start.insertBefore(node, start.childNodes[at] || null);
    }

    createContextualFragment(html) {
        const fragment = document.createDocumentFragment();
        fragment.innerHTML = html;

        return fragment;
    }

    toString() {
        const { startContainer: start, startOffset: from, endContainer: end, endOffset: to } = this;
        if(start === end && start instanceof CharacterData) {
            return start.data.slice(from, to);
        }

        return this.covered().map((node) => node.textContent).join('');
    }

    getBoundingClientRect() {
        const node = this.covered()[0] || this.startContainer;
        const element = isA(node, Element) ? node : node.parentElement;

        return element ? element.getBoundingClientRect() : new DOMRect();
    }

    getClientRects() { return NodeList.of(this.getBoundingClientRect()); }
    detach() {}
}

const selection = {
    get rangeCount() { return native.selected() ? 1 : 0; },
    get isCollapsed() { return !native.selected(); },
    get type() { return native.selected() ? 'Range' : 'None'; },
    get anchorNode() { return null; },
    get focusNode() { return null; },
    anchorOffset: 0,
    focusOffset: 0,
    toString: () => native.selected(),
    getRangeAt: () => new Range(),
    removeAllRanges() { native.clearSelection(); },
    empty() { native.clearSelection(); },
    addRange() {},
    removeRange() {},
    collapse() {},
    extend() {},
    selectAllChildren() {},
    containsNode: () => false
};
