//! In-game tools for WOLF RPG Editor games (F7: WOLF itself uses F8 for its title-bar info, and F4, F5, F9, F11, F12).
//! WOLF has no script layer, so the tools are two of GameTL's own common events written into empty slots of the English
//! copy's `CommonEvent.dat`: the tools event, which runs alongside the game every frame and opens its menu when F7 is
//! pressed, and a loader. The menu offers what WOLF itself lets an event change: walking through walls, walking speed,
//! instant text (system variables 9 and 11, message and picture text speed), a quick save slot (99), and going to a
//! place the game itself moves the hero to (its own transfers). Games set the hero's speed and the text speeds
//! themselves (every frame, or before every message), so switched-on settings are applied again every frame. WOLF loads
//! a save only from a normal event, so Quick load books the loader. Taking the tools out puts both slots back byte for
//! byte (the original trigger is kept in the description).
//!
//! Command layouts were checked against real WOLF 2.x/3.x/3.5 games and played in a WOLF 3 game; notes on the codes
//! from the MIT-licensed wolfrpg-map-parser (G1org1owo), no code copied. Key codes are WOLF's: DirectInput code + 100
//! (F7 = 165); with "this key only" the key input returns that code while the key is held, else 0.
use super::wolffmt::{self, CommonSpan, Walker};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "Data/BasicData/CommonEvent.dat";
const WATCHER: &str = "GameTL Tools (F7)";
const LOADER: &str = "GameTL Quick Load";
const MARKER: &str = "GameTL in-game tools; the slot was empty, trigger ";

const KEY_CODE: u32 = 165; // F7: WOLF itself uses F8 (title bar info), F4, F5, F9, F11, F12
const SPEED_KEY_CODE: u32 = 164; // F6 (DirectInput + 100), the game speed key of gametl-speed32
const QUICK_SLOT: u32 = 99;
const PER_PAGE: usize = 8;

// variables: this common event's own (Cself) numbers 0–4 and 10–99, strings 5–9; system variables
const CSELF: u32 = 1_600_000;
const SYS: u32 = 9_000_000;
const SYS_MESSAGE_SPEED: u32 = SYS + 9;
const SYS_PICTURE_TEXT_SPEED: u32 = SYS + 11;
const SYS_LOAD_OK: u32 = SYS + 24;
const SYS_FRAME_SKIP: u32 = SYS + 33;
const HERO_MOVE: u32 = 0xFFFF_FFFE; // the hero, for move routes (-1 is this event)
const HERO_TRANSFER: u32 = u32::MAX;
const COMMON_ID: u32 = 500_000;

// commands
const BLANK: u32 = 0;
const MESSAGE: u32 = 101;
const CHOICE: u32 = 102;
const CONDITION: u32 = 111;
const SET: u32 = 121;
const SET_STRING: u32 = 122;
const KEY: u32 = 123;
const TRANSFER: u32 = 130;
const LOOP: u32 = 170;
const BREAK: u32 = 171;
const EXIT: u32 = 172;
const MOVE: u32 = 201;
const RESERVE: u32 = 211;
const SAVE_LOAD: u32 = 220;
const CASE: u32 = 401;
const CANCEL_CASE: u32 = 421;
const LOOP_END: u32 = 498;
const BRANCH_END: u32 = 499;

// operators
const EQUALS: u32 = 2;
const ADD: u32 = 0x100;

/// Builds the command list of one event.
struct Program {
    extra: bool,
    utf8: bool,
    count: u32,
    bytes: Vec<u8>,
}

impl Program {
    fn new(w: &Walker) -> Program {
        Program { extra: wolffmt::has_extra(w), utf8: w.utf8, count: 0, bytes: Vec::new() }
    }

    fn command(&mut self, code: u32, args: &[u32], indent: u8, strings: &[&str], route: Option<&[u8]>) {
        self.count += 1;
        let b = &mut self.bytes;
        b.push(args.len() as u8 + 1);
        b.extend(code.to_le_bytes());
        for a in args {
            b.extend(a.to_le_bytes());
        }
        b.push(indent);
        b.push(strings.len() as u8);
        for s in strings {
            let raw = wolffmt::encode(s, self.utf8);
            b.extend((raw.len() as u32).to_le_bytes());
            b.extend(raw);
        }
        match route {
            None => b.push(0),
            Some(r) => {
                b.push(1);
                b.extend_from_slice(r);
            }
        }
        if self.extra {
            b.push(0);
        }
    }

