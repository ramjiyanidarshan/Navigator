// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
// Pictures of the main menu and the About window. Usage: run.sh WORKDIR tests/about.js path/to/navigator
    await wait(300); Main.overview.hide();
    let w = await win(/navigator/i); await wait(1000);
    for (let i = 0; i < 60 && !(w.get_frame_rect().width > 800 && w.get_compositor_private()?.mapped); i++) { await wait(250); w = await win(/navigator/i); }
    Main.overview.hide(); await wait(500); w.activate(global.get_current_time()); await wait(1500);
    const f = w.get_frame_rect(); mv(f.x + f.width - 138, f.y + 22); await click(); await wait(600); await shot('menu');
    await key(Clutter.KEY_Up); await key(Clutter.KEY_Return); await wait(1500); await shot('about'); log('done');
}}
