//! Route the whole pointer sequence to the surface that received the press.
//! Positions stay in shell coordinates until they enter an app or a panel.
use super::*;

const SLOP:i64=18;
const PULL:i64=68;
const SWITCH_MS:u64=300;

pub(super) fn begin(s:&Screen,ui:&mut Ui) {
    istamp(k::IBOX_HANDLER,k::cntpct());
    let (x,y)=ui.touch;
    let pt=app_point(s,ui.touch);
    // A platform dialog can take the release. A new press always starts fresh.
    ui.pet_drag=None;
    ui.drag=None;
    ui.pinch=None;
    ui.press=Some(ui.touch);
    ui.scroll_accum=0;
    ui.motion.pager.set(0);
    ui.motion.shade.set(if ui.shade {800}else{0});
    ui.motion.unlock.set(0);
    ui.motion.displaced.set(0);
    ui.motion.row=None;
    ui.gesture=Gesture {
        start_x:x,start_y:y,start_ms:k::uptime_ms(),active:true,
        mode:GMode::None,long_tried:false,moved:false,
        previous_level:(ui.settings.brightness,ui.settings.manual_brightness),
    };
    if ui.scene==Scene::Lock {ui.gesture.mode=GMode::Unlock;return;}
    if y>=s.content_height() {ui.gesture.mode=GMode::Bottom;return;}
    if !ui.shade && y<34 {ui.gesture.mode=GMode::Top;return;}
    let display=ui.scene==Scene::App(AppKind::Settings) && ui.settings_pages.page==settings_pages::Page::Display;
    if settings_pages::slider_hit(pt,ui.shade,display) {
        ui.gesture.mode=GMode::Slider;
        ui.settings_pages.set_level(&mut ui.settings,x);
        return;
    }
    if ui.shade {ui.gesture.mode=GMode::Shade;return;}
    if panels::banner_hit(ui,pt) {ui.gesture.mode=GMode::Banner;return;}
    if osk_owns_point(ui,pt) {ui.gesture.mode=GMode::Keys;return;}
    if ui.settings.edge_back && (matches!(ui.scene,Scene::App(_)|Scene::Recents) || ui.searching || ui.folder_view.is_some()) {
        if x<20 {ui.gesture.mode=GMode::EdgeLeft;return;}
        if x>=s.width()-20 {ui.gesture.mode=GMode::EdgeRight;return;}
    }
    match ui.scene {
        Scene::App(AppKind::Maps)=> apps::maps_touch_begin(&mut ui.apps,pt),
        Scene::App(AppKind::Photos)=> apps::photos_touch_begin(&mut ui.apps,pt),
        Scene::App(AppKind::Browser)=>{apps::browser_touch_down(&mut ui.apps,pt);}
        Scene::Home if !ui.searching && ui.edit_mode=>{
            if let Some((loc,slot))=home_slot_hit(s,ui,ui.touch) {
                if matches!(loc,Loc::Folder(_,_))==ui.folder_view.is_some() && slot!=Slot::Empty {
                    ui.gesture.mode=GMode::Drag;
                    ui.drag=Some(Drag{from:loc,slot,hover:None,hover_ms:0});
                }
            }
        }
        Scene::Home if !ui.searching && ui.folder_view.is_none() && ui.settings.pet && ui.settings.pet3d=>{
            let h=s.logical_height();
            let rect=pet3d_rect(s.width(),h,0,grid_right_bottom(ui,h));
            if pet_rect_hit(rect,ui.touch) {
                ui.pet_drag=Some((x,pet3d::user_yaw()));
                ui.gesture.mode=GMode::Consumed;
            }
        }
        _=>{}
    }
}

fn home_pages(ui:&Ui)->bool {
    ui.scene==Scene::Home && !ui.searching && ui.folder_view.is_none() && !ui.shade
}

fn swipe_row(ui:&mut Ui,row:usize,dx:i64) {
    ui.motion.row=Some(row);
    ui.motion.displaced.set(dx);
}