    fn cmd(&mut self, code: u32, args: &[u32], indent: u8) {
        self.command(code, args, indent, &[], None);
    }

    fn end(&mut self, indent: u8) {
        self.cmd(BLANK, &[], indent);
    }

    /// `if var == value { body }` at `indent`.
    fn when(&mut self, var: u32, value: u32, indent: u8, body: impl FnOnce(&mut Program, u8)) {
        self.cmd(CONDITION, &[1, var, value, EQUALS], indent);
        self.cmd(CASE, &[1], indent);
        body(self, indent + 1);
        self.end(indent + 1);
        self.cmd(BRANCH_END, &[], indent);
    }

    /// `if var == value { yes } else { no }`.
    fn either(
        &mut self,
        var: u32,
        value: u32,
        indent: u8,
        yes: impl FnOnce(&mut Program, u8),
        no: impl FnOnce(&mut Program, u8),
    ) {
        self.cmd(CONDITION, &[1 | 0x10, var, value, EQUALS], indent);
        self.cmd(CASE, &[1], indent);
        yes(self, indent + 1);
        self.end(indent + 1);
        self.cmd(420, &[0], indent);
        no(self, indent + 1);
        self.end(indent + 1);
        self.cmd(BRANCH_END, &[], indent);
    }

    /// A choice window; the cancel key runs `cancel`. Cases are numbered from 2, as the editor writes them.
    fn choice(
        &mut self,
        items: &[String],
        indent: u8,
        mut case: impl FnMut(&mut Program, usize, u8),
        cancel: impl FnOnce(&mut Program, u8),
    ) {
        let labels: Vec<&str> = items.iter().map(String::as_str).collect();
        self.command(CHOICE, &[items.len() as u32], indent, &labels, None);
        for i in 0..items.len() {
            self.cmd(CASE, &[i as u32 + 2], indent);
            case(self, i, indent + 1);
            self.end(indent + 1);
        }
        self.cmd(CANCEL_CASE, &[0], indent);
        cancel(self, indent + 1);
        self.end(indent + 1);
        self.cmd(BRANCH_END, &[], indent);
    }

    fn repeat(&mut self, indent: u8, body: impl FnOnce(&mut Program, u8)) {
        self.cmd(LOOP, &[], indent);
        body(self, indent + 1);
        self.end(indent + 1);
        self.cmd(LOOP_END, &[], indent);
    }

    fn set(&mut self, var: u32, value: u32, indent: u8) {
        self.cmd(SET, &[var, value, 0, 0], indent);
    }

    fn set_string(&mut self, var: u32, text: &str, indent: u8) {
        self.command(SET_STRING, &[var, 0], indent, &[text], None);
    }

    fn message(&mut self, text: &str, indent: u8) {
        self.command(MESSAGE, &[], indent, &[text], None);
    }

    /// One move of the hero's route: [code, argc, args…, 01 00].
    fn hero_route(&mut self, code: u8, args: &[u32], indent: u8) {
        // the editor's defaults (speeds unchanged), "skip moves that can't be done", one move
        let mut r = vec![3, 3, 3, 0, 3, 0x02];
        r.extend(1u32.to_le_bytes());
        r.push(code);
        r.push(args.len() as u8);
        for a in args {
            r.extend(a.to_le_bytes());
        }
        r.extend([1, 0]);
        self.command(MOVE, &[HERO_MOVE], indent, &[], Some(&r));
    }

    fn finish(mut self) -> Vec<u8> {
        self.end(0);
        let mut out = self.count.to_le_bytes().to_vec();
        out.extend(self.bytes);
        out
    }
}

fn c(n: u32) -> u32 {
    CSELF + n
}

