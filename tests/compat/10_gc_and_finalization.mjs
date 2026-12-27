// 10: Garbage collection and GObject wrapper finalization under allocation pressure
import Gio from 'gi://Gio';
import system from 'system';

let created = 0;
for (let i = 0; i < 200; i++) {
    const act = new Gio.SimpleAction({ name: `tmp-${i}`, enabled: (i % 2) === 0 });
    const hid = act.connect('notify::enabled', () => {});
    act.enabled = !act.enabled;
    act.disconnect(hid);
    created += 1;
}

system.gc();
print(`gc_created=${created}`);
print('gc_survived=true');
