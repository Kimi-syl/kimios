//! Settings. Each section uses the same geometry for painting and input. All
//! controls write to the shell's Settings object, including the shade slider.
use super::*;
use crate::icons::{self, Icon};

#[derive(Copy,Clone,PartialEq,Eq)]
#[repr(u8)]
pub enum Page {
    None, Wifi, Bluetooth, Display, About, Appearance, Wallpaper, Navigation, Home, Notifications,
}

const ROOT: [(Page, Icon, &str, u32);7] = [
    (Page::Wallpaper, Icon::Photos, "Home and lock screen backgrounds", 0xf8c2d9),
    (Page::Appearance, Icon::Moon, "Colors and typeface", 0xc6baff),
    (Page::Display, Icon::Weather, "Brightness, text size and status bar", 0xffdb9f),
    (Page::Home, Icon::Home, "App labels, pet and screen timeout", 0x9ce2ce),
    (Page::Navigation, Icon::Tabs, "Buttons, gestures and motion", 0xa5cfff),
    (Page::Notifications, Icon::Chat, "Banners, privacy and Do Not Disturb", 0xf8b9b4),
    (Page::About, Icon::Settings, "System, battery and storage", 0xbac4e7),
];
const PALETTES: [usize;10] = [theme::TWILIGHT,theme::BLOSSOM,2,3,4,5,6,7,0,1];
const WALLS: [u8;11] = [
    theme::MOONRISE, theme::SPRING, theme::SUNSET,
    theme::LANTERN, theme::SNOWFALL, theme::RAINY,
    0, 1, 2, 3, 4,
];
const ROW_TOP:i64=206;
const ROW_STEP:i64=82;
const CELL:i64=86;
const MARGIN:i64=20;
const WIDTH:i64=440;
const DISPLAY_SLIDER:i64=153;
const BG:u32=0x292345;

impl Page {
    pub fn index(self) -> u8 { self as u8 }
    pub fn title(self) -> &'static str {
        match self {
            Self::None => "Settings", Self::Wifi => "Wi-Fi", Self::Bluetooth => "Bluetooth",
            Self::Display => "Display", Self::About => "About KimiOS",
            Self::Appearance => "Appearance", Self::Wallpaper => "Wallpaper",
            Self::Navigation => "Navigation", Self::Home => "Home & lock screen",
            Self::Notifications => "Notifications",
        }
    }
    fn root_hit((x,y):(i64,i64)) -> Self {
        if (104..188).contains(&y) {
            if (20..234).contains(&x) { return Self::Wifi; }
            if (246..460).contains(&x) { return Self::Bluetooth; }
        }
        if in_card(x) && y>=ROW_TOP && (y-ROW_TOP)%ROW_STEP < 76 {
            if let Some(row)=ROOT.get(((y-ROW_TOP)/ROW_STEP) as usize) { return row.0; }
        }
        Self::None
    }
}

pub struct SettingsPages {
    pub page: Page,
    pub wifi: Option<bool>,
    next_probe: u64,
    sys: Option<[u64;10]>,
    last_level: Option<u8>,
    native_level: bool,
    switch_y: i64,
    travel: motion::Tween,
    link_failed: bool,
}

fn in_card(x:i64) -> bool { (MARGIN..MARGIN+WIDTH).contains(&x) }
fn selected(s:&Screen,x:i64,y:i64) {
    s.circle(x,y,11,ACCENT());
    s.line(x-5,y,x-1,y+4,2,ON_ACCENT());
    s.line(x-1,y+4,x+5,y-4,2,ON_ACCENT());
}

fn chevron(s:&Screen, x:i64, y:i64) {
    s.line(x-2,y-5,x+3,y,2,MUTED());
    s.line(x+3,y,x-2,y+5,2,MUTED());
}

fn chip(s:&Screen,x:i64,y:i64,glyph:Icon,color:u32) {
    s.square(y+22,|cy|{
        s.round_rect(x,cy-22,44,44,15,color);
        icons::draw(s,glyph,x+9,cy-13,26,BG);
    });
}

pub(super) fn button(s:&Screen,cy:i64,text:&str) {
    s.round_rect(24,cy-27,432,54,27,ACCENT());
    s.centered(240,cy,text,18,ON_ACCENT());
}

