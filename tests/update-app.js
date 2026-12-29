// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
// Navigator finds version 99.0.0, installs it by itself, and restarts into it. See the update part of run-all.sh.
    await wait(300); Main.overview.hide();
    const T = GLib.getenv('SHOT_OUT') + '/..', there = p => GLib.file_test(`${T}/${p}`, GLib.FileTest.EXISTS), read = p => new TextDecoder().decode(GLib.file_get_contents(`${T}/${p}`)[1]);
    const until = async (good, tries = 120) => { for (let i = 0; i < tries && !good(); i++) await wait(250); return good(); }, ok = (name, good) => log(good ? 'PASS' : 'FAIL', name);
    let w = await win(/navigator/i);
    ok('a new version is found and installed', await until(() => GLib.file_test(`${T}/home/.local/bin/navigator`, GLib.FileTest.EXISTS) && read('home/.local/bin/navigator').startsWith('#!/bin/sh')));
    await wait(1200); w = await win(/navigator/i); Main.overview.hide(); w.activate(global.get_current_time()); await wait(700); await shot('ready');
    ok('nothing is left beside it', GLib.spawn_command_line_sync(`ls -A ${T}/home/.local/bin`)[1].length === 'navigator\n'.length);
    // The Restart button of the message at the bottom.
    const f = w.get_frame_rect(); mv(f.x + 740, f.y + f.height - 82); await wait(200); await click();
    ok('Restart opens the new version', await until(() => there('restarted'), 40));
    ok('with the same folder', there('restarted') && read('restarted').trim() === GLib.get_home_dir());
    ok('and its window', (await until(() => global.get_window_actors().some(a => a.meta_window !== w && /navigator/i.test(a.meta_window.get_wm_class() ?? '')), 40)));
    log('done');
}}
