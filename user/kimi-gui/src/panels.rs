//! Shared surfaces for lock, banners and the notification shade.
use super::*;
use crate::icons::{self, Icon};

pub(super) const SLIDER:i64=301;
pub(super) const NOTICES:i64=394;
const STEP:i64=86;
const CARD:i64=78;
const BANNER:i64=98;

pub(super) fn notification(s:&Screen,p:&Settings,x:i64,y:i64,w:i64,app:AppKind,text:&str,age:&str,over_art:bool) {
    if over_art {
        s.round_rect_blend(x,y+4,w,CARD,24,0x080a20,80);
        s.round_rect_blend(x,y,w,CARD,24,SURFACE(),244);
    } else {
        s.round_rect(x,y,w,CARD,24,SURFACE());
    }
    app_icons::draw(s,app,x+40,y+38,45,false);
    s.label_fit(x+78,y+10,app.label(),p.text_size(18),w-177,TEXT());
    s.label_fit(x+78,y+40,text,p.text_size(16),w-94,MUTED());
    s.label(x+w-20-Screen::measure(age,14),y+13,age,14,MUTED());
}

pub(super) fn notice_row(ui:&Ui,app_y:i64)->Option<usize>{
    let y=app_y-NOTICES;
    if y<0 || y%STEP>=CARD { return None; }
    let row=(y/STEP) as usize;
    (row<ui.notice_count).then_some(row)
}

fn banner_y(ui:&Ui)->i64 {
    let now=k::uptime_ms();
    let start=now.saturating_sub(ui.toast_start);
    let left=ui.toast_until.saturating_sub(now);
    let t=if ui.toast_start==0 {65536} else {motion::ease(start,motion::duration(&ui.settings,195))};
    let exit=motion::ease(left,motion::duration(&ui.settings,155));
    BANNER-(65536-t.min(exit))*184/65536
}

pub(super) fn banner_hit(ui:&Ui,(x,y):(i64,i64))->bool {
    heads_up_visible(ui) && (16..464).contains(&x) && (banner_y(ui)..banner_y(ui)+CARD).contains(&y)
}

pub(super) fn heads_up(s:&Screen,ui:&Ui) {
    if !heads_up_visible(ui) {return;}
    s.set_app_space(true);
    let x=16+ui.motion.row_offset(NOTICE_MAX);
    let text=str_of(&ui.toast_text[..ui.toast_len as usize]);
    notification(s,&ui.settings,x,banner_y(ui),448,ui.toast_app,text,"now",true);
}

pub(super) fn lock(s:&Screen,clock:[u64;7],ui:&Ui) {
    let p=&ui.settings;
    let (w,h)=(s.width(),s.logical_height());
    let ink=if wallpaper::bright_sky(p.wallpaper) {0x202349} else {0xffffff};
    let lift=ui.motion.unlock.value;
    let mut buf=[0;5];
    let (time,ampm)=system_bar::time(clock,p,&mut buf);
    let mut date_buf=[0;32];
    let date=system_bar::date(clock,&mut date_buf);
    let top=(h/13).clamp(47,96)-lift/3;
    match theme::lock_style() {
        1 => {
            let em=if h<690 {68} else {84};
            let time_w=Screen::measure(time,em);
            let extra=if ampm.is_empty(){0}else{Screen::measure(ampm,18)+8};
            let end=s.label((w-time_w-extra)/2,top+24,time,em,ink);
            if extra!=0 {s.label(end+8,top+em,ampm,18,ink);}
            s.centered(w/2,top+em+49,date,19,ink);
        }
        2 => {
            let em=54;
            let extra=if ampm.is_empty(){0}else{Screen::measure(ampm,16)+6};
            let x=w-28-Screen::measure(time,em)-extra;
            let end=s.label(x,top,time,em,ink);
            if extra!=0 {s.label(end+6,top+36,ampm,16,ink);}
            s.label(w-30-Screen::measure(date,17),top+em+10,date,17,ink);
            s.round_rect(w-84,top+em+44,54,5,2,ink);
        }
        _ => {
            let em=if h<690 {72} else {94};
            let end=s.label(26,top,time,em,ink);
            if !ampm.is_empty() {s.label(end+8,top+em*3/4,ampm,19,ink);}
            s.label(32,top+em+7,date,20,ink);
        }
    }
    icons::draw(s,Icon::Lock,28,26-lift/3,25,ink);
    let count=if p.lock_alerts {ui.notice_count.min(2)} else {0};
    let now=k::uptime_ms();
    for i in 0..count {
        let item=&ui.notices[i];
        let y=h-111-(count-i) as i64*STEP-lift;
        let text=if p.previews {item.text()} else {"New notification"};
        notification(s,p,20,y,w-40,item.app,text,notice_age(now.saturating_sub(item.at_ms)),true);
    }
    let y=h-61-lift;
    s.line(w/2-9,y-21,w/2,y-28,3,0xffffff);
    s.line(w/2,y-28,w/2+9,y-21,3,0xffffff);
    let hint=if lift>=66 {"Release to unlock"}else if p.tap_unlock {"Tap or swipe up to unlock"}else{"Swipe up to unlock"};
    s.centered(w/2,y+6,hint,18,0xffffff);
}

