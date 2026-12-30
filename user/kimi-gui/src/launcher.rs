//! Launcher layout and its matching hit regions. Icons use the saved slot
//! numbers even when a row has been partially emptied by dragging.

use super::*;
use crate::icons::{self, Icon};

pub(super) fn dock_top(height: i64) -> i64 {
    height - draw::navigation_height(height) - if height < 660 { 78 } else { 100 }
}

pub(super) fn metrics(ui: &Ui, height: i64) -> (i64, i64, i64) {
    metrics_for(ui,ui.home_page,height)
}

fn metrics_for(ui:&Ui,page:usize,height:i64)->(i64,i64,i64) {
    let third = page == 2 || ui.edit_mode || ui.settings.pet
        || matches!(ui.layout.page(page).get(8), Some(slot) if *slot != Slot::Empty);
    let rows = if third { 3 } else { 2 };
    let end = dock_top(height)-42;
    let available = end - if height < 660 { 100 } else { height * 35 / 100 };
    let gap = (available / rows).clamp(64, 116);
    let size = (gap-36).clamp(34, 66);
    (end - rows * gap, gap, size)
}

pub(super) fn grid(ui:&Ui, width:i64, height:i64, index:usize) -> (i64,i64) {
    grid_for(ui,ui.home_page,width,height,index)
}

fn grid_for(ui:&Ui,page:usize,width:i64,height:i64,index:usize)->(i64,i64) {
    let (top,gap,_) = metrics_for(ui,page,height);
    let col = (index % 4) as i64;
    let row = (index / 4) as i64;
    (width/2 + (2*col-3)*55, top + gap/2 + row*gap)
}

pub(super) fn search_y(s:&Screen) -> i64 {
    if s.logical_height() < 660 { 48 } else { s.sy(195).min(232) }
}

pub(super) fn search_hit(s:&Screen, ui:&Ui, (x,y):(i64,i64)) -> bool {
    if ui.searching { return (22..458).contains(&x) && (58..118).contains(&y); }
    let top = search_y(s);
    !ui.edit_mode && ui.folder_view.is_none() && (26..272).contains(&x) && (top..top+50).contains(&y)
}

pub(super) fn music_y(s:&Screen) -> i64 { search_y(s) + 64 }

pub(super) fn show_music(s:&Screen, ui:&Ui) -> bool {
    let y = music_y(s);
    ui.settings.music_widget && apps::has_music(&ui.apps.music)
        && y+64 <= metrics(ui,s.logical_height()).0 && !ui.edit_mode
}

pub(super) fn result(ui:&Ui, want:usize) -> Option<AppKind> {
    let q = &ui.search_query[..ui.search_len];
    // Respect a customised Home layout. Folders participate, dock duplicates
    // do not get a second result.
    let mut seen = 0u32;
    let mut index = 0;
    for &slot in ui.layout.grid.iter().chain(&ui.layout.grid2).chain(&ui.layout.dock) {
        let apps = match slot {
            Slot::Empty => continue,
            Slot::App(ref app) => core::slice::from_ref(app),
            Slot::Folder(f) => {
                let folder = &ui.layout.folders[f as usize];
                &folder.members[..folder.count]
            }
        };
        for &app in apps {
            let bit = 1u32 << app.index();
            if seen & bit != 0 { continue; }
            seen |= bit;
            if q.is_empty() || app.label().as_bytes().windows(q.len()).any(|w| w.eq_ignore_ascii_case(q)) {
                if index == want { return Some(app); }
                index += 1;
            }
        }
    }
    None
}

pub(super) fn result_hit(ui:&Ui,(x,y):(i64,i64)) -> Option<AppKind> {
    if ui.renaming_folder.is_some() || !(20..460).contains(&x) || !(148..412).contains(&y) {
        return None;
    }
    result(ui, ((y-148)/66) as usize)
}

