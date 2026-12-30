// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
    await wait(300); Main.overview.hide();
    const w = await win(/navigator/i); await wait(600); w.activate(global.get_current_time()); w.move_resize_frame(true, 300, 120, 1100, 700);
    for (let last = '', i = 0; i < 650; i++) { await wait(100); let n = ''; try { n = new TextDecoder().decode(GLib.file_get_contents(`${O}/step`)[1]); } catch { } if (n && n !== last) { last = n; if (n === 'end') break; await wait(250); await shot(n); } }
    log('done');
}}
