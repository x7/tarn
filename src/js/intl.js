const monthNames = 'January February March April May June July August September October November December'.split(' ');
const dayNames = 'Sunday Monday Tuesday Wednesday Thursday Friday Saturday'.split(' ');
const currencySigns = { USD: '$', EUR: '€', GBP: '£', JPY: '¥', INR: '₹', CNY: 'CN¥', KRW: '₩', CAD: 'CA$', AUD: 'A$' };
const pad = (value, size = 2) => String(value).padStart(size, '0');
const localeOf = (locales) => String([locales].flat()[0] || navigator.language);

class Formatter {
    constructor(locales, options) {
        keep(this, 'locale', localeOf(locales));
        keep(this, 'options', { ...options });
        if(this.format) {
            keep(this, 'format', this.format.bind(this));
        }
    }

    resolvedOptions() { return { locale: this.locale, numberingSystem: 'latn', calendar: 'gregory', timeZone: native.zone(), ...this.options }; }
    formatToParts(value) { return [{ type: 'literal', value: this.format(value) }]; }
    static supportedLocalesOf(locales) { return [locales].flat().filter(Boolean); }
}

class NumberFormat extends Formatter {
    digits(value) {
        const { style, minimumFractionDigits: low, maximumFractionDigits: high, maximumSignificantDigits: significant } = this.options;
        if(significant) {
            return String(Number(value.toPrecision(significant)));
        }

        const usual = { currency: 2, percent: 0 }[style] ?? 0;
        const least = low ?? (style === 'currency' ? usual : 0);
        const most = Math.max(high ?? (style ? usual : 3), least);
        const [whole, part = ''] = value.toFixed(Math.min(most, 20)).split('.');
        let tail = part;
        while(tail.length > least && tail.endsWith('0')) {
            tail = tail.slice(0, -1);
        }

        return tail ? whole + '.' + tail : whole;
    }

    format(source) {
        const { style, currency, unit, notation, useGrouping, minimumIntegerDigits = 1, signDisplay } = this.options;
        let value = Number(source);
        if(!Number.isFinite(value)) {
            return Number.isNaN(value) ? 'NaN' : value < 0 ? '-∞' : '∞';
        }

        const isNegative = value < 0;
        value = Math.abs(value) * (style === 'percent' ? 100 : 1);
        let suffix = style === 'percent' ? '%' : '';
        if(notation === 'compact') {
            const shorten = (step) => {
                const scaled = value / 1000 ** step;

                if(scaled >= 10) {
                    return Math.round(scaled);
                }

                return scaled >= 1 ? Number(Math.round(scaled + 'e1') + 'e-1') : Number(scaled.toPrecision(2));
            };
            let step = Math.min(Math.floor(Math.log10(Math.max(value, 1)) / 3), 4);
            if(step < 4 && shorten(step) >= 1000) {
                step += 1;
            }

            value = shorten(step);
            suffix = ['', 'K', 'M', 'B', 'T'][step];
        }

        const [whole, part] = this.digits(value).split('.');
        const padded = whole.padStart(minimumIntegerDigits, '0');
        const grouped = useGrouping === false ? padded : padded.replace(/\B(?=(\d{3})+$)/g, ',');
        const sign = isNegative ? '-' : signDisplay === 'always' ? '+' : '';
        const mark = style === 'currency' ? currencySigns[currency] || currency + ' ' : '';

        return sign + mark + grouped + (part ? '.' + part : '') + suffix + (style === 'unit' ? ' ' + unit : '');
    }
}