/// The tools event, run every frame alongside the game's own events. Settings that are switched on are applied again
/// each frame, after the game's own events (a higher id runs later): games set the hero's speed and the text speeds
/// themselves, often every frame or before every message. Cself0 = the key code while the key is held, Cself1 = last
/// frame's; a new press opens the menu.
fn watcher(w: &Walker, places: &[Place], loader: u32) -> Vec<u8> {
    let mut p = Program::new(w);
    // drawing skipped when the game falls behind (WOLF's "low spec", F5): what lets F6's faster clock speed up the game
    // logic too. Only once F6 has been pressed (Cself3 latches it): forcing it from the start made games that run fine
    // at normal speed draw about 15 frames a second.
    // The game saves its frame skip into Game.ini when it closes, so a skip switched on by an earlier F6 would stay on for
    // later starts: once, at the start, it goes back to off.
    p.when(c(4), 0, 0, |p, i| {
        p.set(SYS_FRAME_SKIP, 0, i);
        p.set(c(4), 1, i);
    });
    p.cmd(KEY, &[c(2), 0x1100, SPEED_KEY_CODE], 0);
    p.when(c(2), SPEED_KEY_CODE, 0, |p, i| p.set(c(3), 1, i));
    p.when(c(3), 1, 0, |p, i| p.set(SYS_FRAME_SKIP, 2, i));
    for (level, (speed, _)) in WALK_SPEEDS.iter().enumerate().skip(1) {
        p.when(c(WALK.0), level as u32, 0, |p, i| p.hero_route(0x1d, &[*speed], i));
    }
    p.when(c(INSTANT.0), 1, 0, |p, i| {
        p.set(SYS_MESSAGE_SPEED, INSTANT_SPEED, i);
        p.set(SYS_PICTURE_TEXT_SPEED, INSTANT_SPEED, i);
    });
    p.cmd(KEY, &[c(0), 0x1100, KEY_CODE], 0); // keyboard, this key only, its code while held, else 0
    p.when(c(0), KEY_CODE, 0, |p, i| {
        p.when(c(1), 0, i, |p, i| menu(p, places, loader, i));
    });
    p.cmd(SET, &[c(1), c(0), 0, 0], 0);
    p.finish()
}

/// WOLF loads a save only from a normal event (not one running alongside the game): Quick load books this one.
fn loader(w: &Walker) -> Vec<u8> {
    let mut p = Program::new(w);
    p.cmd(SAVE_LOAD, &[1, QUICK_SLOT], 0);
    p.when(SYS_LOAD_OK, 0, 0, |p, i| p.message("There's no quick save yet.", i));
    p.finish()
}

/// A place to go: map id, x, y and the label shown.
pub struct Place {
    pub map: u32,
    pub x: u32,
    pub y: u32,
    pub label: String,
}

fn toggle(
    p: &mut Program,
    i: u8,
    state: u32,
    label: u32,
    name: &str,
    on: impl Fn(&mut Program, u8),
    off: impl Fn(&mut Program, u8),
) {
    p.either(
        c(state),
        0,
        i,
        |p, i| {
            p.set(c(state), 1, i);
            on(p, i);
            p.set_string(c(label), &format!("{name}: ON"), i);
        },
        |p, i| {
            p.set(c(state), 0, i);
            off(p, i);
            p.set_string(c(label), &format!("{name}: OFF"), i);
        },
    );
}

const THROUGH: (u32, u32, &str) = (10, 5, "Walk through walls");
/// Walking speed: Cself11 is a level of `WALK_SPEEDS` (0: the game's own), its label in Cself6.
const WALK: (u32, u32) = (11, 6);
const INSTANT: (u32, u32, &str) = (12, 7, "Instant text");
const SAVED_SPEED: u32 = 13;
const SAVED_PICTURE_SPEED: u32 = 14;
const PAGE: u32 = 20;
/// Hero speeds: 3 is WOLF's normal walk; text speeds are characters per second (games use 100000 for "at once").
/// The levels Walking speed steps through: WOLF move speed (0–6) and the label. Games walk at 2–3 and dash at 3–4.
const WALK_SPEEDS: [(u32, &str); 5] = [(0, "game's own"), (3, "faster"), (4, "fast"), (5, "very fast"), (6, "fastest")];
const NORMAL_SPEED: u32 = 3;
const INSTANT_SPEED: u32 = 100_000;

fn walk_label(p: &mut Program, indent: u8) {
    for (level, (_, name)) in WALK_SPEEDS.iter().enumerate() {
        p.when(c(WALK.0), level as u32, indent, |p, i| p.set_string(c(WALK.1), &format!("Walking speed: {name}"), i));
    }
}

