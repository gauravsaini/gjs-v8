// 06: GObject signals (connect, multiple handlers, emit, disconnect)
import Gio from 'gi://Gio';

const act = new Gio.SimpleAction({ name: 'run', enabled: true });
const log = [];

const h1 = act.connect('activate', (_self, param) => {
    log.push(`h1:${param === null}`);
});
const h2 = act.connect('activate', () => {
    log.push('h2');
});

act.activate(null);
act.disconnect(h1);
act.activate(null);
act.disconnect(h2);
act.activate(null);

print(`signals=${log.join('|')}`);