fn tile_position(index:usize)->(i64,i64) {
    (20+index as i64%2*226,101+index as i64/2*82)
}
pub(super) fn tile_hit((px,py):(i64,i64))->Option<usize>{
    (0..4).find(|i| {let (x,y)=tile_position(*i); (x..x+214).contains(&px) && (y..y+72).contains(&py)})
}

pub(super) fn shade(s:&Screen,ui:&Ui,clock:[u64;7],offset:i64) {
    s.set_app_space(true);
    let y=offset;
    s.fill(0,y,480,800,BLACK());
    let mut date_buf=[0;32];
    let date=system_bar::date(clock,&mut date_buf);
    s.label_fit(24,y+47,date,22,308,TEXT());
    for (i,glyph) in [Icon::Lock,Icon::Settings].iter().enumerate(){
        let x=380+i as i64*56;
        s.circle(x,y+62,22,SURFACE());
        icons::draw(s,*glyph,x-12,y+50,24,TEXT());
    }
    let dark=!theme::is_light();
    let dnd=ui.settings.dnd;
    let wifi=ui.settings_pages.wifi;
    for (i,(name,detail,glyph,active)) in [
        ("Wi-Fi",ui.settings_pages.wifi_status(),Icon::Wifi,wifi==Some(true)),
        ("Bluetooth","Device settings",Icon::Bluetooth,false),
        ("Do Not Disturb",if dnd {"On"}else{"Off"},Icon::Dnd,dnd),
        ("Dark mode",if dark {"On"}else{"Off"},Icon::Moon,dark),
    ].iter().copied().enumerate() {
        let (x,top)=tile_position(i);
        let top=y+top;
        let fg=if active {ON_ACCENT()} else {TEXT()};
        let bg=if active {ACCENT()}else{SURFACE()};
        s.round_rect(x,top,214,72,24,bg);
        if ui.shade && ui.press.and_then(|p|tile_hit(app_point(s,p)))==Some(i) {
            s.round_rect_blend(x,top,214,72,24,fg,32);
        }
        icons::draw(s,glyph,x+17,top+22,28,if active {fg} else {ACCENT()});
        s.label(x+59,top+11,name,18,fg);
        s.label(x+59,top+37,detail,15,if active {fg} else {MUTED()});
    }
    settings_pages::slider(s,y+SLIDER,&ui.settings);
    s.label(25,y+351,"Notifications",20,TEXT());
    if ui.notice_count>0 {
        s.centered(415,y+365,"Clear all",16,ACCENT());
    } else {
        s.circle(240,y+523,43,SURFACE());
        icons::draw(s,Icon::Chat,219,y+502,42,ACCENT());
        s.centered(240,y+608,"No notifications",20,MUTED());
    }
    for (i,n) in ui.notices[..ui.notice_count].iter().enumerate(){
        let x=20+ui.motion.row_offset(i);
        notification(s,&ui.settings,x,y+NOTICES+i as i64*STEP,440,n.app,n.text(),
            notice_age(k::uptime_ms().saturating_sub(n.at_ms)),false);
    }
    s.round_rect(206,y+774,68,5,3,SURFACE_MAX());
}