/// The menu, inside the tools event at `indent`.
fn menu(p: &mut Program, places: &[Place], loader: u32, indent: u8) {
    // the labels say the current state
    walk_label(p, indent);
    for (state, label, name) in [THROUGH, INSTANT] {
        p.either(
            c(state),
            0,
            indent,
            |p, i| p.set_string(c(label), &format!("{name}: OFF"), i),
            |p, i| p.set_string(c(label), &format!("{name}: ON"), i),
        );
    }
    let mut items: Vec<String> =
        vec!["\\cself[5]".into(), "\\cself[6]".into(), "\\cself[7]".into(), "Quick save".into(), "Quick load".into()];
    if !places.is_empty() {
        items.push("Go to a place…".into());
    }
    items.push("Close".into());
    let pages: Vec<&[Place]> = places.chunks(PER_PAGE).collect();
    p.repeat(indent, |p, i| {
        p.choice(
            &items,
            i,
            |p, k, i| match k {
                0 => toggle(
                    p,
                    i,
                    THROUGH.0,
                    THROUGH.1,
                    THROUGH.2,
                    |p, i| p.hero_route(0x26, &[], i),
                    |p, i| p.hero_route(0x27, &[], i),
                ),
                1 => {
                    // the next level; after the fastest, back to the game's own speed
                    p.cmd(SET, &[c(WALK.0), 1, 0, ADD], i);
                    p.when(c(WALK.0), WALK_SPEEDS.len() as u32, i, |p, i| {
                        p.set(c(WALK.0), 0, i);
                        p.hero_route(0x1d, &[NORMAL_SPEED], i);
                    });
                    walk_label(p, i);
                }
                2 => toggle(
                    p,
                    i,
                    INSTANT.0,
                    INSTANT.1,
                    INSTANT.2,
                    |p, i| {
                        p.cmd(SET, &[c(SAVED_SPEED), SYS_MESSAGE_SPEED, 0, 0], i);
                        p.cmd(SET, &[c(SAVED_PICTURE_SPEED), SYS_PICTURE_TEXT_SPEED, 0, 0], i);
                    },
                    |p, i| {
                        p.cmd(SET, &[SYS_MESSAGE_SPEED, c(SAVED_SPEED), 0, 0], i);
                        p.cmd(SET, &[SYS_PICTURE_TEXT_SPEED, c(SAVED_PICTURE_SPEED), 0, 0], i);
                    },
                ),
                3 => {
                    p.message(&format!("Saved in the quick slot ({QUICK_SLOT})."), i);
                    p.cmd(SAVE_LOAD, &[0, QUICK_SLOT], i);
                }
                4 => {
                    p.cmd(RESERVE, &[COMMON_ID + loader, 0], i);
                    p.cmd(EXIT, &[], i);
                }
                k if k == items.len() - 1 => p.cmd(BREAK, &[], i),
                _ => {
                    p.set(c(PAGE), 0, i);
                    p.repeat(i, |p, i| {
                        for (n, page) in pages.iter().enumerate() {
                            p.when(c(PAGE), n as u32, i, |p, i| {
                                let mut labels: Vec<String> = page.iter().map(|x| x.label.clone()).collect();
                                let more = n + 1 < pages.len();
                                if more {
                                    labels.push("More…".into());
                                }
                                labels.push("Back".into());
                                let last = labels.len() - 1;
                                p.choice(
                                    &labels,
                                    i,
                                    |p, k, i| {
                                        if k < page.len() {
                                            let x = &page[k];
                                            p.cmd(TRANSFER, &[HERO_TRANSFER, x.x, x.y, x.map, 0], i);
                                            p.cmd(EXIT, &[], i);
                                        } else if k == last {
                                            p.cmd(BREAK, &[], i);
                                        } else {
                                            p.cmd(SET, &[c(PAGE), 1, 0, ADD], i);
                                        }
                                    },
                                    |p, i| p.cmd(BREAK, &[], i),
                                );
                            });
                        }
                    });
                }
            },
            |p, i| p.cmd(BREAK, &[], i),
        );
    });
}

fn e(err: impl ToString) -> String {
    err.to_string()
}

fn text(w: &Walker, i: usize) -> &str {
    &w.texts[i].text
}

