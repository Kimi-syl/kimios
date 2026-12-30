//! Time-based, interruptible shell motion. An event changes navigation state
//! immediately. The compositor translates two native-resolution frames with
//! integer copies, so expensive apps need not redraw at every animation tick.

use super::*;

pub(super) const FRAME_MS: u64 = 16;
const MAX_PIXELS:usize = draw::FRAME_PIXELS;
// Reuse the icon drag buffer for the outgoing scene. The incoming image is
// cached too, so the browser, maps and pet don't run inside a transition.
static mut DEST: [u32; MAX_PIXELS] = [0; MAX_PIXELS];

#[derive(Clone, Copy, PartialEq, Eq)]
struct View {
    scene: Scene,
    search: bool,
    folder: bool,
    keys: bool,
    settings: u8,
}

impl View {
    fn of(ui: &Ui) -> Self {
        Self {
            scene: ui.scene,
            search: ui.searching,
            folder: ui.folder_view.is_some(),
            keys: osk_panel(ui).is_some(),
            settings: if ui.scene == Scene::App(AppKind::Settings) {
                ui.settings_pages.page.index()
            } else { 0 },
        }
    }

    fn change(self, to: Self) -> Kind {
        if self.scene != to.scene {
            return match (self.scene, to.scene) {
                (Scene::Lock, _) => Kind::Unlock,
                (_, Scene::Lock) => Kind::Lock,
                (_, Scene::Recents) => Kind::Rise,
                (Scene::Recents, _) | (_, Scene::Home) => Kind::Fall,
                (Scene::App(_), _) => Kind::Forward,
                _ => Kind::Rise,
            };
        }
        if self.settings != to.settings {
            if to.settings == 0 { Kind::Back } else { Kind::Forward }
        } else if self.search != to.search {
            if to.search { Kind::Rise } else { Kind::Fall }
        } else if self.folder != to.folder {
            if to.folder { Kind::Forward } else { Kind::Back }
        } else if self.keys != to.keys {
            if to.keys { Kind::KeysUp } else { Kind::KeysDown }
        } else { Kind::Still }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind { Still, Rise, Fall, Forward, Back, Unlock, Lock, KeysUp, KeysDown }

/// Cubic deceleration in fixed point. Exact endpoints are important: a missed
/// or late frame must leave zero pixels of the previous screen in the result.
pub(super) fn ease(elapsed: u64, duration: u64) -> i64 {
    if duration == 0 || elapsed >= duration { return 65536; }
    let remaining = ((duration - elapsed) * 65536 / duration) as i64;
    65536 - (remaining * remaining * remaining >> 32)
}

pub(super) fn duration(p: &Settings, base: u64) -> u64 {
    if !p.animations { return 0; }
    match p.motion_speed { 0 => base*7/10, 2 => base*7/5, _ => base }
}

#[derive(Clone, Copy)]
pub(super) struct Tween {
    pub value: i64,
    start: i64,
    end: i64,
    at: u64,
    ms: u64,
}

impl Tween {
    pub const fn new() -> Self { Self { value:0, start:0, end:0, at:0, ms:0 } }
    pub fn set(&mut self, value:i64) { self.value=value; self.end=value; self.ms=0; }
    pub fn to(&mut self, end:i64, now:u64, ms:u64) {
        if ms == 0 || end==self.value { self.set(end); return; }
        self.start=self.value;
        self.end=end;
        self.at=now;
        self.ms=ms;
    }
    pub fn active(&self) -> bool { self.ms != 0 }
    pub fn advance(&mut self, now:u64) -> bool {
        if !self.active() { return false; }
        let elapsed = now.saturating_sub(self.at);
        self.value = self.start + ((self.end-self.start)*ease(elapsed,self.ms) >> 16);
        if elapsed>=self.ms { self.set(self.end); }
        true
    }
}

pub(super) struct State {
    view: Option<View>,
    kind: Kind,
    at: u64,
    ms: u64,
    pub pager: Tween,
    pub unlock: Tween,
    pub shade: Tween,
    pub displaced: Tween,
    pub row: Option<usize>,
}

impl State {
    pub const fn new() -> Self {
        Self {
            view: None, kind: Kind::Still, at:0, ms:0,
            unlock: Tween::new(), pager: Tween::new(), shade: Tween::new(), displaced: Tween::new(), row:None,
        }
    }
    pub fn active(&self) -> bool {
        self.unlock.active() || self.kind != Kind::Still || self.shade.active() || self.pager.active() || self.displaced.active()
    }
    pub fn tick(&mut self, now:u64) {
        self.pager.advance(now);
        self.unlock.advance(now);
        self.shade.advance(now);
        if self.displaced.advance(now) && !self.displaced.active() && self.displaced.value == 0 {
            self.row = None;
        }
    }
    pub fn reset(&mut self) {
        self.kind=Kind::Still;
        self.view=None;
        self.unlock.set(0);
        self.shade.set(0);
        self.pager.set(0);
        self.displaced.set(0);
        self.row=None;
    }
    pub fn row_offset(&self, index:usize) -> i64 {
        if self.row == Some(index) { self.displaced.value } else { 0 }
    }
}

fn cacheable(s:&Screen) -> bool {
    let (w,h)=s.physical_size();
    w > 0 && h > 0 && w*h <= MAX_PIXELS as i64 && !s.back_ptr().is_null()
}

// These fixed-size buffers belong to the GUI thread. Each cached row is
// tightly packed even when the host display has padded scanlines.
fn capture(s:&Screen, destination:*mut u32) {
    let (w,h) = s.physical_size();
    for row in 0..h {
        unsafe {
            core::ptr::copy_nonoverlapping(s.back_ptr().add((row*s.stride_pixels()) as usize),
                destination.add((row*w) as usize),w as usize);
        }
    }
}

pub(super) fn interrupt(s:&Screen, state:&mut State) {
    if state.kind == Kind::Still { return; }
    if cacheable(s) {
        compose(s,state.kind,65536);
    }
    state.kind=Kind::Still;
}

/// Returns true when this frame was presented by the compositor. Input always
/// takes precedence, including a quick second tap on an incoming app.
pub(super) fn frame(s:&Screen, ui:&mut Ui, clock:[u64;7], now:u64) -> bool {
    let next=View::of(ui);
    let old=ui.motion.view.replace(next);
    if !ui.settings.animations || ui.drag.is_some() || !cacheable(s) {
        ui.motion.kind=Kind::Still;
        return false;
    }
    if let Some(from)=old.filter(|old| *old != next) {
        ui.motion.kind=from.change(next);
        if ui.motion.kind == Kind::Still { return false; }
        ui.motion.ms=duration(&ui.settings, match ui.motion.kind {
            Kind::KeysUp | Kind::KeysDown => 175,
            Kind::Forward | Kind::Back => 210,
            Kind::Fall => 220,
            _ => 255,
        });
        capture(s,core::ptr::addr_of_mut!(DRAG_BG).cast::<u32>());
        ui.paint_bg=true;
        paint_frame(s,ui,clock);
        capture(s,core::ptr::addr_of_mut!(DEST).cast::<u32>());
        ui.motion.at=k::uptime_ms();
    }
    let kind=ui.motion.kind;
    if kind==Kind::Still { return false; }
    let progress=ease(now.saturating_sub(ui.motion.at),ui.motion.ms);
    if progress==65536 {
        ui.motion.kind=Kind::Still;
        ui.paint_bg=true;
        return false;
    }
    compose(s,kind,progress);
    true
}

fn compose(s:&Screen, kind:Kind, t:i64) {
    s.set_app_space(false);
    let (w,h)=s.physical_size();
    let old=core::ptr::addr_of!(DRAG_BG).cast::<u32>();
    let new=core::ptr::addr_of!(DEST).cast::<u32>();
    let bar=s.map_y(s.content_height());
    let end=if matches!(kind,Kind::Lock|Kind::Unlock) { h } else { bar };
    let keys=matches!(kind, Kind::KeysUp|Kind::KeysDown);
    let top=if keys { bar*keyboard::TOP/800 } else { s.map_y(32).min(end) };
    let horizontal=matches!(kind,Kind::Forward|Kind::Back);
    let reverse=matches!(kind, Kind::Back|Kind::Fall|Kind::KeysDown|Kind::Unlock);
    let distance=if horizontal {w} else {end-top};
    let delta=distance*(if reverse {t} else {65536-t})/65536;
    let (under,over)=if reverse {(new,old)} else {(old,new)};
    // Full frames, copied 1:1. Status and system navigation never slide
    // sideways with a page, and the keyboard only moves over its own area.
    for y in 0..h {
        unsafe {
            let dst=s.back_ptr().add((y*s.stride_pixels()) as usize);
            let row=(y*w) as usize;
            if y<top || y>=end || t==65536 {
                core::ptr::copy_nonoverlapping(new.add(row),dst,w as usize);
            } else if horizontal {
                let edge=delta as usize;
                let parallax=((w-delta)/5) as usize;
                core::ptr::copy_nonoverlapping(under.add(row+parallax),dst,edge);
                core::ptr::copy_nonoverlapping(over.add(row),dst.add(edge),w as usize-edge);
            } else {
                let source=if kind == Kind::Unlock || kind==Kind::Lock {
                    if y+delta < end { over.add(((y+delta)*w) as usize) } else { under.add(row) }
                } else if y-top < delta {
                    under.add(row)
                } else {
                    over.add(((y-delta)*w) as usize)
                };
                core::ptr::copy_nonoverlapping(source,dst,w as usize);
            }
        }
    }
    s.mark_full_dirty();
}

/// Use a padded, odd-width framebuffer. A copy that assumes a tightly packed
/// destination will damage either the next line or the sentinel padding.
#[cfg(not(target_os="none"))]
pub(super) fn probe()->bool {
    const W:usize=121;
    const H:usize=224;
    const STRIDE:usize=W+7;
    const PAD:u32=0x22223333;
    static mut FB:[u32;STRIDE*H]=[0;STRIDE*H];
    let fb=unsafe{&mut *core::ptr::addr_of_mut!(FB)};
    fb.fill(PAD);
    let screen=Screen::new(fb.as_mut_ptr() as u64,W as u64,H as u64,(STRIDE*4) as u64);
    for y in 0..H {
        for x in 0..W {fb[y*STRIDE+x]=(y*W+x+1) as u32;}
    }
    capture(&screen,core::ptr::addr_of_mut!(DRAG_BG).cast());
    for y in 0..H {
        for x in 0..W {fb[y*STRIDE+x]|=0x100000;}
    }
    capture(&screen,core::ptr::addr_of_mut!(DEST).cast());
    let mut last=0;
    for i in 0..=260 {
        let progress=ease(i,240);
        if progress<last || progress>65536 {return false;}
        last=progress;
    }
    if ease(0,200)!=0 || ease(0,0)!=65536 || ease(101,100)!=65536 {return false;}
    let mut value=Tween::new();
    value.to(480,1000,200);
    value.advance(1100);
    if value.value!=420 || !value.active(){return false;}
    value.to(0,1100,200);
    value.advance(1650);
    if value.value!=0 || value.active(){return false;}
    for kind in [Kind::Rise,Kind::Fall,Kind::Forward,Kind::Back,Kind::Lock,Kind::Unlock,Kind::KeysUp,Kind::KeysDown] {
        for t in [0,32768,65536] {
            compose(&screen,kind,t);
            for y in 0..H {
                if fb[y*STRIDE+W..y*STRIDE+STRIDE].iter().any(|&v|v!=PAD){return false;}
                for x in 0..W {
                    let p=fb[y*STRIDE+x];
                    let original=(y*W+x+1) as u32;
                    if t==65536 && p!=original|0x100000 {return false;}
                    if t==0 && y==H*3/4 && p!=original {return false;}
                    let sample=p&0xfffff;
                    if sample==0 || sample> (W*H) as u32 {return false;}
                }
            }
        }
    }
    true
}