pub(super) fn shade_tap(s:&Screen,ui:&mut Ui,pt:(i64,i64),clock:[u64;7]) {
    let (x,y)=pt;
    if (35..90).contains(&y) {
        if (352..408).contains(&x) { lock_screen(ui); }
        else if x>=408 {
            ui.settings_pages.open(settings_pages::Page::None);
            open_app(s,ui,AppKind::Settings,clock);
        }
        return;
    }
    let before=ui.settings;
    if let Some(i)=tile_hit(pt) {
        match i {
            0|1=>{
                if !cfg!(target_os="android") || !k::open_connection_settings(i==1) {
                    ui.settings_pages.open(if i==0 {settings_pages::Page::Wifi}else {settings_pages::Page::Bluetooth});
                    open_app(s,ui,AppKind::Settings,clock);
                } else {toggle_shade(s,ui,clock,false);}
            }
            2=>{ui.settings.dnd=!ui.settings.dnd;ui.toast_until=0;}
            _=>settings_pages::SettingsPages::toggle_dark(&mut ui.settings),
        }
        ui.settings.save_changes(&before);
        return;
    }
    if (343..391).contains(&y) && x>=360 && ui.notice_count>0 {
        ui.notices=[Notice::EMPTY;NOTICE_MAX];
        ui.notice_count=0;
        ui.toast_until=0;
    } else if let Some(i)=notice_row(ui,y) {
        let app=ui.notices[i].app;
        ui.toast_until=0;
        open_app(s,ui,app,clock);
    } else if y>=NOTICES+ui.notice_count as i64*STEP {
        toggle_shade(s,ui,clock,false);
    }
}

pub(super) fn recents(s:&Screen,ui:&Ui) {
    s.set_app_space(false);
    wallpaper::background(s,ui.settings.wallpaper);
    s.fill_alpha(0,0,s.width(),s.logical_height(),0x080b26,151);
    s.set_app_space(true);
    s.label(25,53,"Recent apps",30,0xffffff);
    if ui.recent_count==0 {
        s.round_rect_blend(48,287,384,198,32,0x10152c,197);
        icons::draw(s,Icon::Tabs,215,320,50,0xd6d0ff);
        s.centered(240,408,"No recent apps",22,0xffffff);
        s.centered(240,445,"Apps you open will appear here.",16,0xd4d8f4);
        return;
    }
    let shot=ui.recents[..ui.recent_count].iter().any(|app|recents_thumb::shot(*app).is_some());
    for i in ui.recents_scroll..(ui.recents_scroll+RC_PER_PAGE).min(ui.recent_count) {
        let app=ui.recents[i];
        let (x,y)=rc_rect(s,i-ui.recents_scroll);
        let x=x+ui.motion.row_offset(i);
        let cy=y+RC_ROW_H/2;
        let press=ui.press.and_then(|p|recents_card_at(s,ui,p))==Some(i);
        s.round_rect_blend(x,y,440,RC_ROW_H,27,if press {SURFACE_HI()}else{SURFACE()},245);
        app_icons::draw(s,app,x+55,cy,58,press);
        s.label_fit(x+105,cy-16,app.label(),ui.settings.text_size(21),if shot {184}else{240},TEXT());
        if shot {recents_thumb::draw_card(s,app,x+298,cy-39,52,78);}
        s.circle(x+400,cy,17,SURFACE_HI());
        icons::draw(s,Icon::Close,x+390,cy-10,20,MUTED());
    }
    s.round_rect(160,RC_CLEAR_Y-26,160,52,26,0xf1eeff);
    s.centered(240,RC_CLEAR_Y,"Clear all",18,0x312761);
    if ui.recent_count>RC_PER_PAGE {
        for (i,g) in [Icon::ArrowLeft,Icon::ArrowRight].iter().enumerate() {
            let x=56+i as i64*368;
            let available=if i==0 {ui.recents_scroll>0} else {ui.recents_scroll+RC_PER_PAGE<ui.recent_count};
            s.circle(x,RC_CLEAR_Y,23,if available {0x56507f} else {0x242844});
            icons::draw(s,*g,x-13,RC_CLEAR_Y-13,26,if available {0xffffff}else{0x9699b9});
        }
    }
}