pub(super) fn track(s:&Screen,ui:&mut Ui,dy:i64,clock:[u64;7])->bool {
    let g=ui.gesture;
    if !g.active || ui.pinch.is_some() {return false;}
    let dx=ui.touch.0-g.start_x;
    let travel=ui.touch.1-g.start_y;
    let horizontal=dx.abs()>travel.abs();
    let point=app_point(s,ui.touch);
    if dx*dx+travel*travel>=SLOP*SLOP {
        ui.gesture.moved=true;
        ui.gesture.long_tried=true;
    }
    match g.mode {
        GMode::Slider=>ui.settings_pages.set_level(&mut ui.settings,ui.touch.0),
        GMode::Consumed=>{
            if let Some((x,base))=ui.pet_drag {
                pet3d::set_user_yaw(base+(ui.touch.0-x) as f32*0.02);
                ui.paint_bg=true;
            }
        }
        GMode::Drag=>return drag_move(s,ui,clock),
        GMode::Top=>ui.motion.shade.set(s.app_y(travel).clamp(0,800)),
        GMode::Shade=>{
            if horizontal {
                ui.motion.shade.set(800);
                if let Some(row)=panels::notice_row(ui,s.app_y(g.start_y)) {
                    swipe_row(ui,row,dx);
                }
            } else {
                ui.motion.displaced.set(0);
                ui.motion.shade.set((800+s.app_y(travel)).clamp(0,800));
            }
        }
        GMode::Banner=>swipe_row(ui,NOTICE_MAX,dx),
        GMode::Unlock=>ui.motion.unlock.set((-travel).clamp(0,128)),
        GMode::None=>{
            if home_pages(ui) {
                if travel>26 && travel>dx.abs()*2 && !ui.edit_mode {
                    ui.gesture.mode=GMode::Top;
                    ui.motion.pager.set(0);
                    ui.motion.shade.set(s.app_y(travel).clamp(0,800));
                } else if horizontal {
                    let stopped=(ui.home_page==0 && dx>0)||(ui.home_page==2 && dx<0);
                    ui.motion.pager.set(if stopped {dx/5} else {dx});
                } else {
                    ui.motion.pager.set(0);
                }
            } else if ui.scene==Scene::Recents {
                if let Some(row)=recents_card_at(s,ui,(g.start_x,g.start_y)) {
                    swipe_row(ui,row,if horizontal {dx} else {0});
                }
            } else if let Scene::App(app)=ui.scene {
                if !horizontal && dy!=0 && ui.gesture.moved && apps::scroll_drag_hit(&ui.apps,app,point,osk_panel(ui).is_some()) {
                    apps::drag_scroll(&mut ui.apps,app,s.app_y(dy),&mut ui.scroll_accum);
                }
                match app {
                    AppKind::Maps=>apps::maps_touch_move(&mut ui.apps,point),
                    AppKind::Photos=>apps::photos_touch_move(&mut ui.apps,point),
                    AppKind::Browser=>apps::browser_touch_move(&mut ui.apps,point),
                    _=>{}
                }
            }
        }
        _=>{}
    }
    true
}

pub(super) fn page(ui:&mut Ui,target:usize) {
    let delta=(target as i64-ui.home_page as i64).clamp(-1,1);
    if delta!=0 {
        ui.home_page=target;
        ui.motion.pager.set(ui.motion.pager.value+delta*480);
        if target==2 {
            apps::launcher_refresh(&mut ui.apps);
            ui.edit_mode=false;
            ui.folder_view=None;
        }
        ui.paint_bg=true;
    }
    ui.motion.pager.to(0,k::uptime_ms(),motion::duration(&ui.settings,225));
}

pub(super) fn cancel(s:&Screen,ui:&mut Ui) {
    if !ui.gesture.active {return;}
    if ui.gesture.mode==GMode::Slider {
        let (brightness,manual)=ui.gesture.previous_level;
        ui.settings.brightness=brightness;
        ui.settings.manual_brightness=manual;
        ui.settings_pages.apply_brightness(&ui.settings);
    }
    if ui.scene==Scene::App(AppKind::Browser) {
        apps::browser_touch_up(&mut ui.apps,app_point(s,ui.touch));
    }
    if ui.scene==Scene::App(AppKind::Photos) {apps::photos_touch_end(&mut ui.apps);}
    ui.pet_drag=None;
    ui.drag=None;
    ui.pinch=None;
    ui.touch2=None;
    ui.press=None;
    ui.gesture=Gesture::new();
    let now=k::uptime_ms();
    let ms=motion::duration(&ui.settings,165);
    ui.motion.pager.to(0,now,ms);
    ui.motion.shade.to(if ui.shade {800}else{0},now,ms);
    ui.motion.unlock.to(0,now,ms);
    ui.motion.displaced.to(0,now,ms);
    ui.paint_bg=true;
}

