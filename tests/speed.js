// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
    await wait(300); Main.overview.hide();
    const w = await win(/nautilus|navigator/i); w.activate(global.get_current_time()); await wait(2500); w.move_resize_frame(true, 300, 120, 1100, 720); await wait(1000);
    const pid = w.get_pid(), cpu = () => { const s = new TextDecoder().decode(GLib.file_get_contents(`/proc/${pid}/stat`)[1]).split(') ')[1].split(' '); return (Number(s[11]) + Number(s[12])) * 10; };
    const open = cpu(), f = w.get_frame_rect(); mv(f.x + 700, f.y + 400); await wait(300);
    const go = async n => { const c = cpu(); for (let i = 0; i < 60; i++) { ptr.notify_discrete_scroll(now(), i < 40 ? Clutter.ScrollDirection.DOWN : Clutter.ScrollDirection.UP, Clutter.ScrollSource.WHEEL); await wait(50); } await wait(400); log(n, 'scroll cpu ms', cpu() - c); };
    log('open cpu ms', open); await go('icons'); await click(); await key(Clutter.KEY_Home); await wait(200); await shot('icons');
    await key(Clutter.KEY_Control_L, globalThis.LISTKEY ?? (/navigator/i.test(w.get_wm_class()) ? Clutter.KEY_2 : Clutter.KEY_1)); await wait(1200); await go('list'); log('done');
}}
