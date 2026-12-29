// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
    await wait(300); Main.overview.hide();
    const w = await win(/navigator/i); await wait(1200); w.activate(global.get_current_time()); w.move_resize_frame(true, 300, 120, 1100, 700); await wait(1000);
    const f = w.get_frame_rect(), step = async n => { GLib.file_set_contents(`${O}/step`, n); await wait(900); };
    mv(f.x + 330, f.y + 140); await click(); await wait(400); await shot('icons');
    await key(Clutter.KEY_Control_L, Clutter.KEY_2); await wait(800); await key(Clutter.KEY_Home); await key(Clutter.KEY_Down); await key(Clutter.KEY_Right); await wait(600); await shot('list');
    mv(f.x + 420, f.y + 130); await click(3); await wait(500); await shot('menu'); await key(Clutter.KEY_Escape);
    await key(Clutter.KEY_Control_L, Clutter.KEY_3); await wait(800); await shot('columns'); log('done');
}}
