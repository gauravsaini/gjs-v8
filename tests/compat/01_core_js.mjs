// 01: Core ECMAScript semantics & observable JS behavior
function* fib(limit) {
    let a = 0, b = 1;
    for (let i = 0; i < limit; i++) {
        yield a;
        [a, b] = [b, a + b];
    }
}

const seq = [...fib(7)].join(',');
const target = { count: 10 };
const proxy = new Proxy(target, {
    get(obj, prop) {
        return prop in obj ? obj[prop] * 2 : -1;
    },
});

const sym = Symbol('gjs-key');
const map = new Map([[sym, 'mapped'], ['k', 42]]);
const big = (12345678901234567890n + 10n).toString();
const ta = new Uint8Array([1, 2, 3, 4]);
const sumTa = ta.reduce((a, b) => a + b, 0);
const re = /gjs-(\w+)-(\d+)/.exec('gjs-v8-2026');
const json = JSON.stringify({ ok: true, seq, big });

print(`fib=${seq}`);
print(`proxy=${proxy.count},${proxy.missing}`);
print(`map=${map.get(sym)},${map.get('k')}`);
print(`big=${big}`);
print(`ta=${sumTa}`);
print(`re=${re[1]}:${re[2]}`);
print(`json=${json}`);
