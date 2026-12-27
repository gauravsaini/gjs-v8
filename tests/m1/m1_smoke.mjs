import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import { formatGreeting, DELAY_MS } from './m1_helper.mjs';

const glibVersion = `${GLib.MAJOR_VERSION}.${GLib.MINOR_VERSION}`;
print(formatGreeting('GJS-V8 M1', glibVersion));

const action = new Gio.SimpleAction({ name: 'm1-action', enabled: true });
let notified = 0;
const handlerId = action.connect('notify::enabled', () => {
    notified += 1;
    print(`signal:notify::enabled -> ${action.enabled}`);
});
action.enabled = false;
action.disconnect(handlerId);
action.enabled = true;
print(`notified_count=${notified}`);

const loop = new GLib.MainLoop(null, false);
let ticks = 0;
GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
    print('callback:idle_add');
    return GLib.SOURCE_REMOVE;
});

const canceledId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 5000, () => {
    print('ERROR: canceled timer should never fire');
    return GLib.SOURCE_REMOVE;
});
GLib.source_remove(canceledId);

GLib.timeout_add(GLib.PRIORITY_DEFAULT, DELAY_MS, () => {
    ticks += 1;
    print(`callback:timeout_add tick=${ticks}`);
    if (ticks >= 2) {
        loop.quit();
        return GLib.SOURCE_REMOVE;
    }
    return GLib.SOURCE_CONTINUE;
});

loop.run();
print('M1_COMPLETE');
