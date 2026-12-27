// 09: GLib timers, idle callbacks, source_remove, setTimeout / clearTimeout
import GLib from 'gi://GLib';

const events = [];
const loop = new GLib.MainLoop(null, false);

const cancelled = setTimeout(() => {
    events.push('BAD_CANCELLED');
}, 10);
clearTimeout(cancelled);

setTimeout(() => {
    events.push('setTimeout');
}, 5);

GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
    events.push('idle');
    return GLib.SOURCE_REMOVE;
});

let count = 0;
GLib.timeout_add(GLib.PRIORITY_DEFAULT, 8, () => {
    count += 1;
    events.push(`repeat:${count}`);
    if (count === 2) {
        loop.quit();
        return GLib.SOURCE_REMOVE;
    }
    return GLib.SOURCE_CONTINUE;
});

loop.run();
print(`has_idle=${events.includes('idle')}`);
print(`has_setTimeout=${events.includes('setTimeout')}`);
print(`has_repeats=${events.includes('repeat:1') && events.includes('repeat:2')}`);
print(`no_cancelled=${!events.includes('BAD_CANCELLED')}`);
