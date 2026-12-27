// 21: Live D-Bus session bus RPC via Gio.DBus.session, call_sync & GLib.Variant.deepUnpack
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

const bus = Gio.DBus.session;
const uniqueName = bus.get_unique_name();
const uniqueValid = typeof uniqueName === 'string' && uniqueName.startsWith(':') && uniqueName.length > 2;

const idVariant = bus.call_sync(
    'org.freedesktop.DBus',
    '/org/freedesktop/DBus',
    'org.freedesktop.DBus',
    'GetId',
    null,
    new GLib.VariantType('(s)'),
    Gio.DBusCallFlags.NONE,
    -1,
    null
);
const idUnpacked = idVariant.deepUnpack();
const busId = idUnpacked[0];
const idValid = Array.isArray(idUnpacked) && idUnpacked.length === 1 && typeof busId === 'string' && busId.length >= 16;

const namesVariant = bus.call_sync(
    'org.freedesktop.DBus',
    '/org/freedesktop/DBus',
    'org.freedesktop.DBus',
    'ListNames',
    null,
    new GLib.VariantType('(as)'),
    Gio.DBusCallFlags.NONE,
    -1,
    null
);
const namesUnpacked = namesVariant.deepUnpack();
const names = namesUnpacked[0];
const hasDaemon = Array.isArray(names) && names.includes('org.freedesktop.DBus');
const hasSelf = Array.isArray(names) && names.includes(uniqueName);

const ownerVariant = bus.call_sync(
    'org.freedesktop.DBus',
    '/org/freedesktop/DBus',
    'org.freedesktop.DBus',
    'NameHasOwner',
    new GLib.Variant('(s)', ['org.freedesktop.DBus']),
    new GLib.VariantType('(b)'),
    Gio.DBusCallFlags.NONE,
    -1,
    null
);
const [daemonOwned] = ownerVariant.deepUnpack();

print(`dbus_session=connected:${bus instanceof Gio.DBusConnection},unique_valid:${uniqueValid}`);
print(`dbus_get_id=valid:${idValid},sig:${idVariant.get_type_string()}`);
print(`dbus_list_names=has_daemon:${hasDaemon},has_self:${hasSelf},daemon_owned:${daemonOwned}`);