fn is_ours(w: &Walker, s: &CommonSpan) -> bool {
    text(w, s.description).starts_with(MARKER)
}

/// The command list of an untouched empty slot: one blank command.
fn blank_commands(w: &Walker) -> Vec<u8> {
    Program::new(w).finish()
}

fn is_empty_slot(w: &Walker, s: &CommonSpan) -> bool {
    text(w, s.name).is_empty()
        && text(w, s.description).is_empty()
        && w.data[s.trigger_at] & 0x0f == 0
        && w.data[s.commands.0..s.commands.1] == blank_commands(w)[..]
}

/// One event slot rewritten: trigger, name, commands, description.
struct Slot {
    span: usize,
    /// Trigger byte, condition variable (3 bytes) and the value it is compared with.
    trigger: [u8; 8],
    name: String,
    commands: Vec<u8>,
    description: String,
}

fn string_bytes(w: &Walker, s: &str) -> Vec<u8> {
    let raw = wolffmt::encode(s, w.utf8);
    let mut out = (raw.len() as u32).to_le_bytes().to_vec();
    out.extend(raw);
    out
}

fn rewrite(w: &Walker, slots: &[Slot]) -> Vec<u8> {
    // (start, end, new bytes), applied back to front
    let mut edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    for s in slots {
        let sp = &w.commons[s.span];
        let (name, desc) = (&w.texts[sp.name], &w.texts[sp.description]);
        edits.push((sp.trigger_at, sp.trigger_at + 8, s.trigger.to_vec()));
        edits.push((name.offset, name.offset + 4 + name.size, string_bytes(w, &s.name)));
        edits.push((sp.commands.0, sp.commands.1, s.commands.clone()));
        edits.push((desc.offset, desc.offset + 4 + desc.size, string_bytes(w, &s.description)));
    }
    edits.sort_by_key(|x| std::cmp::Reverse(x.0));
    let mut body = w.data.clone();
    for (a, b, new) in edits {
        body.splice(a..b, new);
    }
    wolffmt::pack(w, body)
}

fn trigger(w: &Walker, s: &CommonSpan) -> [u8; 8] {
    w.data[s.trigger_at..s.trigger_at + 8].try_into().unwrap()
}

/// The original trigger and condition value kept in our description, as 16 hex digits.
fn kept_trigger(w: &Walker, s: &CommonSpan) -> Option<[u8; 8]> {
    let hex = text(w, s.description).strip_prefix(MARKER)?.get(..16)?;
    let v = u64::from_str_radix(hex, 16).ok()?;
    Some(v.to_le_bytes())
}

/// Both slots back as they were.
fn restored(w: &Walker) -> Vec<Slot> {
    w.commons
        .iter()
        .enumerate()
        .filter(|(_, s)| is_ours(w, s))
        .map(|(i, s)| Slot {
            span: i,
            trigger: kept_trigger(w, s).unwrap_or_else(|| {
                let mut t = trigger(w, s);
                t[0] &= 0xf0;
                t
            }),
            name: String::new(),
            commands: blank_commands(w),
            description: String::new(),
        })
        .collect()
}

/// Places the game itself moves the hero to, one per map, named as the game names its maps.
pub fn places(copy: &Path, w: &Walker) -> Vec<Place> {
    let mut found: BTreeMap<u32, [u32; 3]> = BTreeMap::new();
    let mut add = |t: &[[u32; 3]]| {
        for x in t {
            found.entry(x[0]).or_insert(*x);
        }
    };
    let maps = copy.join("Data").join("MapData");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&maps)
        .into_iter()
        .flatten()
        .flatten()
        .map(|en| en.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mps")))
        .collect();
    files.sort();
    for f in files {
        if let Some(m) = std::fs::read(&f).ok().and_then(|d| wolffmt::walk_map(&d).ok()) {
            add(&m.transfers);
        }
    }
    add(&w.transfers);
    let names = map_names(copy);
    found
        .into_values()
        .map(|[map, x, y]| {
            let name = names.get(map as usize).map(|s| s.trim()).filter(|s| !s.is_empty());
            let label = match name {
                Some(n) if n.chars().count() > 28 => format!("{}…", n.chars().take(27).collect::<String>()),
                Some(n) => n.to_string(),
                None => format!("Map {map}"),
            };
            Place { map, x, y, label }
        })
        .collect()
}

