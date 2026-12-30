//! Short launch animation. Draw the same mark on the About page.
use crate::{draw::Screen,motion,theme};
pub const HOLD_MS:u64=720;
/// Start time of the current splash, in milliseconds, or `u64::MAX` when the
/// splash is not running.
static mut START_MS: u64 = u64::MAX;

/// Mark the splash as started at `now_ms`.
pub fn begin(now_ms: u64) {
    // SAFETY: only the GUI thread touches the splash state.
    unsafe { START_MS = now_ms };
}

/// Stop showing the splash; the real scene takes over.
pub fn finish() {
    // SAFETY: only the GUI thread touches the splash state.
    unsafe { START_MS = u64::MAX };
}

/// True while the splash should still be drawn.
pub fn active(now_ms: u64) -> bool {
    // SAFETY: only the GUI thread touches the splash state.
    let start = unsafe { START_MS };
    if start == u64::MAX {
        return false;
    }
    now_ms.saturating_sub(start) < HOLD_MS
}

/// Milliseconds since the splash started (0 when it is not running).
pub fn elapsed(now_ms: u64) -> u64 {
    // SAFETY: only the GUI thread touches the splash state.
    let start = unsafe { START_MS };
    if start == u64::MAX {
        0
    } else {
        now_ms.saturating_sub(start)
    }
}

pub fn mark(s:&Screen,x:i64,y:i64,size:i64) {
    let u=|v:i64| v*size/100;
    let outline=0x31295a;
    let cream=0xfff6e8;
    s.round_gradient(x-size/2,y-size/2,size,size,u(33),0xd4caff,0x9183f3);
    for sign in [-1,1] {
        s.line(x+sign*u(26),y-u(21),x+sign*u(17),y-u(4),u(17),cream);
        s.line(x+sign*u(26),y-u(21),x+sign*u(27),y-u(4),u(15),cream);
        s.circle(x+sign*u(25),y-u(15),u(6),0xffacbb);
    }
    s.round_rect(x-u(35),y-u(14),u(70),u(45),u(22),cream);
    for sign in [-1,1] {
        s.line(x+sign*u(14),y+u(3),x+sign*u(14),y+u(8),u(6),outline);
        s.line(x+sign*u(18),y+u(15),x+sign*u(23),y+u(15),u(5),0xff93a8);
        s.line(x,y+u(11),x+sign*u(5),y+u(15),u(3),outline);
    }
    s.line(x+u(7),y-u(23),x+u(7),y-u(39),u(4),0xfff6bb);
    s.line(x,y-u(31),x+u(14),y-u(31),u(4),0xfff6bb);
}

pub fn draw(s:&Screen,ms:u64) {
    s.set_app_space(false);
    let (w,h)=(s.width(),s.height());
    let cx=w/2;
    let cy=h*43/100;
    s.gradient(0,0,w,h,theme::BLACK(),theme::ACCENT_DIM());
    let arrival=motion::ease(ms,335);
    mark(s,cx,cy+27*(65536-arrival)/65536,96+10*arrival/65536);
    s.centered(cx,cy+109,"KimiOS",36,theme::TEXT());
    let progress=motion::ease(ms,HOLD_MS);
    s.round_rect(cx-62,h-78,124,5,3,theme::SURFACE_MAX());
    s.round_rect(cx-62,h-78,124*progress/65536,5,3,theme::ACCENT());
}
