// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Small isolated D-Bus for the hidden test desktop: passes messages between test programs only.
use gtk::gio::{DBusCapabilityFlags, DBusMessage, DBusMessageFlags, DBusMessageType};
use gtk::glib::{self, prelude::*};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const BUS: &str = "org.freedesktop.DBus";
const ID: &[u8] = b"OK 0123456789abcdef0123456789abcdef\r\n";

struct Peer {
    stream: Mutex<UnixStream>,
    serial: AtomicU32,
}

impl Peer {
    fn pass(&self, m: &DBusMessage) {
        if let Ok(blob) = m.to_blob(DBusCapabilityFlags::NONE) {
            let _ = self.stream.lock().unwrap().write_all(&blob); // a program that has left is no problem
        }
    }

    /// Sends a message from the bus itself.
    fn send(&self, m: &DBusMessage) {
        m.set_sender(Some(BUS));
        m.set_serial(self.serial.fetch_add(1, Relaxed));
        self.pass(m);
    }
}

#[derive(Default)]
struct Bus {
    names: Mutex<BTreeMap<String, String>>,
    peers: Mutex<BTreeMap<String, Arc<Peer>>>,
}

impl Bus {
    fn everyone(&self) -> Vec<Arc<Peer>> {
        self.peers.lock().unwrap().values().cloned().collect()
    }

    fn owner_changed(&self, name: &str, old: &str, new: &str) {
        for peer in self.everyone() {
            let m = DBusMessage::new_signal("/org/freedesktop/DBus", BUS, "NameOwnerChanged");
            m.set_body(&(name, old, new).to_variant());
            peer.send(&m);
        }
    }

    fn client(&self, stream: UnixStream, me: &str) -> io::Result<()> {
        let mut input = BufReader::new(stream.try_clone()?);
        greet(&mut input, &stream)?;
        let peer = Arc::new(Peer { stream: Mutex::new(stream), serial: AtomicU32::new(1) });
        loop {
            let mut head = [0; 16];
            input.read_exact(&mut head)?;
            let number = |at: usize| {
                let four = [head[at], head[at + 1], head[at + 2], head[at + 3]];
                (if head[0] == b'l' { u32::from_le_bytes(four) } else { u32::from_be_bytes(four) }) as usize
            };
            let mut blob = head.to_vec();
            blob.resize(16 + number(12).next_multiple_of(8) + number(4), 0);
            input.read_exact(&mut blob[16..])?;
            let m = DBusMessage::from_blob(&blob, DBusCapabilityFlags::NONE).map_err(io::Error::other)?;
            self.handle(&m, me, &peer);
        }
    }

    fn handle(&self, m: &DBusMessage, me: &str, peer: &Arc<Peer>) {
        let to = m.destination().map(|d| d.to_string());
        let owner = to.as_ref().map(|d| self.names.lock().unwrap().get(d).unwrap_or(d).clone());
        let target = owner.and_then(|o| self.peers.lock().unwrap().get(&o).cloned());
        if let Some(target) = target {
            m.set_sender(Some(me));
            return target.pass(m);
        }
        if m.message_type() == DBusMessageType::Signal && to.is_none() {
            m.set_sender(Some(me));
            self.everyone().iter().for_each(|p| p.pass(m));
        }
        if m.message_type() != DBusMessageType::MethodCall {
            return;
        }
        let member = m.member().map(|k| k.to_string()).unwrap_or_default();
        let name = m.body().filter(|b| b.is_container() && b.n_children() > 0).and_then(|b| b.child_value(0).get::<String>()).unwrap_or_default();
        let (mut after, mut found) = (None, true);
        let owned = |n: &str| self.names.lock().unwrap().get(n).cloned().or_else(|| self.peers.lock().unwrap().contains_key(n).then(|| n.to_owned()));
        let body = match member.as_str() {
            _ if to.as_deref() != Some(BUS) => {
                found = false;
                None
            }
            "Hello" => {
                self.peers.lock().unwrap().insert(me.to_owned(), peer.clone());
                after = Some(me.to_owned());
                Some((me,).to_variant())
            }
            "RequestName" => {
                self.names.lock().unwrap().insert(name.clone(), me.to_owned());
                after = Some(name);
                Some((1u32,).to_variant())
            }
            "ReleaseName" => {
                self.names.lock().unwrap().remove(&name);
                Some((1u32,).to_variant())
            }
            "NameHasOwner" => Some((owned(&name).is_some(),).to_variant()),
            "GetNameOwner" => {
                let owner = owned(&name);
                found = owner.is_some();
                owner.map(|o| (o,).to_variant())
            }
            "ListNames" | "ListActivatableNames" => {
                let mut all = vec![BUS.to_owned()];
                all.extend(self.names.lock().unwrap().keys().cloned());
                all.extend(self.peers.lock().unwrap().keys().cloned());
                Some((all,).to_variant())
            }
            "AddMatch" | "RemoveMatch" | "UpdateActivationEnvironment" => None,
            _ => {
                found = false;
                None
            }
        };
        let reply = if found {
            m.new_method_reply()
        } else {
            let kind = if member == "GetNameOwner" { "NameHasNoOwner" } else { "ServiceUnknown" };
            m.new_method_error_literal(&format!("{BUS}.Error.{kind}"), "isolated test bus")
        };
        if let Some(body) = body {
            reply.set_body(&body);
        }
        if !m.flags().contains(DBusMessageFlags::NO_REPLY_EXPECTED) {
            reply.set_destination(Some(me));
            peer.send(&reply);
        }
        if let Some(name) = after {
            let got = DBusMessage::new_signal("/org/freedesktop/DBus", BUS, "NameAcquired");
            got.set_body(&(name.as_str(),).to_variant());
            got.set_destination(Some(me));
            peer.send(&got);
            if name != me {
                self.owner_changed(&name, "", me);
            }
        }
    }

    fn gone(&self, me: &str) {
        self.peers.lock().unwrap().remove(me);
        let lost: Vec<_> = self.names.lock().unwrap().extract_if(.., |_, owner| owner == me).map(|n| n.0).collect();
        lost.iter().for_each(|name| self.owner_changed(name, me, ""));
    }
}

/// The text part at the start of every connection.
fn greet(input: &mut impl BufRead, mut out: &UnixStream) -> io::Result<()> {
    input.read_exact(&mut [0])?;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let line = line.trim();
        out.write_all(match line {
            "BEGIN" => return Ok(()),
            _ if line.starts_with("AUTH") && !line.contains("EXTERNAL") => b"REJECTED EXTERNAL\r\n",
            _ if line.starts_with("AUTH") && line.split_whitespace().count() < 3 => b"DATA\r\n",
            _ if line.starts_with("AUTH") || line.starts_with("DATA") => ID,
            _ => b"ERROR\r\n",
        })?;
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: minibus SOCKET")?;
    let _ = std::fs::remove_file(&path);
    let bus = Arc::new(Bus::default());
    glib::set_prgname(Some("minibus"));
    for (n, stream) in UnixListener::bind(&path)?.incoming().enumerate() {
        let (bus, stream, me) = (bus.clone(), stream?, format!(":1.{}", n + 1));
        std::thread::spawn(move || {
            if let Err(e) = bus.client(stream, &me)
                && e.kind() != io::ErrorKind::UnexpectedEof
            {
                println!("{me} {e}");
            }
            bus.gone(&me);
        });
    }
    Ok(())
}
