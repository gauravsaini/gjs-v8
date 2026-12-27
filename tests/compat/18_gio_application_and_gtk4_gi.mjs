// 18: Gio.Application lifecycle and headless Gtk 4.0 GI namespace inspection
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk?version=4.0';

const app = new Gio.Application({ application_id: 'org.gjsv8.CompatTest' });
let activated = false;
const hid = app.connect('activate', () => {
    activated = true;
});
const rc = app.run([]);
app.disconnect(hid);

print(`gio_app=rc:${rc},activated:${activated}`);
print(`gtk4=major:${Gtk.MAJOR_VERSION},widget_gtype:${Boolean(Gtk.Widget.$gtype)}`);
