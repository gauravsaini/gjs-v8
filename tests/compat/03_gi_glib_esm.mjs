// 03: GI GLib ESM imports (versioned & unversioned), constants, enums, functions, boxed structs
import GLib from 'gi://GLib?version=2.0';

print(`ver=${GLib.MAJOR_VERSION}.${GLib.MINOR_VERSION}`);
print(`prio=${GLib.PRIORITY_DEFAULT},${GLib.PRIORITY_HIGH}`);
print(`source_flags=${GLib.SOURCE_CONTINUE},${GLib.SOURCE_REMOVE}`);
print(`enum_io=${GLib.IOCondition.IN}`);
print(`basename=${GLib.path_get_basename('/usr/local/bin/gjs-v8')}`);
print(`dirname=${GLib.path_get_dirname('/usr/local/bin/gjs-v8')}`);
print(`mono_ok=${GLib.get_monotonic_time() > 0}`);
const uuid = GLib.uuid_string_random();
print(`uuid_len=${uuid.length}`);
const loop = new GLib.MainLoop(null, false);
print(`loop_running=${loop.is_running()}`);
