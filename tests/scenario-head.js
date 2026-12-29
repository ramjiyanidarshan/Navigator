// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
const O = GLib.getenv('SHOT_OUT'), log = (...a) => console.log('SHOT', ...a);
const wait = ms => new Promise(r => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => (r(), GLib.SOURCE_REMOVE)));
const now = () => GLib.get_monotonic_time();
const shot = n => new Promise(r => { const f = Gio.File.new_for_path(`${O}/${n}.png`).replace(null, false, 0, null); const s = new Shell.Screenshot(); s.screenshot(false, f, (o, res) => { try { o.screenshot_finish(res); } catch (e) { log('shot', e.message); } f.close(null); r(); }); });
export default class { enable() { this._go().catch(e => log('failed', e.message, e.stack)); } disable() {}
async _go() {
    const seat = global.stage.context.get_backend().get_default_seat();
    const ptr = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE), kb = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const mv = (x, y) => ptr.notify_absolute_motion(now(), x, y);
    const click = async (b = 1) => { ptr.notify_button(now(), b, 1); await wait(50); ptr.notify_button(now(), b, 0); await wait(150); };
    const key = async (...k) => { for (const x of k) kb.notify_keyval(now(), x, 1); for (const x of k.reverse()) kb.notify_keyval(now(), x, 0); await wait(250); };
    const win = async re => { for (let i = 0; i < 60; i++) { const w = global.get_window_actors().map(a => a.meta_window).find(w => re.test(w.get_wm_class() ?? '')); if (w) return w; await wait(250); } throw new Error('window did not open'); };
