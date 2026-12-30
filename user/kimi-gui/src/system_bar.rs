//! System chrome lives outside the 480x800 app viewport. Each third of the
//! bottom strip is a touch target, including when the keyboard is visible.

use super::*;
use crate::icons::{draw, Icon};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Button { Back, Home, Recents }

pub(super) fn hit(s: &Screen, ui: &Ui, point: (i64,i64)) -> Option<Button> {
    if point.1 < s.content_height() || ui.scene == Scene::Lock { return None; }
    Some(button(point.0 * 3 / s.width(), ui.settings.reverse_buttons))
}

fn button(slot: i64, reverse: bool) -> Button {
    match if reverse { 2-slot } else { slot } {
        0 => Button::Back,
        1 => Button::Home,
        _ => Button::Recents,
    }
}

pub(super) fn navigation(s: &Screen, ui: &Ui) {
    s.set_app_space(false);
    if ui.scene == Scene::Lock { return; }
    let top = s.content_height();
    let h = s.logical_height() - top;
    let cy = top + h/2;
    let over_art = matches!(ui.scene, Scene::Home | Scene::Recents) && !ui.shade && !ui.osk;
    let bg = if over_art { 0x11142b } else if ui.osk && !ui.shade { theme::PANEL() } else { BLACK() };
    let ink = if over_art { 0xf9f8ff } else { TEXT() };
    if over_art {
        s.fill_alpha(0, top, s.width(), h, bg, 192);
    } else {
        s.fill(0, top, s.width(), h, bg);
    }
    let pressed = ui.press.and_then(|p| hit(s, ui, p)).filter(|_| {
        (ui.touch.1-ui.gesture.start_y).abs() < 18 && (ui.touch.0-ui.gesture.start_x).abs() < 50
    });
    for slot in 0..3 {
        let cx = (2 * slot + 1) * s.width() / 6;
        let key = button(slot, ui.settings.reverse_buttons);
        let down = pressed == Some(key);
        if down {
            s.round_rect_blend(cx-38, cy-20, 76, 40, 20, ink, 36);
        }
        let fg = if down { if over_art { 0xd7cbff } else { ACCENT() } } else { ink };
        match key {
            Button::Back if ui.osk && !ui.shade => {
                s.line(cx-10, cy-4, cx, cy+6, 3, fg);
                s.line(cx, cy+6, cx+10, cy-4, 3, fg);
            }
            Button::Back => {
                s.line(cx-10, cy, cx+7, cy-10, 2, fg);
                s.line(cx+7, cy-10, cx+7, cy+10, 2, fg);
                s.line(cx+7, cy+10, cx-10, cy, 2, fg);
            }
            Button::Home => s.ring(cx, cy, 11, 2, fg),
            Button::Recents => s.round_outline(cx,cy,22,5,2,fg),
        }
    }
}

pub(super) fn time<'a>(clock: [u64;7], settings: &Settings, buf: &'a mut [u8;5]) -> (&'a str, &'static str) {
    let hour = clock[4] % 24;
    if settings.clock_24 {
        format_time(hour, clock[5], buf);
        (str_of(buf), "")
    } else {
        let hr = (hour + 11) % 12 + 1;
        format_time(hr, clock[5], buf);
        (str_of(&buf[if hr < 10 {1} else {0}..]), if hour >= 12 { "PM" } else { "AM" })
    }
}

pub(super) fn date(clock: [u64;7], buf: &mut [u8;32]) -> &str {
    const DAYS: [&str;7] = ["Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"];
    const MONTH: [&str;12] = ["January","February","March","April","May","June","July",
        "August","September","October","November","December"];
    let (m,d) = (clock[2].clamp(1,12),clock[3].clamp(1,31));
    let wd = weekday(clock[1].max(1),m,d);
    let n = put_bytes(buf, 0, DAYS[wd].as_bytes());
    let n = put_bytes(buf, n, b", ");
    let n = put_bytes(buf, n, MONTH[m as usize-1].as_bytes());
    let n = put_bytes(buf, n, b" ");
    let n = put_dec(buf, n, d as usize);
    str_of(&buf[..n])
}

pub(super) fn status(s: &Screen, clock: [u64;7], ui: &Ui) {
    s.set_app_space(false);
    let above_art = matches!(ui.scene, Scene::Home | Scene::Lock) && !ui.searching && !ui.shade;
    let ink = if above_art {
        if wallpaper::bright_sky(ui.settings.wallpaper) { 0x14254c } else { 0xffffff }
    } else if ui.scene == Scene::Recents && !ui.shade { 0xffffff } else { TEXT() };
    let mut buf = [0;5];
    let (t, suffix) = time(clock,&ui.settings,&mut buf);
    let mut left = 12;
    if !above_art {
        left=s.label(22,6,t,16,ink);
        if !suffix.is_empty() {left=s.label(left+4,9,suffix,12,ink);}
    }
    if ui.notice_count > 0 && !ui.settings.dnd && ui.scene != Scene::Lock && !ui.shade {
        for i in 0..ui.notice_count.min(3) {
            draw(s, icon_for(ui.notices[i].app), left + 10 + i as i64 * 20, 8, 16, ink);
        }
    }
    if above_art && ui.settings.wallpaper == theme::SPRING {
        // Blossom petals cross this corner of the sky. Keep the status marks
        // legible even when the battery is nearly empty.
        let start=s.width()-if ui.power.is_some() && ui.settings.battery_percent {150}else{106};
        s.round_rect_blend(start,2,s.width()-start-10,28,14,0xedfaff,221);
    }
    let mut right = s.width()-22;
    if let Some((percent, charging)) = ui.power {
        let color = if charging {
            if above_art && !wallpaper::bright_sky(ui.settings.wallpaper) { 0x9dffe1 } else { GREEN() }
        } else if percent <= 15 { RED() } else { ink };
        right -= 26;
        // One battery reading per refresh. Never display a fictitious charge.
        s.round_rect(right, 10, 24, 12, 4, color);
        s.round_rect(right+25, 13, 2, 6, 1, color);
        let gap = 20 - 20 * percent as i64 / 100;
        let inner = if above_art || (ui.scene == Scene::Recents && !ui.shade) { 0x222849 } else { BLACK() };
        if gap > 0 { s.round_rect(right + 22 - gap, 12, gap, 8, 2, inner); }
        if charging {
            s.line(right+14, 12, right+10, 16, 2, inner);
            s.line(right+10, 16, right+14, 16, 2, inner);
            s.line(right+14, 16, right+10, 20, 2, inner);
        }
        if ui.settings.battery_percent {
            let mut label = [0u8; 5];
            let n = put_dec(&mut label, 0, percent as usize);
            label[n] = b'%';
            let text = str_of(&label[..n+1]);
            right -= Screen::measure(text, 15) + 7;
            s.label(right, 6, text, 15, ink);
        }
        right -= 9;
    }
    for (show, glyph) in [(ui.settings_pages.wifi==Some(true), Icon::Wifi),
                          (ui.settings.dnd, Icon::Dnd)] {
        if show {
            right -= 21;
            draw(s,glyph,right,5,21,ink);
            right -= 4;
        }
    }
}

pub(super) fn read_power() -> Option<(u8, bool)> {
    let info = k::sysinfo()?[9];
    if info & 1 == 0 { return None; }
    Some((((info >> 8) & 255).min(100) as u8, (info & (1<<16)) != 0))
}
