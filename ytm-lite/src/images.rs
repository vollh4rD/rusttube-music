//! Small thumbnail cache: fetched on 3 worker threads, downscaled to 128px,
//! and evicted when not drawn for a while, so artwork stays a few MB.
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};

const MAX: usize = 300;

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

pub struct Images {
    slots: HashMap<String, (Slot, u64)>,
    jobs: mpsc::Sender<(String, String, u32, bool)>,
    done: mpsc::Receiver<(String, Option<ColorImage>)>,
    frame: u64,
}

impl Images {
    pub fn new(ctx: &egui::Context) -> Self {
        let (jobs, jrx) = mpsc::channel::<(String, String, u32, bool)>();
        let (dtx, done) = mpsc::channel();
        let jrx = Arc::new(Mutex::new(jrx));
        for _ in 0..3 {
            let (jrx, dtx, ctx) = (jrx.clone(), dtx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let Ok((key, url, px, wide)) = jrx.lock().unwrap().recv() else { return };
                let img = load(&url, px, wide);
                if dtx.send((key, img)).is_err() { return }
                ctx.request_repaint();
            });
        }
        Self { slots: HashMap::new(), jobs, done, frame: 0 }
    }

    /// Call once per frame.
    pub fn tick(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok((url, img)) = self.done.try_recv() {
            let slot = match img {
                Some(i) => Slot::Ready(ctx.load_texture(&url, i, TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.slots.insert(url, (slot, self.frame));
        }
        if self.slots.len() > MAX {
            let f = self.frame;
            self.slots.retain(|_, (s, used)| matches!(s, Slot::Loading) || f - *used < 120);
        }
    }

    /// Texture for `url`, decoded at most `px` pixels square.
    pub fn get(&mut self, url: &str, px: u32, wide: bool) -> Option<TextureHandle> {
        let f = self.frame;
        let key = format!("{px}|{wide}|{url}");
        match self.slots.get_mut(&key) {
            Some((Slot::Ready(t), used)) => { *used = f; Some(t.clone()) }
            Some(_) => None,
            None => {
                self.slots.insert(key.clone(), (Slot::Loading, f));
                let _ = self.jobs.send((key, url.to_string(), px, wide));
                None
            }
        }
    }
}

fn load(url: &str, px: u32, wide: bool) -> Option<ColorImage> {
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut ureq::get(url).call().ok()?.into_reader(), &mut buf).ok()?;
    let img = image::load_from_memory(&buf).ok()?;
    // Center-crop to square or 16:9 (YouTube thumbs often have letterbox bars), then shrink.
    let (w, h) = (img.width(), img.height());
    let (cw, ch) = if wide { let ch = (w * 9 / 16).min(h); (ch * 16 / 9, ch) } else { let s = w.min(h); (s, s) };
    let img = img.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch).thumbnail(px, px).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}
