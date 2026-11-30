//! Vector icons drawn with the egui painter (no icon font needed).
use eframe::egui::{self, epaint::PathShape, pos2, vec2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke};

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Menu, Home, Explore, Library, Search, Back, Forward, Prev, Next, Play, Pause,
    ThumbUp, ThumbDown, More, Volume, Mute, Repeat, RepeatOne, Shuffle, Up, Down, Plus, Pin, Radio,
}

/// Draw `icon` centred in `r`.
pub fn paint(p: &Painter, r: Rect, icon: Icon, c: Color32, filled: bool) {
    let s = r.width().min(r.height());
    let o = r.center();
    let at = |x: f32, y: f32| pos2(o.x + x * s, o.y + y * s); // coords in -0.5..0.5
    let w = (s * 0.085).max(1.5);
    let st = Stroke::new(w, c);
    let line = |pts: Vec<Pos2>| { p.add(Shape::line(pts, st)); };
    let poly = |pts: Vec<Pos2>| { p.add(Shape::convex_polygon(pts, c, Stroke::NONE)); };
    let outline = |pts: Vec<Pos2>| { p.add(Shape::Path(PathShape::closed_line(pts, st))); };
    match icon {
        Icon::Menu => for y in [-0.25, 0.0, 0.25] { line(vec![at(-0.36, y), at(0.36, y)]); },
        Icon::Home => {
            let pts = vec![at(-0.38, -0.02), at(0.0, -0.38), at(0.38, -0.02), at(0.38, 0.38), at(0.1, 0.38), at(0.1, 0.12),
                at(-0.1, 0.12), at(-0.1, 0.38), at(-0.38, 0.38)];
            if filled { p.add(Shape::Path(PathShape::convex_polygon(vec![at(-0.38, -0.02), at(0.0, -0.38), at(0.38, -0.02), at(0.38, 0.38), at(-0.38, 0.38)], c, Stroke::NONE)));
                p.rect_filled(Rect::from_min_max(at(-0.1, 0.12), at(0.1, 0.39)), 0.0, Color32::from_rgb(3, 3, 3)); }
            else { outline(pts); }
        }
        Icon::Explore => {
            p.circle_stroke(o, s * 0.4, st);
            let d = vec![at(0.2, -0.2), at(0.06, 0.06), at(-0.2, 0.2), at(-0.06, -0.06)];
            if filled { poly(d); } else { outline(d); }
        }
        Icon::Library => {
            let pts = vec![at(-0.28, -0.4), at(0.28, -0.4), at(0.28, 0.4), at(0.0, 0.18), at(-0.28, 0.4)];
            if filled { p.add(Shape::Path(PathShape { points: pts, closed: true, fill: c, stroke: st.into() })); } else { outline(pts) }
        }
        Icon::Search => {
            p.circle_stroke(at(-0.07, -0.07), s * 0.27, st);
            line(vec![at(0.13, 0.13), at(0.4, 0.4)]);
        }
        Icon::Back => line(vec![at(0.12, -0.3), at(-0.18, 0.0), at(0.12, 0.3)]),
        Icon::Forward => line(vec![at(-0.12, -0.3), at(0.18, 0.0), at(-0.12, 0.3)]),
        Icon::Play => poly(vec![at(-0.26, -0.36), at(0.36, 0.0), at(-0.26, 0.36)]),
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(at(-0.28, -0.34), at(-0.08, 0.34)), 1.0, c);
            p.rect_filled(Rect::from_min_max(at(0.08, -0.34), at(0.28, 0.34)), 1.0, c);
        }
        Icon::Prev => {
            p.rect_filled(Rect::from_min_max(at(-0.34, -0.32), at(-0.22, 0.32)), 0.0, c);
            poly(vec![at(-0.2, 0.0), at(0.34, -0.32), at(0.34, 0.32)]);
        }
        Icon::Next => {
            p.rect_filled(Rect::from_min_max(at(0.22, -0.32), at(0.34, 0.32)), 0.0, c);
            poly(vec![at(-0.34, -0.32), at(0.2, 0.0), at(-0.34, 0.32)]);
        }
        Icon::ThumbUp | Icon::ThumbDown => {
            let f = if icon == Icon::ThumbUp { 1.0 } else { -1.0 };
            let at2 = |x: f32, y: f32| at(x, y * f);
            let cuff = vec![at2(-0.38, -0.05), at2(-0.22, -0.05), at2(-0.22, 0.36), at2(-0.38, 0.36)];
            let hand = vec![at2(-0.14, -0.05), at2(0.02, -0.38), at2(0.1, -0.36), at2(0.08, -0.1), at2(0.34, -0.1), at2(0.38, -0.04),
                at2(0.3, 0.32), at2(0.24, 0.36), at2(-0.14, 0.36)];
            if filled { poly(cuff); p.add(Shape::Path(PathShape { points: hand, closed: true, fill: c, stroke: st.into() })); }
            else { outline(cuff); outline(hand); }
        }
        Icon::More => for y in [-0.28, 0.0, 0.28] { p.circle_filled(at(0.0, y), s * 0.07, c); },
        Icon::Volume | Icon::Mute => {
            poly(vec![at(-0.38, -0.12), at(-0.2, -0.12), at(0.02, -0.34), at(0.02, 0.34), at(-0.2, 0.12), at(-0.38, 0.12)]);
            if icon == Icon::Volume {
                for r0 in [0.18, 0.32] {
                    let pts = (0..=8).map(|i| { let a = -0.9 + 1.8 * i as f32 / 8.0; pos2(o.x + 0.02 * s + r0 * s * a.cos(), o.y + r0 * s * a.sin()) }).collect();
                    line(pts);
                }
            } else {
                line(vec![at(0.14, -0.14), at(0.38, 0.14)]);
                line(vec![at(0.14, 0.14), at(0.38, -0.14)]);
            }
        }
        Icon::Repeat | Icon::RepeatOne => {
            line(vec![at(-0.3, 0.05), at(-0.3, -0.18), at(0.3, -0.18)]);
            poly(vec![at(0.22, -0.3), at(0.38, -0.18), at(0.22, -0.06)]);
            line(vec![at(0.3, -0.05), at(0.3, 0.18), at(-0.3, 0.18)]);
            poly(vec![at(-0.22, 0.3), at(-0.38, 0.18), at(-0.22, 0.06)]);
            if icon == Icon::RepeatOne {
                p.text(o, egui::Align2::CENTER_CENTER, "1", egui::FontId::proportional(s * 0.32), c);
            }
        }
        Icon::Shuffle => {
            line(vec![at(-0.38, -0.22), at(-0.14, -0.22), at(0.14, 0.22), at(0.3, 0.22)]);
            line(vec![at(-0.38, 0.22), at(-0.14, 0.22), at(0.14, -0.22), at(0.3, -0.22)]);
            poly(vec![at(0.26, -0.34), at(0.4, -0.22), at(0.26, -0.1)]);
            poly(vec![at(0.26, 0.1), at(0.4, 0.22), at(0.26, 0.34)]);
        }
        Icon::Up => poly(vec![at(-0.34, 0.18), at(0.0, -0.2), at(0.34, 0.18)]),
        Icon::Down => poly(vec![at(-0.34, -0.18), at(0.0, 0.2), at(0.34, -0.18)]),
        Icon::Plus => { line(vec![at(-0.34, 0.0), at(0.34, 0.0)]); line(vec![at(0.0, -0.34), at(0.0, 0.34)]); }
        Icon::Pin => {
            poly(vec![at(-0.14, -0.38), at(0.14, -0.38), at(0.1, 0.0), at(-0.1, 0.0)]);
            poly(vec![at(-0.26, 0.0), at(0.26, 0.0), at(0.18, 0.1), at(-0.18, 0.1)]);
            line(vec![at(0.0, 0.1), at(0.0, 0.4)]);
        }
        Icon::Radio => {
            p.circle_filled(o, s * 0.08, c);
            for r0 in [0.2, 0.36] {
                for side in [-1.0f32, 1.0] {
                    let pts = (0..=6).map(|i| { let a = -0.7 + 1.4 * i as f32 / 6.0; pos2(o.x + side * r0 * s * a.cos(), o.y + r0 * s * a.sin()) }).collect();
                    line(pts);
                }
            }
        }
    }
}

/// Round icon button with a hover highlight.
pub fn button(ui: &mut egui::Ui, icon: Icon, size: f32, c: Color32, filled: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    if r.hovered() { ui.painter().circle_filled(rect.center(), size / 2.0, Color32::from_white_alpha(22)); }
    paint(ui.painter(), rect.shrink(size * 0.22), icon, c, filled);
    r
}