fn segment(s:&Screen,y:i64, labels:&[&str], index:usize) {
    s.round_rect(MARGIN,y,WIDTH,56,20,SURFACE());
    let n=labels.len() as i64;
    for (i,&name) in labels.iter().enumerate() {
        let x=MARGIN+WIDTH*i as i64/n;
        let w=MARGIN+WIDTH*(i+1) as i64/n-x;
        if i==index { s.round_rect(x+4,y+4,w-8,48,16,ACCENT()); }
        s.centered(x+w/2,y+28,name,17,if i==index {ON_ACCENT()} else {TEXT()});
    }
}
fn segment_hit(y:i64, n:i64, point:(i64,i64))->Option<u8> {
    if in_card(point.0) && (y..y+56).contains(&point.1) {
        Some(((point.0-MARGIN)*n/WIDTH) as u8)
    } else {None}
}

fn cell_hit(first:i64,(x,y):(i64,i64))->Option<usize>{
    if in_card(x) && y>=first && (y-first)%CELL < 78 { Some(((y-first)/CELL) as usize) } else { None }
}

pub(super) fn slider(s:&Screen,center:i64,p:&Settings) {
    // Match the diameter of the thumb to its complete travel at either end.
    s.round_rect(20,center-32,440,64,25,SURFACE());
    let (x,y)=(51,center);
    s.ring(x,y,7,2,ACCENT());
    for i in 0..8 {
        let (dx,dy)=[(10,0),(7,7),(0,10),(-7,7),(-10,0),(-7,-7),(0,-10),(7,-7)][i];
        s.line(x+dx,y+dy,x+dx*14/10,y+dy*14/10,2,ACCENT());
    }
    let thumb=84+(p.brightness-5).clamp(0,95)*290/95;
    s.round_rect(84,center-5,290,10,5,SURFACE_MAX());
    s.round_rect(84,center-5,thumb-84,10,5,ACCENT());
    s.circle(thumb,center,12,ACCENT());
    s.circle(thumb,center,5,ON_ACCENT());
    let mut b=[0u8;6];
    let txt=if p.manual_brightness {
        let n=put_dec(&mut b,0,p.brightness as usize);
        b[n]=b'%';
        str_of(&b[..n+1])
    } else { "System" };
    s.centered(419,center,txt,15,TEXT());
}

pub(super) fn slider_hit((x,y):(i64,i64),shade:bool,display:bool)->bool {
    (shade||display) && (66..393).contains(&x) &&
        (y-if shade {panels::SLIDER} else {DISPLAY_SLIDER}).abs()<=32
}

