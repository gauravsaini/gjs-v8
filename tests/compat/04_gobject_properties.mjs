// 04: GObject properties (constructor bag, camel/snake/kebab access, notify::prop)
import Gio from 'gi://Gio';

const act = new Gio.SimpleAction({ name: 'export-pdf', enabled: true });
print(`init=${act.name},${act.enabled}`);

const seen = [];
const id = act.connect('notify::enabled', () => {
    seen.push(String(act.enabled));
});
act.enabled = false;
act.enabled = true;
act.disconnect(id);
act.enabled = false;

print(`final=${act.enabled}`);
print(`notifies=${seen.join(',')}`);
