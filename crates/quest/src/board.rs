//! Local cards use the same rendered pixels and ray coordinates as a Remote
//! Desktop. The practice room has no capture source, encoder, or socket.
use egui::{
    Align2, Color32 as Color, Context, FontId, FullOutput, Painter, Pos2, Rect, Stroke, StrokeKind,
    pos2, vec2,
};
use orbit_wire::language::tr;
use orbit_wire::trf;
use orbit_wire::{Button, Input, Key, Panel, Session};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
const MINT: Color = Color::from_rgb(112, 234, 203);
const ICE: Color = Color::from_rgb(245, 248, 255);
const ORANGE: Color = Color::from_rgb(255, 182, 117);
const BLUE: Color = Color::from_rgb(146, 189, 255);
const SUB: Color = Color::from_rgb(169, 188, 213);
const INK: Color = Color::from_rgb(15, 24, 39);
const TILE: Color = Color::from_rgb(27, 41, 61);
const LINE: Color = Color::from_rgb(48, 68, 93);
const TARGETS: [Pos2; 5] = [
    pos2(640., 360.),
    pos2(208., 242.),
    pos2(505., 492.),
    pos2(707., 235.),
    pos2(190., 461.),
];
const RADIUS: f32 = 55.;
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Practice {
    hits: u32,
    secondary: bool,
    scrolled: bool,
    typed: String,
    edited: bool,
}
impl Practice {
    pub fn names() -> [&'static str; 3] {
        [
            tr("Aim", "Прицел"),
            tr("Position", "Положение"),
            tr("Text", "Текст"),
        ]
    }
    pub fn session() -> Session {
        Session {
            mode_epoch: None,
            pcvr: false,
            panels: Self::names()
                .into_iter()
                .enumerate()
                .map(|(i, name)| Panel {
                    id: i as u8,
                    label: name.into(),
                    monitor: None,
                    width: WIDTH as u16,
                    height: HEIGHT as u16,
                    fps: 30,
                    bitrate_kbps: 1000,
                })
                .collect(),
            input_prompt: false,
            input: true,
            desktops: false,
            mirror: false,
            audio: false,
        }
    }
    pub fn input(&mut self, cmd: Input) -> bool {
        match cmd {
            Input::Button {
                at,
                button: Button::Left,
                down: true,
                ..
            } if at.panel == 0 => {
                let p = pos2(
                    f32::from(at.x) / 65535. * WIDTH as f32,
                    f32::from(at.y) / 65535. * HEIGHT as f32,
                );
                if p.distance(TARGETS[self.hits as usize % TARGETS.len()]) <= RADIUS {
                    self.hits = self.hits.saturating_add(1);
                    return true;
                }
            }
            Input::Button {
                button: Button::Right,
                down: true,
                ..
            } => self.secondary = true,
            Input::Wheel { lines, .. } if lines != 0 => self.scrolled = true,
            Input::Text(text) => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    if self.typed.chars().count() < 22 {
                        self.typed.push(c);
                    }
                }
            }
            Input::Key(k) => match k {
                Key::Space if self.typed.chars().count() < 22 => self.typed.push(' '),
                Key::Backspace => {
                    self.typed.pop();
                }
                Key::Enter => self.edited |= !self.typed.trim().is_empty(),
                Key::Delete | Key::Escape => {
                    self.typed.clear();
                    self.edited = false;
                }
                _ => {}
            },
            _ => {}
        }
        false
    }
    pub fn card(&self, id: usize, moved: bool, scaled: bool, bent: bool, locked: bool) -> Card {
        match id {
            0 => Card::Aim {
                hits: self.hits,
                secondary: self.secondary,
                scrolled: self.scrolled,
            },
            1 => Card::Arrange {
                moved,
                scaled,
                bent,
                locked,
            },
            _ => Card::Typing {
                text: self.typed.clone(),
                done: self.edited,
            },
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub enum Card {
    Interrupted {
        panel: usize,
        issue: orbit_wire::Interruption,
    },
    Aim {
        hits: u32,
        secondary: bool,
        scrolled: bool,
    },
    Arrange {
        moved: bool,
        scaled: bool,
        bent: bool,
        locked: bool,
    },
    Typing {
        text: String,
        done: bool,
    },
}
fn label(p: &Painter, x: f32, y: f32, text: impl AsRef<str>, size: f32, color: Color) {
    p.text(
        pos2(x, y),
        Align2::LEFT_CENTER,
        text.as_ref(),
        FontId::proportional(size),
        color,
    );
}
fn check(p: &Painter, x: f32, y: f32, done: bool, text: &str) {
    let pt = pos2(x, y);
    let c = if done { MINT } else { SUB };
    p.circle_stroke(pt, 13., Stroke::new(2_f32, c));
    if done {
        p.line_segment(
            [pt - vec2(7., 0.), pt + vec2(-1., 6.)],
            Stroke::new(3_f32, c),
        );
        p.line_segment(
            [pt + vec2(-1., 6.), pt + vec2(8., -6.)],
            Stroke::new(3_f32, c),
        );
    }
    label(p, x + 29., y, text, 25., c);
}
fn tile(p: &Painter, x: f32, y: f32, w: f32, h: f32) {
    let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
    p.rect_filled(rect, 22., TILE);
    p.rect_stroke(rect, 22., Stroke::new(1.5_f32, LINE), StrokeKind::Inside);
}
impl Card {
    pub fn paint(&self, ctx: &Context) -> FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(WIDTH as f32, HEIGHT as f32),
            )),
            ..Default::default()
        };
        ctx.run(raw,|ctx|{
            let p=&ctx.layer_painter(egui::LayerId::background());
            p.rect_filled(Rect::from_min_max(pos2(0.,0.),pos2(1280.,720.)),0.,INK);
            if let Card::Interrupted{panel,issue}=self{
                let center=pos2(640.,206.);
                let accent=if issue.terminal(){ORANGE}else{MINT};
                p.circle_filled(center,75.,TILE);
                p.circle_stroke(center,75.,Stroke::new(3_f32,accent));
                for x in [-14.,14.]{p.rect_filled(Rect::from_center_size(center+vec2(x,0.),vec2(12.,56.)),5.,accent);}
                for (y,text,font,color) in [
                    (79.,trf!("OrbitDesk    /    Screen {}", "OrbitDesk    /    Экран {}",panel+1),32.,accent),
                    (359.,issue.title().to_string(),49.,ICE),
                    (445.,issue.hint().to_string(),31.,SUB),
                    (599.,tr("The menu and other screens are available", "Меню и остальные экраны доступны").to_string(),27.,SUB)
                ] { p.text(pos2(640.,y),Align2::CENTER_CENTER,text,FontId::proportional(font),color); }
                return;
            }
            let (accent,title,number)=match self{
                Card::Interrupted{..}=>return,
                Card::Aim{..}=>(MINT,tr("Hit the target", "Поймайте мишень"),"01"),
                Card::Arrange{..}=>(BLUE,tr("Arrange your space", "Настройте пространство"),"02"),
                Card::Typing{..}=>(ORANGE,tr("Try the keyboard", "Проверьте клавиатуру"),"03"),
            };
            p.circle_stroke(pos2(73.,59.),19.,Stroke::new(5_f32,accent));
            p.circle_filled(pos2(87.,45.),7.,ORANGE);
            label(p,112.,58.,tr("OrbitDesk    /    Practice", "OrbitDesk    /    Тренировка"),26.,accent);
            label(p,1085.,58.,format!("{number}   /   03"),24.,SUB);
            label(p,54.,125.,title,44.,ICE);
            match self{
                Card::Interrupted{..}=>return,
                Card::Aim{hits,secondary,scrolled}=>{
                    tile(p,55.,175.,755.,388.);
                    for row in 0..10 {for col in 0..20 {
                        p.circle_filled(pos2(90.+col as f32*36.,204.+row as f32*36.),1.8,LINE);
                    }}
                    let pt=TARGETS[*hits as usize%TARGETS.len()];
                    p.circle_filled(pt,RADIUS,Color::from_rgb(32,85,87));
                    p.circle_stroke(pt,RADIUS,Stroke::new(4_f32,MINT));
                    p.circle_stroke(pt,34.,Stroke::new(3_f32,MINT));
                    p.circle_filled(pt,13.,ORANGE);
                    tile(p,837.,175.,388.,388.);
                    label(p,872.,231.,tr("Hits", "Попадания"),26.,SUB);
                    label(p,872.,301.,format!("{}  /  5",(*hits).min(5)),54.,MINT);
                    for(idx,(done,text))in [(*hits>=5,tr("Five precise clicks", "Пять точных кликов")),(*secondary,tr("Right-click", "Правая кнопка")),(*scrolled,tr("Scroll", "Прокрутка"))].into_iter().enumerate(){
                        check(p,885.,386.+idx as f32*59.,done,text);
                    }
                    label(p,55.,612.,if *hits>=5 && *secondary && *scrolled{tr("Nice work! Try moving a panel and typing on the other screens.", "Готово! На соседних экранах можно настроить положение и проверить ввод.")}else{tr("Press the trigger or pinch to click. Watch your progress on the right.", "Курок или щипок для клика. Справа показан прогресс.")},27.,ICE);
                }
                Card::Arrange{moved,scaled,bent,locked}=>{
                    tile(p,55.,175.,755.,388.);
                    for(index,(a,b)) in [
                        (tr("Move", "Перемещение"),tr("Drag the handle below a screen.", "Тяните за полоску под экраном.")),
                        (tr("Resize", "Размер"),tr("Drag any of the four corners.", "Тяните за любой из четырёх углов.")),
                        (tr("Curve and lock", "Изгиб и фиксация"),tr("Select “Position” from the menu.", "В меню выберите «Положение».")),
                    ].into_iter().enumerate(){
                        let y=235.+index as f32*118.;
                        label(p,91.,y,format!("0{}",index+1),26.,BLUE);
                        label(p,152.,y,a,30.,ICE);
                        label(p,152.,y+44.,b,25.,SUB);
                    }
                    tile(p,837.,175.,388.,388.);
                    label(p,872.,233.,tr("Try it", "Попробуйте"),32.,ICE);
                    for(idx,(done,text))in [(*moved,tr("Move", "Переместить")),(*scaled,tr("Resize", "Изменить размер")),(*bent,tr("Curve", "Изогнуть")),(*locked,tr("Lock", "Закрепить"))].into_iter().enumerate(){
                        check(p,885.,308.+idx as f32*63.,done,text);
                    }
                    label(p,55.,612.,tr("Try any of the three screens. Changes apply only in practice.", "Подойдёт любой из трёх экранов. Все изменения останутся в тренировке."),27.,ICE);
                }
                Card::Typing{text,done}=>{
                    tile(p,55.,175.,1170.,224.);
                    label(p,94.,230.,tr("Test line", "Пробная строка"),26.,ORANGE);
                    if text.is_empty(){label(p,94.,318.,tr("Type something…", "Напечатайте что-нибудь…"),42.,SUB);}
                    else{label(p,94.,318.,text,42.,ICE);}
                    tile(p,55.,424.,1170.,139.);
                    check(p,106.,494.,!text.is_empty(),tr("Enter text", "Введите текст"));
                    check(p,506.,494.,*done,tr("Press Enter", "Нажмите «Ввод»"));
                    label(p,851.,494.,tr("Del clears the line", "Del очищает строку"),25.,SUB);
                    label(p,55.,612.,tr("Select “Text” below the screen. Switch between ENG and RUS as needed.", "Нажмите «Текст» на панели под экраном. Можно переключаться между РУС и ENG."),27.,ICE);
                }
            }
            label(p,55.,667.,tr("Offline    •    To exit, open “Menu” and choose “Find PC”.", "Без подключения к ПК    •    Для выхода откройте «Меню» и нажмите «К поиску»."),23.,SUB);
        })
    }
}