pub(super) fn search(s:&Screen,ui:&Ui) {
    s.set_app_space(true);
    let rename = ui.renaming_folder.is_some();
    s.fill(0,0,480,800,BLACK());
    s.round_rect(20,56,440,62,24,SURFACE());
    icons::draw(s, Icon::Search, 36,75,24,MUTED());
    let text = str_of(&ui.search_query[..ui.search_len]);
    let mut shown = text;
    while !shown.is_empty() && Screen::measure(shown,19)>274 {
        shown = &shown[shown.chars().next().unwrap().len_utf8()..];
    }
    if shown.is_empty() {
        s.label(74,74, if rename { "Folder name" } else { "Search apps or the web" }, 19,MUTED());
    } else {
        let end=s.label(74,74,shown,19,TEXT());
        s.round_rect(end+2,75,2,24,1,ACCENT());
    }
    s.round_rect(364,64,88,46,19,ACCENT());
    s.centered(408,87, if rename { "Save" } else { "Web" },17,ON_ACCENT());
    if !rename {
        for index in 0..4 {
            let Some(app) = result(ui,index) else {
                if index == 0 {
                    s.centered(240,202,"No matching apps",21,TEXT());
                    s.centered(240,238,"Tap Web to search online",16,MUTED());
                }
                break;
            };
            let cy = 181+index as i64*66;
            if ui.press.map(|p| result_hit(ui, (p.0,s.app_y(p.1)))) == Some(Some(app)) {
                s.round_rect(20,cy-31,440,62,20,SURFACE_HI());
            }
            app_icons::draw(s,app,54,cy,44,false);
            s.label(94,cy-13,app.label(),20,TEXT());
            icons::draw(s,Icon::ArrowRight,411,cy-10,20,MUTED());
        }
    }
    s.set_app_space(false);
}

pub(super) fn header(s:&Screen, ui:&Ui, clock:[u64;7]) {
    let h = s.logical_height();
    let bright = wallpaper::bright_sky(ui.settings.wallpaper);
    let ink = if bright { 0x14254c } else { 0xfffdff };
    let y = search_y(s);
    if h >= 660 {
        let mut buf = [0;5];
        let (t, period) = system_bar::time(clock,&ui.settings,&mut buf);
        let size = if h < 750 { 61 } else { 74 };
        let top = (y - size - 79).max(37);
        let end = s.label(25,top,t,size,ink);
        if !period.is_empty() { s.label(end+6,top+size-19,period,17,ink); }
        let mut date = [0;32];
        s.label(30,top+size+6,system_bar::date(clock,&mut date),19,ink);
        if let Some((temp,cond)) = apps::home_weather(&ui.apps.weather) {
            let mut buf=[0;20];
            let ty = top + size + 37;
            let end=s.label(30,ty,format_i64(temp,&mut buf),17,ink);
            let end=s.label(end,ty,"°",17,ink);
            s.label_fit(end+8,ty,cond,17,190,ink);
        }
    }
    if ui.edit_mode {
        s.round_rect(24,y,300,50,25,BLACK());
        s.label(42,y+13,"Rearrange apps",18,TEXT());
        s.round_rect(226,y+5,92,40,20,ACCENT());
        s.centered(272,y+25,"Done",17,ON_ACCENT());
    } else {
        let down = ui.press.is_some_and(|p| search_hit(s,ui,p));
        let fg = if bright { 0x19284a } else { 0xffffff };
        let bg = if bright { 0xf9fbff } else { 0x13173f };
        s.round_rect_blend(26,y,246,50,25,fg, if bright { 48 } else { 85 });
        s.round_rect_blend(27,y+1,244,48,24,bg,if down { 230 } else { 195 });
        icons::draw(s,Icon::Search,44,y+13,24,fg);
        s.label(80,y+13,"Search",18,fg);
        if show_music(s,ui) {
            let (title,_,playing,progress) = apps::home_music(&ui.apps.music);
            let y = music_y(s);
            s.round_rect(26,y,282,62,23,SURFACE());
            app_icons::draw(s,AppKind::Music,57,y+31,40,false);
            s.label_fit(88,y+11,title,17,146,TEXT());
            s.round_rect(88,y+42,138,4,2,SURFACE_MAX());
            s.round_rect(88,y+42,138*progress/1000,4,2,ACCENT());
            draw_play(s,275,y+31,playing);
        }
    }
}

fn caption(s:&Screen,ui:&Ui,x:i64,y:i64,label:&str) {
    if !ui.settings.labels || label.is_empty() { return; }
    let em = ui.settings.text_size(16).min(if s.logical_height()<660 {13} else {18});
    let mut shown = label;
    while !shown.is_empty() && Screen::measure(shown,em) > 107 {
        shown = &shown[..shown.char_indices().next_back().unwrap().0];
    }
    let left=x-Screen::measure(shown,em)/2;
    s.label(left,y+1,shown,em,0x0d1029);
    s.label(left,y,shown,em,0xfffdff);
}