impl SettingsPages {
    pub fn new() -> Self {
        Self {
            page: Page::None, wifi:k::wifi_connected(), next_probe:0, sys:None,
            last_level:None, native_level:false, switch_y:-1, travel:motion::Tween::new(),
            link_failed:false,
        }
    }
    pub fn open(&mut self,page:Page) {
        self.page=page;
        self.next_probe=0;
        self.travel.set(0);
        self.switch_y=-1;
        self.link_failed=false;
        if page==Page::About {self.sys=k::sysinfo();}
    }
    pub fn back(&mut self) -> bool {
        if self.page == Page::None { return false; }
        self.open(Page::None);
        true
    }
    pub fn poll(&mut self) -> bool {
        let now=k::uptime_ms();
        let mut dirty=self.travel.advance(now);
        if now>=self.next_probe {
            self.next_probe=now+3000;
            let wifi=k::wifi_connected();
            dirty |= wifi!=self.wifi;
            self.wifi=wifi;
            if self.page==Page::About {
                let sys=k::sysinfo();
                dirty|=sys!=self.sys;
                self.sys=sys;
            }
        }
        dirty
    }
    pub fn set_level(&mut self,p:&mut Settings,x:i64) {
        p.brightness=5+((x-84).clamp(0,290)*95+145)/290;
        p.manual_brightness=true;
    }
    pub fn apply_brightness(&mut self,p:&Settings) {
        let percent=if p.manual_brightness {p.brightness.clamp(5,100) as u8} else {101};
        if self.last_level == Some(percent) {return;}
        self.last_level=Some(percent);
        self.native_level=if p.manual_brightness {
            k::set_window_brightness(percent)
        } else { k::follow_window_brightness() };
    }
    pub fn dim(&self,p:&Settings)->u32 {
        if self.native_level || !p.manual_brightness {0} else { ((100-p.brightness.clamp(5,100))*2) as u32 }
    }
    pub fn wifi_status(&self)->&'static str {
        match self.wifi { Some(true)=>"Connected",Some(false)=>"Not in use",None=>"Device settings" }
    }
    pub fn toggle_dark(p:&mut Settings) {
        theme::apply_theme(if theme::is_light() {theme::TWILIGHT} else {theme::BLOSSOM});
        p.dark=!theme::is_light();
        theme::save();
    }
    fn toggle(&mut self,p:&Settings,y:i64,new:bool) {
        self.switch_y=y;
        self.travel.set(if new {0} else {100});
        self.travel.to(if new {100} else {0}, k::uptime_ms(), motion::duration(p,155));
    }
    fn switch_row(&self,s:&Screen,p:&Settings,y:i64,title:&str,subtitle:&str,on:bool) {
        s.round_rect(20,y,440,78,22,SURFACE());
        s.label_fit(39,y+12,title,p.text_size(19),330,TEXT());
        s.label_fit(39,y+42,subtitle,15,340,MUTED());
        let pct=if self.switch_y==y && self.travel.active(){self.travel.value as u32}else if on {100}else {0};
        let track=theme::mix(SURFACE_MAX(),ACCENT(),pct);
        s.square(y+39,|cy| {
            s.round_rect(384,cy-16,54,32,16,track);
            s.circle(400+22*pct as i64/100,cy,11,theme::mix(MUTED(),ON_ACCENT(),pct));
        });
    }
    fn root(&self,s:&Screen,p:&Settings,press:Option<(i64,i64)>) {
        let down=press.map(Page::root_hit).unwrap_or(Page::None);
        for (i,(page,glyph,color,detail)) in [
            (Page::Wifi,Icon::Wifi,0x98e7d5,self.wifi_status()),
            (Page::Bluetooth,Icon::Bluetooth,0xaacbff,"Device settings"),
        ].iter().copied().enumerate(){
            let x=20+i as i64*226;
            s.round_rect(x,104,214,84,25,if down==page{SURFACE_MAX()} else {SURFACE()});
            chip(s,x+14,124,glyph,color);
            s.label(x+70,120,page.title(),p.text_size(18),TEXT());
            s.label(x+70,148,detail,15,MUTED());
        }
        for (i,(page,icon,detail,tint)) in ROOT.iter().copied().enumerate() {
            let y=ROW_TOP+i as i64*ROW_STEP;
            s.round_rect(20,y,WIDTH,76,22,if down==page {SURFACE_MAX()} else {SURFACE()});
            chip(s,36,y+16,icon,tint);
            s.label(95,y+11,page.title(),p.text_size(19),TEXT());
            s.label_fit(95,y+40,detail,15,309,MUTED());
            chevron(s,431,y+38);
        }
    }
    fn appearance(&self,s:&Screen) {
        s.label(26,109,"Color theme",19,TEXT());
        for (i,&index) in PALETTES.iter().enumerate() {
            let def=&theme::THEMES[index];
            let (x,y)=(20+i as i64%2*226,148+i as i64/2*70);
            let active=!theme::is_custom() && theme::active_theme()==index;
            if active {s.round_rect(x-2,y-2,218,65,21,ACCENT());}
            s.round_rect(x,y,214,61,19,SURFACE());
            s.circle(x+27,y+31,17,def.black);
            s.circle(x+31,y+27,9,def.accent);
            s.circle(x+20,y+36,6,def.text);
            s.label_fit(x+52,y+19,def.name,17,if active {128}else{155},TEXT());
            if active {selected(s,x+193,y+31);}
        }
        s.label(26,514,"Typeface",19,TEXT());
        for i in 0..theme::font_count() {
            if i==4 && !crate::font_store::valid() {continue;}
            let (x,y)=(20+(i as i64%2)*226,555+i as i64/2*68);
            let active=theme::active_font()==i;
            s.round_rect(x,y,214,58,19,if active {theme::ACCENT_DIM()} else {SURFACE()});
            s.label_fit(x+16,y+17,theme::font_name(i),17,160,if active {ACCENT()} else {TEXT()});
            if active {selected(s,x+191,y+29);}
        }
    }
    fn walls(&self,s:&Screen,p:&Settings) {
        s.label(26,104,"Choose a background for Home and Lock.",17,MUTED());
        for (i,&style) in WALLS.iter().enumerate() {
            let (x,y,w,h)=wall_rect(i);
            let on=style==p.wallpaper;
            if on {s.round_rect(x-4,y-4,w+8,h+8,16,ACCENT());}
            wallpaper::swatch(s,style,x,y,w,h);
            if on {selected(s,x+w-19,y+19);}
            let em = if i < 6 { 16 } else { 15 };
            s.centered(x+w/2,y+h+18,wallpaper::NAMES[style as usize],em,if on{ACCENT()}else{TEXT()});
        }
    }
    fn display(&self,s:&Screen,p:&Settings) {
        slider(s,DISPLAY_SLIDER,p);
        self.switch_row(s,p,204,"Use system brightness","Move the slider for a manual level",!p.manual_brightness);
        self.switch_row(s,p,290,"Dark mode","Switch between Twilight and Blossom",!theme::is_light());
        s.label(26,400,"Text size",19,TEXT());
        segment(s,436,&["Small","Default","Large"],p.font as usize);
        s.centered(240,531,"Home labels, settings and alerts",p.text_size(17),MUTED());
        self.switch_row(s,p,583,"24-hour clock","Show time without AM and PM",p.clock_24);
        self.switch_row(s,p,669,"Battery percentage","Show the level beside the battery",p.battery_percent);
    }
    fn navigation(&self,s:&Screen,p:&Settings) {
        self.switch_row(s,p,110,"Reverse buttons","Swap Back and Recents",p.reverse_buttons);
        self.switch_row(s,p,196,"Swipe to go back","Swipe inward from a side edge",p.edge_back);
        self.switch_row(s,p,282,"Swipe up from the bar","Go Home or hold for Recents",p.bottom_swipe);
        self.switch_row(s,p,403,"Reduce motion","Skip transitions and animated controls",!p.animations);
        s.label(26,511,"Animation speed",19,TEXT());
        segment(s,551,&["Fast","Normal","Slow"],p.motion_speed as usize);
        s.round_rect(20,637,440,110,26,theme::ACCENT_DIM());
        icons::draw(s,Icon::Home,40,664,28,ACCENT());
        s.label(86,657,"The three buttons always work.",18,TEXT());
        s.label(86,688,"Tap Home twice for the first page.",16,MUTED());
    }
    fn home(&self,s:&Screen,p:&Settings) {
        self.switch_row(s,p,110,"Show app labels","Names below icons on Home",p.labels);
        self.switch_row(s,p,196,"Music controls","Show a player when a track is loaded",p.music_widget);
        self.switch_row(s,p,282,"Desktop pet","Show your companion on Home",p.pet);
        self.switch_row(s,p,368,"3D avatar","Use a model instead of a sprite",p.pet3d);
        self.switch_row(s,p,480,"Tap to unlock","Swipe up is always available",p.tap_unlock);
        s.label(26,587,"Lock after inactivity",19,TEXT());
        segment(s,627,&["Never","30 sec","1 min","5 min"],p.lock_after as usize);
        s.label(26,685,"Lock clock",17,TEXT());
        s.label_fit(198,687,"No passcode protection",14,246,MUTED());
        segment(s,720,&["Classic","Center","Compact"],theme::lock_style() as usize);
    }
    fn alerts(&self,s:&Screen,p:&Settings) {
        self.switch_row(s,p,110,"Do Not Disturb","Silence banners and status icons",p.dnd);
        self.switch_row(s,p,196,"Pop-up banners","Show alerts while using apps",p.banners);
        self.switch_row(s,p,282,"Lock screen alerts","Show the two most recent alerts",p.lock_alerts);
        self.switch_row(s,p,368,"Show message previews","Include message text on Lock",p.previews);
        s.label(26,490,"Lock screen preview",19,TEXT());
        s.round_rect(20,531,440,166,26,theme::ACCENT_DIM());
        if p.lock_alerts {
            panels::notification(s,p,36,574,408,AppKind::Notes,
                if p.previews {"Note saved"} else {"New notification"},"now",false);
        } else {s.centered(240,614,"Alerts hidden",18,MUTED());}
    }
    fn connections(&self,s:&Screen) {
        let bt=self.page==Page::Bluetooth;
        s.round_rect(20,112,440,226,32,SURFACE());
        s.circle(240,189,46,theme::ACCENT_DIM());
        icons::draw(s,if bt {Icon::Bluetooth} else {Icon::Wifi},215,164,50,ACCENT());
        s.centered(240,267,self.page.title(),25,TEXT());
        s.centered(240,301,if bt {"Device settings"} else {self.wifi_status()},16,MUTED());
        s.centered(240,389,if bt {"Pair accessories in your device settings."} else {"Choose a network in your device settings."},17,TEXT());
        if cfg!(target_os="android") && !self.link_failed {
            button(s,466,if bt {"Open Bluetooth settings"} else {"Open Wi-Fi settings"});
        } else {
            s.centered(240,438,"This host manages the connection.",16,MUTED());
        }
    }
    fn about(&self,s:&Screen) {
        s.round_rect(20,108,440,188,32,theme::ACCENT_DIM());
        s.square(174,|cy|ui_splash::mark(s,240,cy,76));
        s.centered(240,251,"KimiOS",31,TEXT());
        let sys=self.sys.unwrap_or([0;10]);
        let mut buf=[0u8;56];
        for (i,name) in ["Storage","Memory","Battery","Platform"].iter().enumerate() {
            let y=329+105*i as i64;
            let n=match i {
                0=>about_storage_text(&sys,self.sys.is_some(),&mut buf),
                1=>about_ram_text(&sys,self.sys.is_some(),&mut buf),
                2=>about_battery_text(&sys,self.sys.is_some(),&mut buf),
                _=>push(&mut buf,0,if cfg!(target_os="android"){b"Android"}else if cfg!(target_os="ios"){b"iOS"}else if cfg!(target_os="none"){b"KimiOS kernel"}else{b"Host preview"}),
            };
            s.round_rect(20,y,440,91,23,SURFACE());
            s.label(40,y+13,name,16,MUTED());
            s.label(40,y+42,str_of(&buf[..n]),20,TEXT());
        }
    }
    pub fn draw(&self,s:&Screen,p:&Settings,press:Option<(i64,i64)>) {
        s.fill(0,0,480,800,BLACK());
        match self.page {
            Page::None=>self.root(s,p,press),
            Page::Wifi|Page::Bluetooth=>self.connections(s),
            Page::Appearance=>self.appearance(s),
            Page::Wallpaper=>self.walls(s,p),
            Page::Display=>self.display(s,p),
            Page::Navigation=>self.navigation(s,p),
            Page::Home=>self.home(s,p),
            Page::Notifications=>self.alerts(s,p),
            Page::About=>self.about(s),
        }
    }
    pub fn tap(&mut self,p:&mut Settings,pt:(i64,i64)) {
        let before=*p;
        match self.page {
            Page::None=>self.open(Page::root_hit(pt)),
            Page::Wifi|Page::Bluetooth=>{
                if cfg!(target_os="android") && !self.link_failed && in_card(pt.0) && (pt.1-466).abs()<28 {
                    self.link_failed=!k::open_connection_settings(self.page==Page::Bluetooth);
                }
            }
            Page::Appearance=>{
                if let Some(i)=two_columns(pt,148,70,61) {
                    if let Some(&index)=PALETTES.get(i) {
                        theme::apply_theme(index);
                        p.dark=!theme::is_light();
                        theme::save();
                    }
                }
                if let Some(i)=two_columns(pt,555,68,58) {
                    if i<theme::font_count() && (i!=4 || crate::font_store::valid()) {
                        theme::apply_font(i);
                        theme::save();
                    }
                }
            }
            Page::Wallpaper=>{
                for (i,&style) in WALLS.iter().enumerate(){
                    let (x,y,w,h)=wall_rect(i);
                    if (x..x+w).contains(&pt.0) && (y..y+h+32).contains(&pt.1) {p.wallpaper=style;}
                }
            }
            Page::Display=>{
                if slider_hit(pt,false,true) {
                    self.set_level(p,pt.0);
                    self.apply_brightness(p);
                } else if let Some(font)=segment_hit(436,3,pt) {p.font=font;}
                else {match cell_hit(204,pt) {
                    Some(0)=>{
                        p.manual_brightness=!p.manual_brightness;
                        self.apply_brightness(p);
                        self.toggle(p,204,!p.manual_brightness);
                    }
                    Some(1)=>{Self::toggle_dark(p);self.toggle(p,290,p.dark);}
                    _=>match cell_hit(583,pt){
                        Some(0)=>{p.clock_24=!p.clock_24;self.toggle(p,583,p.clock_24);}
                        Some(1)=>{p.battery_percent=!p.battery_percent;self.toggle(p,669,p.battery_percent);}
                        _=>{}
                    }
                }}
            }
            Page::Navigation=>{
                if let Some(speed)=segment_hit(551,3,pt){p.motion_speed=speed;}
                else if cell_hit(403,pt)==Some(0) {
                    p.animations=!p.animations;self.toggle(p,403,!p.animations);
                } else {match cell_hit(110,pt){
                    Some(0)=>{p.reverse_buttons=!p.reverse_buttons;self.toggle(p,110,p.reverse_buttons);}
                    Some(1)=>{p.edge_back=!p.edge_back;self.toggle(p,196,p.edge_back);}
                    Some(2)=>{p.bottom_swipe=!p.bottom_swipe;self.toggle(p,282,p.bottom_swipe);}
                    _=>{}
                }}
            }
            Page::Home=>{
                if let Some(style)=segment_hit(720,3,pt) {theme::set_lock_style(style);theme::save();}
                else if let Some(timeout)=segment_hit(627,4,pt){p.lock_after=timeout;}
                else if cell_hit(480,pt)==Some(0) {p.tap_unlock=!p.tap_unlock;self.toggle(p,480,p.tap_unlock);}
                else {match cell_hit(110,pt) {
                    Some(0)=>{p.labels=!p.labels;self.toggle(p,110,p.labels);}
                    Some(1)=>{p.music_widget=!p.music_widget;self.toggle(p,196,p.music_widget);}
                    Some(2)=>{p.pet=!p.pet;self.toggle(p,282,p.pet);}
                    Some(3)=>{p.pet3d=!p.pet3d;self.toggle(p,368,p.pet3d);}
                    _=>{}
                }}
            }
            Page::Notifications=>match cell_hit(110,pt) {
                Some(0)=>{p.dnd=!p.dnd;self.toggle(p,110,p.dnd);}
                Some(1)=>{p.banners=!p.banners;self.toggle(p,196,p.banners);}
                Some(2)=>{p.lock_alerts=!p.lock_alerts;self.toggle(p,282,p.lock_alerts);}
                Some(3)=>{p.previews=!p.previews;self.toggle(p,368,p.previews);}
                _=>{}
            }
            Page::About=>{}
        }
        p.save_changes(&before);
    }
}