/// The map names of the system database (its first type, "map settings"), by map id.
fn map_names(copy: &Path) -> Vec<String> {
    let base = copy.join("Data").join("BasicData");
    let (Ok(project), Ok(dat)) =
        (std::fs::read(base.join("SysDatabase.project")), std::fs::read(base.join("SysDatabase.dat")))
    else {
        return Vec::new();
    };
    let Ok(utf8) = wolffmt::db_utf8(&dat) else { return Vec::new() };
    match wolffmt::walk_project(&project, utf8) {
        Ok((_, types)) => types.into_iter().next().map(|t| t.data_names).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// The file with the tools in (on) or out (off); None when nothing changes.
fn read(raw: &[u8]) -> Result<Walker, String> {
    wolffmt::walk_common_events(raw).map_err(|err| match err {
        wolffmt::Error::Format(m) => format!("GameTL can't read this game's common events: {m}"),
        wolffmt::Error::Unreadable => "GameTL can't read this game's common events".into(),
    })
}

fn ours(w: &Walker) -> Vec<usize> {
    (0..w.commons.len()).filter(|i| is_ours(w, &w.commons[*i])).collect()
}

fn wanted(copy: &Path, raw: &[u8], on: bool) -> Result<Option<Vec<u8>>, String> {
    let mut w = read(raw)?;
    let found = ours(&w).len();
    if on && found != 0 && found != 2 {
        // half of an earlier install: put it back first
        w = read(&rewrite(&w, &restored(&w)))?;
    }
    let slots = if on {
        let mut picked = ours(&w);
        if picked.len() != 2 {
            // the last two empty slots
            picked = (0..w.commons.len()).rev().filter(|i| is_empty_slot(&w, &w.commons[*i])).take(2).collect();
            if picked.len() < 2 {
                return Err("This game has no free common event slots, so GameTL's tools can't be added.".into());
            }
        }
        let (watch, loader_at) = (picked[0].max(picked[1]), picked[0].min(picked[1]));
        let kept = |i: usize| kept_trigger(&w, &w.commons[i]).unwrap_or_else(|| trigger(&w, &w.commons[i]));
        let note = |t: [u8; 8]| format!("{MARKER}{:016x}", u64::from_le_bytes(t));
        let (tw, tm) = (kept(watch), kept(loader_at));
        // parallel, also while other events run, as long as its own Cself99 (never set) equals 0: the empty slot's
        // condition is "normal variable 0 = 0", which games change
        let mut parallel = [0x20 | 3, 0, 0, 0, 0, 0, 0, 0];
        parallel[1..4].copy_from_slice(&c(99).to_le_bytes()[..3]);
        let mut call = tm;
        call[0] &= 0xf0; // called only
        vec![
            Slot {
                span: watch,
                trigger: parallel,
                name: WATCHER.into(),
                commands: watcher(&w, &places(copy, &w), w.commons[loader_at].id),
                description: note(tw),
            },
            Slot { span: loader_at, trigger: call, name: LOADER.into(), commands: loader(&w), description: note(tm) },
        ]
    } else {
        restored(&w)
    };
    if slots.is_empty() {
        return Ok(None);
    }
    let out = rewrite(&w, &slots);
    Ok(if out == raw { None } else { Some(out) })
}

/// gametl-speed32.exe (with gametl_speedhook.dll next to it): starts a 32-bit game with F6 game speed. Packaged next to
/// the engine; when running from source, where `cargo build --target i686-pc-windows-msvc` in engine/speed32 puts it.
pub fn speed_launcher() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let here = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let built = here.join("../i686-pc-windows-msvc/release");
    [here, built]
        .into_iter()
        .map(|d| d.join("gametl-speed32.exe"))
        .find(|x| x.is_file() && x.with_file_name("gametl_speedhook.dll").is_file())
}

/// Whether a game program is 32-bit (the speed helper only goes into 32-bit games).
pub fn is_32bit(exe: &Path) -> bool {
    let Ok(d) = std::fs::read(exe) else { return false };
    let Some(at) = d.get(0x3c..0x40).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else {
        return false;
    };
    d.get(at..at + 6).is_some_and(|h| &h[..4] == b"PE  " && h[4..6] == [0x4c, 0x01])
}

/// A WOLF game: loose data (an unpacked copy) or packed `Data/BasicData.wolf` / `Data.wolf`.
pub fn is_wolf(copy: &Path) -> bool {
    let data = copy.join("Data");
    copy.join(FILE).is_file() || data.join("BasicData.wolf").is_file() || copy.join("Data.wolf").is_file()
}

/// Puts the tools into (on) or takes them out of (off) the English copy. True when something changed.
pub fn set_tools(copy: &Path, on: bool) -> Result<bool, String> {
    let f = copy.join(FILE);
    let Ok(raw) = std::fs::read(&f) else {
        if on {
            return Err(
                "This WOLF game's data is packed: use Make a Readable Copy… first, then GameTL's tools can be added."
                    .into(),
            );
        }
        return Ok(false);
    };
    match wanted(copy, &raw, on)? {
        None => Ok(false),
        Some(data) => {
            // never written into: the game folder's original is kept as a hard link
            crate::project::inplace::replace_bytes(&f, &data)?;
            Ok(true)
        }
    }
}

/// For Export as .zip: CommonEvent.dat without the tools.
pub fn without_tools(copy: &Path) -> Result<crate::play::gametools::Without, String> {
    let mut out = std::collections::HashMap::new();
    if let Ok(raw) = std::fs::read(copy.join(FILE))
        && let Some(data) = wanted(copy, &raw, false).map_err(e)?
    {
        out.insert(FILE.to_string(), Some(data));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own, removed afterwards.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Tmp {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let d = std::env::temp_dir().join(format!("gametl-wolftools-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A tiny CommonEvent.dat (WOLF 2.x, Shift-JIS) with `n` empty slots.
    fn common_events(n: u32, v35: bool) -> Vec<u8> {
        let mut body = n.to_le_bytes().to_vec();
        for id in 0..n {
            body.push(0x8e);
            body.extend(id.to_le_bytes());
            body.extend([0x20, 0x80, 0x84, 0x1e]); // call only, condition on variable 2000000
            body.extend([0; 7]);
            body.extend([1, 0, 0, 0, 0]); // name ""
            body.extend(1u32.to_le_bytes()); // one blank command
            body.extend([1, 0, 0, 0, 0, 0, 0, 0]);
            if v35 {
                body.push(0);
            }
            body.extend([1, 0, 0, 0, 0, 1, 0, 0, 0, 0]); // note2, description
            body.push(0x8f);
            body.extend([0; 4]); // arg names
            body.extend([0; 4]); // bytes
            body.extend([0; 4]); // arg choices
            body.extend([0; 4]); // arg numbers
            body.extend([0; 0x1d]);
            for _ in 0..100 {
                body.extend([1, 0, 0, 0, 0]);
            }
            body.push(0x91);
            body.extend([1, 0, 0, 0, 0]); // note
            body.push(0x91);
        }
        body.push(0x8f);
        let mut out = b"\x00\x57\x00\x00\x4f\x4c\x00\x46\x43\x00".to_vec();
        if v35 {
            out.push(0x93);
            let mut packed = (body.len() as u32).to_le_bytes().to_vec();
            let mut block = vec![0xf0];
            let rest = body.len() - 15;
            block.extend(std::iter::repeat_n(255u8, rest / 255));
            block.push((rest % 255) as u8);
            block.extend(&body);
            packed.extend((block.len() as u32).to_le_bytes());
            packed.extend(block);
            out.extend(packed);
        } else {
            out.push(0x8b);
            out.extend(body);
        }
        out
    }

    fn game(dir: &Path, v35: bool) {
        std::fs::create_dir_all(dir.join("Data/BasicData")).unwrap();
        std::fs::write(dir.join(FILE), common_events(4, v35)).unwrap();
    }

    #[test]
    fn tools_go_into_the_last_empty_slots_and_come_out_byte_for_byte() {
        for v35 in [false, true] {
            let dir = Tmp::new();
            game(dir.path(), v35);
            let before = std::fs::read(dir.path().join(FILE)).unwrap();
            assert!(set_tools(dir.path(), true).unwrap());
            assert!(!set_tools(dir.path(), true).unwrap(), "a second install changes nothing");
            let now = std::fs::read(dir.path().join(FILE)).unwrap();
            let w = wolffmt::walk_common_events(&now).unwrap();
            let names: Vec<&str> = w.commons.iter().map(|s| text(&w, s.name)).collect();
            assert_eq!(names, ["", "", LOADER, WATCHER]);
            let t = &w.data[w.commons[3].trigger_at..][..8];
            assert_eq!(
                t,
                [0x23, 0x63, 0x6a, 0x18, 0, 0, 0, 0],
                "the watcher runs in parallel, always, while Cself99 = 0"
            );
            assert_eq!(w.data[w.commons[2].trigger_at], 0x20, "the loader is only booked");
            let choices: Vec<&str> = w.texts.iter().filter(|t| t.code == CHOICE).map(|t| t.text.as_str()).collect();
            assert!(choices.contains(&"Quick save") && !choices.contains(&"Go to a place…"));
            let exported = without_tools(dir.path()).unwrap();
            assert_eq!(exported[FILE].as_deref(), Some(&before[..]));
            assert!(set_tools(dir.path(), false).unwrap());
            assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), before);
            assert!(!set_tools(dir.path(), false).unwrap());
        }
    }

    #[test]
    fn the_tools_event_books_the_loader() {
        let dir = Tmp::new();
        game(dir.path(), false);
        set_tools(dir.path(), true).unwrap();
        let w = wolffmt::walk_common_events(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        let watch = &w.commons[3];
        let mut p = Program::new(&w);
        p.cmd(KEY, &[c(0), 0x1100, KEY_CODE], 0);
        let cmds = &w.data[watch.commands.0..watch.commands.1];
        assert!(cmds.windows(p.bytes.len()).any(|x| x == &p.bytes[..]), "F7 is watched");
        let reserve = [&[3u8][..], &RESERVE.to_le_bytes(), &(COMMON_ID + 2).to_le_bytes(), &[0, 0, 0, 0]].concat();
        assert!(cmds.windows(reserve.len()).any(|x| x == &reserve[..]));
    }

    #[test]
    fn places_come_from_the_games_own_transfers() {
        let dir = Tmp::new();
        game(dir.path(), false);
        let mut w = wolffmt::walk_common_events(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        w.transfers = vec![[3, 10, 4], [3, 1, 1], [1, 5, 6]];
        let got: Vec<(u32, u32, u32, String)> =
            places(dir.path(), &w).into_iter().map(|p| (p.map, p.x, p.y, p.label)).collect();
        assert_eq!(got, [(1, 5, 6, "Map 1".into()), (3, 10, 4, "Map 3".into())]);
        let many: Vec<Place> = (0..20).map(|i| Place { map: i, x: 0, y: 0, label: format!("Map {i}") }).collect();
        let bytes = watcher(&w, &many, 2);
        assert!(bytes.windows(5).any(|x| x == b"More\xe2" || x == b"More\x81"));
    }

    #[test]
    fn only_32_bit_programs_get_the_speed_helper() {
        let dir = Tmp::new();
        let exe = |machine: [u8; 2]| {
            let mut d = vec![0u8; 0x48];
            d[..2].copy_from_slice(b"MZ");
            d[0x3c] = 0x40;
            d[0x40..0x44].copy_from_slice(b"PE  ");
            d[0x44..0x46].copy_from_slice(&machine);
            let f = dir.path().join(format!("{:02x}.exe", machine[0]));
            std::fs::write(&f, d).unwrap();
            f
        };
        assert!(is_32bit(&exe([0x4c, 0x01])));
        assert!(!is_32bit(&exe([0x64, 0x86])));
        assert!(!is_32bit(&dir.path().join("missing.exe")));
    }

    #[test]
    fn a_game_without_free_slots_is_told_so() {
        let dir = Tmp::new();
        std::fs::create_dir_all(dir.path().join("Data/BasicData")).unwrap();
        std::fs::write(dir.path().join(FILE), common_events(1, false)).unwrap();
        assert!(set_tools(dir.path(), true).unwrap_err().contains("no free common event slots"));
        let packed = Tmp::new();
        assert!(set_tools(packed.path(), true).unwrap_err().contains("Make a Readable Copy"));
        assert!(!set_tools(packed.path(), false).unwrap());
    }
}
