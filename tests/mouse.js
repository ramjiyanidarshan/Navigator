// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
// Real mouse and keys: drags files, clicks the sidebar, opens menus. Looks at the disk to see what happened.
    await wait(300); Main.overview.hide();
    let w = await win(/navigator/i); await wait(1000);
    for (let i = 0; i < 60 && !(w.get_frame_rect().width > 800 && w.get_compositor_private()?.mapped); i++) { await wait(250); w = await win(/navigator/i); }
    Main.overview.hide(); w.activate(global.get_current_time()); await wait(2500);
    const H = GLib.get_home_dir() + '/', there = p => GLib.file_test(H + p, GLib.FileTest.EXISTS);
    const at = (x, y) => { const f = w.get_frame_rect(); mv(f.x + x, f.y + y); }, tile = n => [318 + 148 * n, 103], 
        // A busy computer may need a moment, so give each result up to six seconds to show.
        ok = async (name, good) => { for (let i = 0; i < 60 && !good(); i++) await wait(100); log(good() ? 'PASS' : 'FAIL', name); await wait(200); };
    // Like a hand: leaves at once, slows down, and settles on the target.
    const drag = async (from, to, ...keys) => {
        at(...from); await wait(200); ptr.notify_button(now(), 1, 1); await wait(20);
        for (let i = 1; i <= 40; i++) { const s = 1 - (1 - i / 40) ** 2; at(from[0] + (to[0] - from[0]) * s, from[1] + (to[1] - from[1]) * s); await wait(16); }
        for (const k of keys) kb.notify_keyval(now(), k, 1);
        for (let i = 0; i < 12; i++) { at(to[0] + i % 3, to[1] + i % 2); await wait(30); }
        ptr.notify_button(now(), 1, 0); await wait(100); for (const k of keys) kb.notify_keyval(now(), k, 0); await wait(1200);
    };
    // The tiles are Album, Notes, letter.txt, Picture.png.
    await shot('start');
    await drag(tile(3), tile(2)); await ok('a file dropped on a file stays', () => there('Picture.png') && there('letter.txt'));
    await drag(tile(2), tile(1), Clutter.KEY_Control_L); await ok('dragging with Ctrl copies', () => there('letter.txt') && there('Notes/letter.txt'));
    await drag(tile(2), tile(0)); await ok('dragging moves', () => !there('letter.txt') && there('Album/letter.txt'));
    await key(Clutter.KEY_Control_L, Clutter.KEY_z); await wait(800); await ok('undo puts it back', () => there('letter.txt') && !there('Album/letter.txt'));
    at(70, 158); await click(); await wait(700); await ok('the sidebar opens a place', () => w.get_title() === 'Computer');
    at(70, 98); await click(); await wait(700); await ok('the sidebar goes Home', () => w.get_title() === 'Home');
    at(...tile(0)); await click(); await click(); await wait(700); await ok('a double click opens a folder', () => w.get_title() === 'Album');
    await key(Clutter.KEY_BackSpace); await wait(500); await ok('Backspace goes up', () => w.get_title() === 'Home');
    at(...tile(3)); await click(3); await wait(500); await shot('menu'); await key(Clutter.KEY_Escape);
    await key(Clutter.KEY_Control_L, Clutter.KEY_2); await wait(700);
    const row = n => [100 + 230, 88 + 26 * n];
    await drag(row(2), row(0)); await ok('dragging works in the list', () => !there('letter.txt') && there('Album/letter.txt'));
    // Beside the files, dragging still draws a selection rectangle around them.
    await key(Clutter.KEY_Control_L, Clutter.KEY_1); await wait(700); await drag([240, 420], [700, 120]); await shot('rectangle');
    await key(Clutter.KEY_Delete); await wait(1000); await ok('a rectangle selects files', () => !there('Notes') && !there('Picture.png'));
    log('done');
}}