fn two_columns((x,y):(i64,i64),first:i64,step:i64,h:i64)->Option<usize>{
    if !in_card(x) || (234..246).contains(&x) || y<first || (y-first)%step>=h {return None;}
    Some(((y-first)/step*2 + (x>=246) as i64) as usize)
}

fn wall_rect(i:usize)->(i64,i64,i64,i64){
    if i<6 {
        let col=(i%3) as i64;
        let row=(i/3) as i64;
        (20+col*152,138+row*242,136,200)
    } else {
        (20+(i-6) as i64*90,634,80,112)
    }
}
fn push(buf: &mut [u8], n: usize, s: &[u8]) -> usize {
    let take = s.len().min(buf.len() - n);
    buf[n..n + take].copy_from_slice(&s[..take]);
    n + take
}

fn gib_text(kb: u64, out: &mut [u8; 20]) -> usize {
    let tenths = if kb == 0 { 0 } else { ((kb as u128) * 10 / 1_048_576) as u64 };
    let whole = tenths / 10;
    let frac = tenths % 10;
    let mut tmp = [0u8; 20];
    let n = format_number(whole, &mut tmp);
    let mut m = 0usize;
    m = push(out, m, &tmp[..n]);
    m = push(out, m, b".");
    let d = [b'0' + frac as u8];
    m = push(out, m, &d);
    m = push(out, m, b" GB");
    m
}