pub(super) fn grid_and_dock(s:&Screen, ui:&Ui) {
    let (w,h)=(s.width(),s.logical_height());

    let press = ui.press.filter(|_| !ui.shade && ui.motion.pager.value==0 && (ui.touch.0-ui.gesture.start_x).abs()<18 &&
        (ui.touch.1-ui.gesture.start_y).abs()<18);
    let picked=press.and_then(|p| home_slot_hit(s,ui,p)).map(|p|p.0);
    let drag=ui.drag.map(|d| d.from);
    let hover=if DRAG_BG_CAPTURE.load(Ordering::Relaxed)==1 { None } else { ui.drag.and_then(|d|d.hover) };
    let jiggle=if ui.settings.animations && ui.edit_mode { (k::uptime_ms()/145%2) as i64*2-1 } else { 0 };
    let offset=ui.motion.pager.value;
    let mut page=ui.home_page;
    for side in 0..2 {
        let dx=if side==0 {offset} else if offset<0 && page<2 {
            page+=1;
            offset+w
        } else if offset>0 && page>0 {
            page-=1;
            offset-w
        } else {break;};
        let (_,_,size)=metrics_for(ui,page,h);
    if page == 2 {
        let count=apps::launcher_count(&ui.apps);
        for i in 0..(count+1).min(12) {
            let (x,y)=grid_for(ui,page,w,h,i);
            let x=x+dx;
            let down=press.and_then(|p|plugin_home_hit(s,ui,p))==Some(i);
            app_icons::draw(s,AppKind::Plugins,x,y,size,down);
            let name=if i==0 { "Manage" } else { apps::launcher_name(&ui.apps,i-1) };
            caption(s,ui,x,y+size/2+5,name);
        }
        if count==0 {
            let (_,cy) = grid_for(ui,page,w,h,5);
            s.round_rect_blend(90+dx,cy-22,300,44,22,0x10132e,210);
            s.centered(w/2+dx,cy,"No plugins installed",17,0xf5f3ff);
        }
    } else {
        for (i,&slot) in ui.layout.page(page).iter().enumerate() {
            let loc=if page==1 { Loc::Grid2(i) } else { Loc::Grid(i) };
            let (x,y)=grid_for(ui,page,w,h,i);
            let x=x+dx;
            let x=x+if i%2==0 {jiggle} else {-jiggle};
            if hover==Some(loc) || (ui.edit_mode && (slot==Slot::Empty || drag==Some(loc))) {
                s.round_rect_blend(x-size/2-6,y-size/2-6,size+12,size+12,22,0xffffff,
                    if hover==Some(loc) {120} else {45});
            }
            if drag==Some(loc) { continue; }
            draw_slot_icon(s,ui,slot,x,y,size,picked==Some(loc));
            caption(s,ui,x,y+size/2+5,slot_label(ui,slot));
        }
    }
    }
    let top=dock_top(h);
    for page in 0..3 {
        let x=w/2-26+page as i64*26;
        s.round_rect_blend(x-3,top-25,6,6,3,0xffffff,134);
    }
    let position=ui.home_page as i64*26-offset*26/w;
    s.round_rect(w/2-35+position.clamp(0,52),top-25,18,6,3,0xffffff);
    let dh=if h < 660 {68} else {86};
    s.round_rect_blend(19,top,442,dh,dh*39/100,0xdad5ff,130);
    s.round_rect_blend(20,top+1,440,dh-2,dh*39/100,0x141832,218);
    for (i,&slot) in ui.layout.dock.iter().enumerate() {
        let loc=Loc::Dock(i);
        if drag==Some(loc) { continue; }
        let (x,y)=dock_center(h,i);
        if hover==Some(loc) { s.ring(x,y,36,2,0xffd0de); }
        draw_slot_icon(s,ui,slot,x+jiggle,y,dh-24,picked==Some(loc));
    }
}

pub(super) fn dock_center(height:i64, index:usize) -> (i64,i64) {
    (78 + index as i64 * 108, dock_top(height)+if height < 660 {34} else {43})
}
