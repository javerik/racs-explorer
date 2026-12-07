//! Image render thread (#52): decodes the shown part of the newest frame, computes min / max and
//! the range histogram and colours it, so the GUI thread only swaps in the result and uploads
//! the texture. Jobs and results go through newest-wins mailboxes ([`rx_data::latest`]): when
//! rendering is slower than the camera, frames are skipped instead of queued.
//!
//! The token decoder (`crate::token`) keeps its state per thread, so it lives on this thread.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use egui::{Color32, ColorImage};
use rx_camera::acquisition::Frame;
use rx_data::latest::Latest;
use rx_data::palette::{build_lut, Palette};
use rx_data::range::{self as drange, RangeMode};

use crate::image_view::{blend_argb, decode, Decoded};

/// Token decoder preferences, applied on the render thread before decoding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenPrefs {
    pub library: String,
    pub options: String,
    pub overlay: bool,
}

/// Everything besides the frame that decides the coloured image.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub part: usize,
    pub mode: RangeMode,
    /// Window of `RangeMode::Manual`.
    pub manual: (i64, i64),
    pub no_zeros: bool,
    pub palette: Palette,
    pub token: TokenPrefs,
}

pub struct Job {
    pub frame: Arc<Frame>,
    /// Display key of the frame (camera sequence or file load).
    pub seq: u64,
    pub look: Look,
}

/// A finished image and what it was made from.
pub struct Rendered {
    pub frame: Arc<Frame>,
    pub seq: u64,
    pub look: Look,
    pub decoded: Option<Arc<Decoded>>,
    pub data_range: Option<(u16, u16)>,
    pub hist: Vec<u32>,
    /// `None` when the part could not be decoded.
    pub image: Option<ColorImage>,
}

/// Min / max of the shown part (`None`: no value counted).
type MinMax = Option<(u16, u16)>;

/// Decoded part and histogram of the last job, reused while only the colouring changes
/// (range drags, palette).
#[derive(Default)]
pub struct Cache {
    frame: Option<(Arc<Frame>, u64, usize, TokenPrefs)>,
    decoded: Option<Arc<Decoded>>,
    /// (no_zeros, min / max, histogram).
    hist: Option<(bool, MinMax, Vec<u32>)>,
    token: Option<TokenPrefs>,
}

/// Renders one job (on the calling thread).
pub fn render(job: &Job, cache: &mut Cache) -> Rendered {
    let look = &job.look;
    if cache.token.as_ref() != Some(&look.token) {
        crate::token::set_options(&look.token.options);
        crate::token::set_library(&look.token.library);
        crate::token::set_overlay(look.token.overlay);
        cache.token = Some(look.token.clone());
    }
    let same_frame = cache.frame.as_ref().is_some_and(|(f, seq, part, token)| {
        Arc::ptr_eq(f, &job.frame) && *seq == job.seq && *part == look.part && *token == look.token
    });
    if !same_frame {
        cache.decoded = decode(&job.frame, look.part).map(Arc::new);
        cache.hist = None;
        cache.frame = Some((job.frame.clone(), job.seq, look.part, look.token.clone()));
    }
    let decoded = cache.decoded.clone();
    if cache.hist.as_ref().is_none_or(|h| h.0 != look.no_zeros) {
        let (mm, hist) = match &decoded {
            Some(d) => drange::histogram(d.values().iter().copied(), d.depth, !look.no_zeros),
            None => (None, Vec::new()),
        };
        cache.hist = Some((look.no_zeros, mm, hist));
    }
    let (_, data_range, hist) = cache.hist.clone().expect("computed above");
    let top = drange::top(decoded.as_ref().map_or(8, |d| d.depth));
    let range = drange::resolve(look.mode, look.manual, data_range, top);
    let image = decoded.as_ref().map(|d| colorize(d, range, &look.palette));
    Rendered {
        frame: job.frame.clone(),
        seq: job.seq,
        look: look.clone(),
        decoded,
        data_range,
        hist,
        image,
    }
}

/// Palette colours through a LUT over `range`, with the token overlay on top.
pub fn colorize(d: &Decoded, range: (i64, i64), palette: &Palette) -> ColorImage {
    let size = if d.bits == 8 { 256 } else { 65536 };
    let lut = build_lut(range.0, range.1, palette.len(), size);
    let colors: Vec<Color32> = (0..palette.len())
        .map(|i| {
            let [r, g, b] = palette.rgb(i);
            Color32::from_rgb(r, g, b)
        })
        .collect();
    let mut pixels: Vec<Color32> = d
        .values()
        .iter()
        .map(|&v| colors[lut[v as usize] as usize])
        .collect();
    if let Some(ov) = d.token.as_ref().and_then(|t| t.overlay.as_ref()) {
        for (p, &o) in pixels.iter_mut().zip(ov.iter()) {
            *p = blend_argb(*p, o);
        }
    }
    ColorImage::new([d.width, d.height], pixels)
}

/// The render thread and its two mailboxes. Dropping it ends the thread.
pub struct Renderer {
    jobs: Arc<Latest<Job>>,
    results: Arc<Latest<Rendered>>,
    thread: Option<JoinHandle<()>>,
    /// Used when the thread could not be started: render on the caller's thread.
    inline: Cache,
}