fn format_number(mut v: u64, buf: &mut [u8; 20]) -> usize {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let n = buf.len() - i;
    buf.copy_within(i.., 0);
    n
}

/// `free / total` of the storage backing `/disk`, or `Unavailable`.
fn about_storage_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[3] == 0 {
        return push(out, 0, b"Unavailable");
    }
    let total = sys[3];
    let used = sys[4].min(total);
    let mut free_t = [0u8; 20];
    let mut total_t = [0u8; 20];
    let nf = gib_text(total - used, &mut free_t);
    let nt = gib_text(total, &mut total_t);
    let mut m = 0usize;
    m = push(out, m, &free_t[..nf]);
    m = push(out, m, b" free / ");
    m = push(out, m, &total_t[..nt]);
    m
}

/// `used / total` of physical RAM, or `Unavailable`.
fn about_ram_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[1] == 0 {
        return push(out, 0, b"Unavailable");
    }
    let total = sys[1];
    let used = sys[2].min(total);
    let mut used_t = [0u8; 20];
    let mut total_t = [0u8; 20];
    let nu = gib_text(used, &mut used_t);
    let nt = gib_text(total, &mut total_t);
    let mut m = 0usize;
    m = push(out, m, &used_t[..nu]);
    m = push(out, m, b" / ");
    m = push(out, m, &total_t[..nt]);
    m
}