pub(super) fn finish(s:&Screen,ui:&mut Ui,clock:[u64;7]) {
    let g=ui.gesture;
    if ui.press.take().is_none() || !g.active {return;}
    ui.gesture.active=false;
    let start=(g.start_x,g.start_y);
    let dx=ui.touch.0-g.start_x;
    let dy=ui.touch.1-g.start_y;
    let now=k::uptime_ms();
    let dt=now.saturating_sub(g.start_ms);
    let click=!g.moved;
    ui.pinch=None;
    ui.touch2=None;
    let horizontal=dx.abs()>dy.abs();
    let up=dy < -PULL && !horizontal;
    let settle=motion::duration(&ui.settings,170);
    if let Some((start_x,_))=ui.pet_drag.take() {
        if click {
            if ui.pet_last_tap!=0 && now.saturating_sub(ui.pet_last_tap)<350 { pet3d::spin(); }
            ui.pet_last_tap=now;
            ui.pet.tap(now,ui.touch.0<start_x);
            pet3d::bounce();
        }
        ui.paint_bg=true;
        return;
    }
    // Use the owner from DOWN even if the gesture crosses an overlay boundary.
    match g.mode {
        GMode::Drag=>drop_drag(s,ui,clock),
        GMode::Consumed=>{}
        GMode::Slider=>{
            ui.settings_pages.apply_brightness(&ui.settings);
            ui.settings.save();
        }
        GMode::Bottom=>{
            let hit=system_bar::hit(s,ui,start);
            if click && hit.is_some() && hit==system_bar::hit(s,ui,ui.touch) {
                tapped(s,ui,ui.touch,clock);
            } else if ui.settings.bottom_swipe && up {
                if ui.shade {toggle_shade(s,ui,clock,false);}
                else if ui.scene==Scene::Home || (matches!(ui.scene,Scene::App(_)) && dt>=SWITCH_MS) {
                    open_recents(s,ui,clock);
                } else {system_home(s,ui,clock);}
            }
        }
        GMode::Keys=>{
            if click && osk_owns_point(ui,app_point(s,ui.touch)) {
                tapped(s,ui,ui.touch,clock);
            }
        }
        GMode::Unlock=>{
            if up || (click && ui.settings.tap_unlock) {unlock(s,ui,clock);}
            ui.motion.unlock.to(0,now,settle);
        }
        GMode::Top=>toggle_shade(s,ui,clock,click || (dy>PULL && !horizontal)),
        GMode::Shade=>{
            if click {
                ui.motion.shade.set(800);
                panels::shade_tap(s,ui,app_point(s,ui.touch),clock);
            } else if up {toggle_shade(s,ui,clock,false);}
            else if horizontal && dx.abs()>86 && dismiss_notice_swipe(ui,g.start_y,s) {
                ui.motion.displaced.set(0);
            } else {
                ui.motion.shade.to(800,now,settle);
                ui.motion.displaced.to(0,now,settle);
            }
        }
        GMode::Banner=>{
            if click && panels::banner_hit(ui,app_point(s,ui.touch)) {
                tapped(s,ui,ui.touch,clock);
            } else if dx.abs()>86 || up {ui.toast_until=0;}
            ui.motion.displaced.to(0,now,settle);
        }
        GMode::EdgeLeft|GMode::EdgeRight=>{
            if inward(g,dx)>PULL && horizontal {
                system_back(s,ui,clock);
            } else if click && ui.touch.1<s.content_height() {tapped(s,ui,ui.touch,clock);}
        }
        GMode::None=>{
            match ui.scene {
                Scene::App(AppKind::Browser)=>apps::browser_touch_up(&mut ui.apps,app_point(s,ui.touch)),
                Scene::App(AppKind::Photos)=>apps::photos_touch_end(&mut ui.apps),
                _=>{}
            }
            if click && ui.touch.1<s.content_height() {
                ui.motion.pager.set(0);
                ui.motion.displaced.set(0);
                tapped(s,ui,ui.touch,clock);
            } else if home_pages(ui) {
                let next=if horizontal && dx.abs()>60 {
                    if dx<0 {(ui.home_page+1).min(2)}else{ui.home_page.saturating_sub(1)}
                }else{ui.home_page};
                page(ui,next);
            } else if ui.scene==Scene::Recents {
                if (horizontal && dx.abs()>96)||up {
                    if let Some(i)=recents_card_at(s,ui,start) {ui.remove_recent(i);}
                    ui.motion.displaced.set(0);
                } else {ui.motion.displaced.to(0,now,settle);}
            }
        }
    }
}

fn inward(g:Gesture,dx:i64)->i64 {
    if g.mode==GMode::EdgeLeft {dx} else {-dx}
}

pub(super) fn affordance(s:&Screen,ui:&Ui) {
    let g=ui.gesture;
    if !g.active {return;}
    s.set_app_space(false);
    let dx=ui.touch.0-g.start_x;
    let dy=ui.touch.1-g.start_y;
    let amount=inward(g,dx);
    if matches!(g.mode,GMode::EdgeLeft|GMode::EdgeRight) && amount>8 && amount>dy.abs() {
        let from_left=g.mode==GMode::EdgeLeft;
        let distance=(amount/2).min(43);
        let x=if from_left {distance}else{s.width()-distance};
        let y=ui.touch.1.clamp(57,s.content_height()-28);
        let (bg,fg)=if amount>PULL {(ACCENT(),ON_ACCENT())}else{(SURFACE_HI(),TEXT())};
        s.circle(x,y,23,bg);
        icons::draw(s,if from_left {icons::Icon::ArrowLeft}else{icons::Icon::ArrowRight},x-12,y-12,24,fg);
    } else if g.mode==GMode::Bottom && ui.settings.bottom_swipe && dy < -16 && -dy>dx.abs() {
        let switcher=!ui.shade && (ui.scene==Scene::Home || (matches!(ui.scene,Scene::App(_))
            && k::uptime_ms().saturating_sub(g.start_ms)>=SWITCH_MS));
        let title=if ui.shade {"Close"} else if switcher {"Recents"} else {"Home"};
        let y=s.content_height()-(-dy/2).clamp(30,96);
        s.round_rect(175,y-23,130,46,23,if -dy>PULL {ACCENT()}else{SURFACE_HI()});
        s.centered(240,y,title,17,if -dy>PULL {ON_ACCENT()}else{TEXT()});
    }
}