impl Renderer {
    /// Starts the thread; `wake` runs after every result (`ctx.request_repaint()`).
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Self {
        let jobs = Arc::new(Latest::<Job>::default());
        let results = Arc::new(Latest::<Rendered>::default());
        let thread = {
            let (jobs, results) = (jobs.clone(), results.clone());
            std::thread::Builder::new()
                .name("image-render".into())
                .spawn(move || {
                    let mut cache = Cache::default();
                    while let Some(job) = jobs.wait() {
                        results.put(render(&job, &mut cache));
                        wake();
                    }
                })
                .map_err(|e| log::error!("image render thread: {e}"))
                .ok()
        };
        Self {
            jobs,
            results,
            thread,
            inline: Cache::default(),
        }
    }

    /// Replaces the job not started yet.
    pub fn submit(&mut self, job: Job) {
        if self.thread.is_some() {
            self.jobs.put(job);
        } else {
            self.results.put(render(&job, &mut self.inline));
        }
    }

    /// The newest result, if one arrived.
    pub fn take(&self) -> Option<Rendered> {
        self.results.take()
    }

    /// Waits up to `timeout` for the next result.
    pub fn wait(&self, timeout: Duration) -> Option<Rendered> {
        self.results.wait_timeout(timeout)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.jobs.close();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u64, values: &[u8]) -> Arc<Frame> {
        Arc::new(Frame::from_gray(
            id,
            values.len() as u32,
            1,
            false,
            values.to_vec(),
        ))
    }

    fn look(mode: RangeMode) -> Look {
        Look {
            part: 0,
            mode,
            manual: (0, 255),
            no_zeros: false,
            palette: Palette::grey(),
            token: TokenPrefs::default(),
        }
    }

    fn job(frame: &Arc<Frame>, seq: u64, look: Look) -> Job {
        Job {
            frame: frame.clone(),
            seq,
            look,
        }
    }

    #[test]
    fn auto_range_follows_the_data() {
        let f = frame(1, &[0, 10, 20, 40]);
        let r = render(&job(&f, 1, look(RangeMode::Auto)), &mut Cache::default());
        assert_eq!(r.data_range, Some((0, 40)));
        let image = r.image.expect("decoded");
        assert_eq!(image.resolution(), [4, 1]);
        // Grey palette: the lowest value is black, the highest white.
        assert_eq!(image.pixels()[0], Color32::BLACK);
        assert_eq!(image.pixels()[3], Color32::WHITE);
        assert_eq!(r.hist.iter().sum::<u32>(), 4);
    }

    #[test]
    fn recolouring_reuses_the_decoded_part() {
        let f = frame(1, &[0, 10, 20, 40]);
        let mut cache = Cache::default();
        let a = render(&job(&f, 1, look(RangeMode::Auto)), &mut cache);
        let mut manual = look(RangeMode::Manual);
        manual.manual = (10, 20);
        let b = render(&job(&f, 1, manual), &mut cache);
        assert!(Arc::ptr_eq(
            a.decoded.as_ref().unwrap(),
            b.decoded.as_ref().unwrap()
        ));
        // Window 10..=20: 0 and 10 black, 20 and 40 white.
        let px = b.image.unwrap().pixels().to_vec();
        assert_eq!(
            px,
            [
                Color32::BLACK,
                Color32::BLACK,
                Color32::WHITE,
                Color32::WHITE
            ]
        );
        // Zeros off: histogram and Auto range without the 0.
        let mut no_zeros = look(RangeMode::Auto);
        no_zeros.no_zeros = true;
        let c = render(&job(&f, 1, no_zeros), &mut cache);
        assert_eq!(c.data_range, Some((10, 40)));
        assert_eq!(c.hist.iter().sum::<u32>(), 3);
        // A new frame is decoded again.
        let g = frame(2, &[5, 6, 7, 8]);
        let d = render(&job(&g, 2, look(RangeMode::Auto)), &mut cache);
        assert_eq!(d.data_range, Some((5, 8)));
        assert_eq!(d.decoded.unwrap().frame_id, 2);
    }

    #[test]
    fn missing_part_gives_no_image() {
        let f = frame(1, &[1, 2]);
        let mut l = look(RangeMode::Auto);
        l.part = 3;
        let r = render(&job(&f, 1, l), &mut Cache::default());
        assert!(r.decoded.is_none() && r.image.is_none() && r.data_range.is_none());
    }

    #[test]
    fn thread_renders_the_newest_job() {
        let mut r = Renderer::spawn(|| {});
        let f = frame(1, &[1, 2, 3]);
        r.submit(job(&f, 1, look(RangeMode::Full)));
        let first = r.wait(Duration::from_secs(10)).expect("rendered");
        assert_eq!((first.seq, first.look.mode), (1, RangeMode::Full));
        let g = frame(2, &[4, 5, 6]);
        r.submit(job(&g, 2, look(RangeMode::Auto)));
        let second = r.wait(Duration::from_secs(10)).expect("rendered");
        assert_eq!((second.seq, second.data_range), (2, Some((4, 6))));
        assert!(r.take().is_none());
    }
}