/// `73% · Charging`, `65% · 3 h 5 min left`, `65%`, or `Unavailable` when the
/// platform reports no battery at all.
fn about_battery_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[9] & 1 == 0 {
        return push(out, 0, b"Unavailable");
    }
    let level = (sys[9] >> 8) & 0xff;
    let charging = (sys[9] >> 16) & 1 == 1;
    let mins = (sys[9] >> 32) & 0xffff;
    let mut num = [0u8; 20];
    let n = format_number(level, &mut num);
    let mut m = push(out, 0, &num[..n]);
    m = push(out, m, b"%");
    if charging {
        m = push(out, m, b" \xc2\xb7 Charging");
    } else if mins > 0 {
        m = push(out, m, b" \xc2\xb7 ");
        let h = mins / 60;
        let mm = mins % 60;
        if h > 0 {
            let n = format_number(h, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" h ");
            let n = format_number(mm, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" min left");
        } else {
            let n = format_number(mins, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" min left");
        }
    }
    m
}

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

static mut FB_SMALL: [u32; 240 * 400] = [0; 240 * 400];

fn screen_small() -> Screen {
    let fb = unsafe { &mut *core::ptr::addr_of_mut!(FB_SMALL) };
    for px in fb.iter_mut() {
        *px = 0;
    }
    Screen::new(fb.as_mut_ptr() as u64, 240, 400, 240 * 4)
}

