// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
    await wait(300); Main.overview.hide();
    const w = await win(/navigator/i); await wait(900); w.activate(global.get_current_time()); w.move_resize_frame(true, 300, 120, 1100, 700); await wait(700);
    const f = w.get_frame_rect(); mv(f.x + f.width - 22, f.y + 22); await click(); await wait(600); await shot('menu'); await key(Clutter.KEY_Escape);
    GLib.file_set_contents(`${O}/step`, 'about'); await wait(1800); await shot('about'); log('done');
}}
