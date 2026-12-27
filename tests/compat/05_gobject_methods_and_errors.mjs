// 05: GObject methods, static constructors, interface methods, and GError -> JS Error
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const file = Gio.File.new_for_path('/etc/hosts');
print(`path=${file.get_path()}`);
print(`basename=${file.get_basename()}`);
print(`exists=${file.query_exists(null)}`);

const missing = Gio.File.new_for_path('/nonexistent_gjs_v8_probe_file_12345');
print(`missing_exists=${missing.query_exists(null)}`);

let caughtGError = false;
try {
    GLib.file_get_contents('/nonexistent_gjs_v8_probe_file_12345');
} catch (e) {
    caughtGError = Boolean(e && String(e.message).length > 0);
}
print(`gerror_caught=${caughtGError}`);