/// Exercise the same controls as the device and read the resulting file back.
/// Each failure is a separate bit reported by harness_settings.c.
#[no_mangle]
pub extern "C" fn kimi_test_settings_pages() -> u64 {
    let mut bits=0;
    let mut pages=SettingsPages::new();
    let mut p=Settings::new();
    for (i,row) in ROOT.iter().enumerate(){
        pages.tap(&mut p,(240,ROW_TOP+i as i64*ROW_STEP+32));
        if pages.page != row.0 {bits|=1;}
        if !pages.back() || pages.page!=Page::None || pages.back() {bits|=2;}
    }
    pages.tap(&mut p,(64,132));
    if pages.page!=Page::Wifi {bits|=4;}
    pages.back();
    pages.tap(&mut p,(352,132));
    if pages.page!=Page::Bluetooth {bits|=4;}
    pages.open(Page::Navigation);
    for y in [140,226,314,440,578] {pages.tap(&mut p,(400,y));}
    if !p.reverse_buttons || p.edge_back || p.bottom_swipe || p.animations || p.motion_speed!=2 {bits|=8;}
    pages.open(Page::Home);
    for y in [140,224,312,398,520,651] {pages.tap(&mut p,(400,y));}
    if p.labels || p.music_widget || !p.pet || p.pet3d || p.tap_unlock || p.lock_after!=3 {bits|=16;}
    pages.open(Page::Notifications);
    for y in [140,224,312,398] {pages.tap(&mut p,(400,y));}
    if !p.dnd || p.banners || p.lock_alerts || p.previews {bits|=32;}
    pages.open(Page::Display);
    pages.tap(&mut p,(355,DISPLAY_SLIDER));
    pages.tap(&mut p,(355,615));
    pages.tap(&mut p,(355,700));
    if p.brightness!=94 || !p.manual_brightness || p.clock_24 || p.battery_percent {bits|=64;}
    pages.tap(&mut p,(385,455));
    if p.font!=2 || p.text_size(16)!=18 {bits|=128;}
    pages.open(Page::Wallpaper);
    pages.tap(&mut p,(240,220));
    let mut read=Settings::new();
    read.load();
    if read!=p || p.wallpaper!=theme::SPRING {bits|=256;}
    pages.tap(&mut p,(390,480));
    let mut read2=Settings::new();
    read2.load();
    if read2!=p || p.wallpaper!=theme::RAINY {bits|=256;}
    for page in [Page::None, Page::Wifi,Page::Bluetooth,Page::Display,Page::About,Page::Wallpaper,
        Page::Appearance,Page::Home,Page::Navigation,Page::Notifications] {
        pages.open(page);
        let screen=screen_small();
        screen.set_app_space(true);
        pages.draw(&screen,&p,None);
        let fb=unsafe {&*core::ptr::addr_of!(FB_SMALL)};
        if !fb.iter().any(|&x|x!=fb[0]) {bits|=512;}
    }
    let mut txt=[0u8;56];
    if let Some(sys)=k::sysinfo(){
        let n=about_storage_text(&sys,true,&mut txt);
        if sys[3]>0 && !txt[..n].windows(4).any(|w|w==b"free"){bits|=1024;}
    }
    let n=about_battery_text(&[0;10],false,&mut txt);
    if &txt[..n]!=b"Unavailable" {bits|=2048;}
    pages.open(Page::Display);
    pages.tap(&mut p,(90,212));
    if p.manual_brightness || pages.last_level!=Some(101) || pages.dim(&p)!=0 {bits|=4096;}
    pages.tap(&mut p,(84,DISPLAY_SLIDER));
    if pages.last_level!=Some(5) || !p.manual_brightness {bits|=4096;}
    let defaults=Settings::new();
    defaults.save_changes(&p);
    bits
}

