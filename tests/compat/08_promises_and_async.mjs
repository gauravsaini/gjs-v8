// 08: Promises, async/await, microtask ordering vs GLib idle & timeout
import GLib from 'gi://GLib';

const order = [];
const loop = new GLib.MainLoop(null, false);

function delay(ms, tag) {
    return new Promise(resolve => {
        GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            order.push(`timer:${tag}`);
            resolve(tag);
            return GLib.SOURCE_REMOVE;
        });
    });
}

async function workflow() {
    order.push('start');
    await Promise.resolve();
    order.push('micro1');
    const a = await delay(5, 'A');
    const b = await delay(5, 'B');
    const all = await Promise.all([Promise.resolve(a + '1'), Promise.resolve(b + '2')]);
    order.push(`all:${all.join('+')}`);
    try {
        await Promise.reject(new Error('expected-reject'));
    } catch (e) {
        order.push(`caught:${e.message}`);
    }
    loop.quit();
}

workflow();
loop.run();
print(`async_order=${order.join(',')}`);