const dateStyles = {
    full: { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' },
    long: { year: 'numeric', month: 'long', day: 'numeric' },
    medium: { year: 'numeric', month: 'short', day: 'numeric' },
    short: { year: '2-digit', month: 'numeric', day: 'numeric' }
};

class DateTimeFormat extends Formatter {
    constructor(locales, options) {
        super(locales, options);
        const { dateStyle, timeStyle, ...rest } = this.options;
        const clock = timeStyle ? { hour: 'numeric', minute: '2-digit', ...timeStyle === 'short' ? {} : { second: '2-digit' } } : {};
        const wanted = { ...rest, ...dateStyles[dateStyle], ...clock };
        const names = ['weekday', 'year', 'month', 'day', 'hour', 'minute', 'second', 'fractionalSecondDigits'];
        keep(this, 'wanted', names.some((name) => wanted[name]) ? wanted : { ...wanted, year: 'numeric', month: 'numeric', day: 'numeric' });
    }

    fields(source) {
        const date = source === undefined ? new Date() : new Date(source);
        if(Number.isNaN(date.getTime())) {
            throw new RangeError('Invalid time value');
        }

        const isUniversal = /^(UTC|GMT|Etc\/UTC)$/i.test(this.options.timeZone || '');
        const read = (name) => date[(isUniversal ? 'getUTC' : 'get') + name]();

        return {
            year: read('FullYear'), month: read('Month'), day: read('Date'), weekday: read('Day'), hour: read('Hours'),
            minute: read('Minutes'), second: read('Seconds')
        };
    }

    formatToParts(source) {
        const { wanted } = this;
        const at = this.fields(source);
        const parts = [];
        const add = (type, value) => parts.push({ type, value: String(value) });
        const link = (text) => parts.length && parts[parts.length - 1].type !== 'literal' && add('literal', text);
        const isWordy = /^(long|short|narrow)$/.test(wanted.month || '');
        const number = (kind, value) => kind === '2-digit' ? pad(value % 100) : value;
        const name = (list, index, kind) => kind === 'long' ? list[index] : list[index].slice(0, kind === 'narrow' ? 1 : 3);
        if(wanted.weekday) {
            add('weekday', name(dayNames, at.weekday, wanted.weekday));
        }

        if(wanted.month) {
            link(', ');
            add('month', isWordy ? name(monthNames, at.month, wanted.month) : number(wanted.month, at.month + 1));
        }

        if(wanted.day) {
            link(isWordy ? ' ' : '/');
            add('day', number(wanted.day, at.day));
        }

        if(wanted.year) {
            link(isWordy ? wanted.day ? ', ' : ' ' : '/');
            add('year', number(wanted.year, at.year));
        }

        this.addClock(at, parts, add, link);

        return parts;
    }

    addClock(at, parts, add, link) {
        const { wanted } = this;
        const is24 = wanted.hour12 === false || /^h2[34]$/.test(wanted.hourCycle || '');
        if(wanted.hour) {
            link(', ');
            const hour = is24 ? at.hour : at.hour % 12 || 12;
            add('hour', wanted.hour === '2-digit' || is24 ? pad(hour) : hour);
        }

        if(wanted.minute) {
            link(wanted.hour ? ':' : ', ');
            add('minute', wanted.hour || wanted.second ? pad(at.minute) : at.minute);
        }

        if(wanted.second) {
            link(wanted.minute ? ':' : ', ');
            add('second', wanted.minute ? pad(at.second) : at.second);
        }

        if(wanted.hour && !is24) {
            add('literal', ' ');
            add('dayPeriod', at.hour < 12 ? 'AM' : 'PM');
        }

        if(wanted.timeZoneName) {
            add('literal', ' ');
            add('timeZoneName', this.options.timeZone || native.zone());
        }
    }

    format(source) { return this.formatToParts(source).map((part) => part.value).join(''); }
    formatRange(from, to) { return this.format(from) + ' – ' + this.format(to); }
}

class PluralRules extends Formatter {
    select(value) {
        if(this.options.type !== 'ordinal') {
            return Number(value) === 1 ? 'one' : 'other';
        }

        const [ten, hundred] = [value % 10, value % 100];

        return hundred > 10 && hundred < 14 ? 'other' : { 1: 'one', 2: 'two', 3: 'few' }[ten] || 'other';
    }
}

class RelativeTimeFormat extends Formatter {
    format(value, unit) {
        const name = String(unit).replace(/s$/, '');
        const known = { day: { '-1': 'yesterday', 0: 'today', 1: 'tomorrow' } }[name] || { '-1': 'last ' + name, 0: 'this ' + name, 1: 'next ' + name };
        if(this.options.numeric === 'auto' && known[value]) {
            return known[value];
        }

        const count = Math.abs(value);
        const text = new NumberFormat().format(count) + ' ' + name + (count === 1 ? '' : 's');

        return value < 0 || Object.is(value, -0) ? text + ' ago' : 'in ' + text;
    }
}

class ListFormat extends Formatter {
    format(items) {
        const list = [...items];
        const word = this.options.type === 'disjunction' ? 'or' : 'and';
        if(list.length < 3) {
            return list.join(' ' + word + ' ');
        }

        return list.slice(0, -1).join(', ') + ', ' + word + ' ' + list[list.length - 1];
    }
}

class Collator extends Formatter {
    constructor(locales, options) {
        super(locales, options);
        keep(this, 'compare', (a, b) => {
            const { numeric, sensitivity } = this.options;
            const fold = (text) => sensitivity === 'base' || sensitivity === 'accent' ? String(text).toLowerCase() : String(text);
            const [left, right] = [fold(a), fold(b)];

            return numeric && !Number.isNaN(parseFloat(left)) && !Number.isNaN(parseFloat(right)) && parseFloat(left) !== parseFloat(right)
                ? parseFloat(left) - parseFloat(right)
                : left.localeCompare(right);
        });
    }
}

class Segmenter extends Formatter {
    segment(text) {
        const pattern = { word: /[\p{L}\p{N}_']+|[^\p{L}\p{N}_']/gu, sentence: /[^.!?]+[.!?]*\s*/gu }[this.options.granularity] || /\P{M}(?:\p{M}|\u200d\P{M}|\p{Emoji_Modifier})*/gu;

        return [...String(text).matchAll(pattern)].map((found) => ({ segment: found[0], index: found.index, input: text, isWordLike: /[\p{L}\p{N}]/u.test(found[0]) }));
    }
}

class DisplayNames extends Formatter {
    of(code) { return code; }
}

class Locale {
    constructor(tag) {
        const [language, region] = String(tag).split('-');
        Object.assign(this, { baseName: String(tag), language, region });
    }

    toString() { return this.baseName; }
    maximize() { return this; }
    minimize() { return this; }
}

const callable = (Class) => new Proxy(Class, { apply: (_, self, args) => new Class(...args) });
const Intl = {
    NumberFormat: callable(NumberFormat), DateTimeFormat: callable(DateTimeFormat), Collator: callable(Collator), PluralRules,
    RelativeTimeFormat, ListFormat, Segmenter, DisplayNames, Locale,
    getCanonicalLocales: (locales) => [locales].flat().filter(Boolean),
    supportedValuesOf: () => []
};
const hiddenMethod = (target, name, value) => Object.defineProperty(target, name, { value, writable: true, configurable: true });
const dateParts = { year: 'numeric', month: 'numeric', day: 'numeric' };
const clockParts = { hour: 'numeric', minute: '2-digit', second: '2-digit' };
const hasAny = (options, names) => options && Object.keys(options).some((name) => names.includes(name));
hiddenMethod(Number.prototype, 'toLocaleString', function(locales, options) { return new NumberFormat(locales, options).format(this); });
hiddenMethod(Date.prototype, 'toLocaleDateString', function(locales, options) {
    const isEnough = hasAny(options, ['year', 'month', 'day', 'weekday', 'dateStyle']);

    return new DateTimeFormat(locales, isEnough ? options : { ...dateParts, ...options }).format(this);
});
hiddenMethod(Date.prototype, 'toLocaleTimeString', function(locales, options) {
    const isEnough = hasAny(options, ['hour', 'minute', 'second', 'timeStyle']);

    return new DateTimeFormat(locales, isEnough ? options : { ...clockParts, ...options }).format(this);
});
hiddenMethod(Date.prototype, 'toLocaleString', function(locales, options) {
    const isEnough = hasAny(options, [...Object.keys(dateParts), ...Object.keys(clockParts), 'weekday', 'dateStyle', 'timeStyle']);

    return new DateTimeFormat(locales, isEnough ? options : { ...dateParts, ...clockParts, ...options }).format(this);
});