#[no_mangle]
pub extern "C" fn kimi_test_settings_pages_render(out:*mut u32,cap:usize,variant:u64)->u64 {
    if out.is_null() || cap<480*800 {return 1;}
    let s=Screen::new(out as u64,480,800,480*4);
    let mut pages=SettingsPages::new();
    pages.open(match variant {
        0=>Page::Wifi, 1=>Page::None,2=>Page::Bluetooth,3=>Page::Display,4=>Page::About,
        5=>Page::Wallpaper,6=>Page::Appearance,7=>Page::Home,8=>Page::Navigation,_=>Page::Notifications,
    });
    let prefs=Settings::new();
    s.set_app_space(true);
    pages.draw(&s,&prefs,None);
    s.label(28,42,pages.page.title(),28,TEXT());
    0
}

/// Write the three About values as `storage=<text>\nram=<text>\nbattery=<text>\n`
/// into `out`. `mode` 0 uses the live sysinfo values, `mode` 1 forces the
/// unavailable path. Returns the byte count (never panics on short buffers).
#[no_mangle]
pub extern "C" fn kimi_test_settings_about(out: *mut u8, cap: usize, mode: u64) -> usize {
    if out.is_null() {
        return 0;
    }
    let buf = unsafe { core::slice::from_raw_parts_mut(out, cap) };
    let (sys, ok) = if mode == 1 {
        ([0u64; 10], false)
    } else {
        match k::sysinfo() {
            Some(s) => (s, true),
            None => ([0u64; 10], false),
        }
    };
    let mut m = 0usize;
    let mut t = [0u8; 56];
    m = push(buf, m, b"storage=");
    let n = about_storage_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\nram=");
    let n = about_ram_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\nbattery=");
    let n = about_battery_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\n");
    m
}
