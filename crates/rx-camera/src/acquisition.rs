//! Acquisition: a receive thread pops completed buffers from aravis-port's pool, copies each into
//! an immutable [`Frame`] and publishes the newest one in a [`FrameSlot`]. The GUI takes whatever
//! is newest on each repaint, so the latest frame wins (no fps cap).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aravis_port::memory::{BufferStatus, ImageInfo, PayloadType};
use aravis_port::{BufferPoolHandle, StreamStatistics};

/// One received frame, immutable and cheap to share.
#[derive(Debug, Clone)]
pub struct Frame {
    pub frame_id: u64,
    pub timestamp_ns: u64,
    pub status: BufferStatus,
    pub payload_type: PayloadType,
    pub image: Option<ImageInfo>,
    pub data: Arc<[u8]>,
    pub received: Instant,
    /// Expected part layout (from the node map at start, or from the leader when that didn't fit).
    pub layout: Arc<rx_data::layout::Layout>,
    /// PixelNorming per part of `layout` (identity when unknown).
    pub norming: Arc<[rx_data::norming::PixelNorming]>,
}

impl Frame {
    /// A frame that did not come from the camera (TIFF import): one Mono8 / Mono16 part over
    /// `data` (little-endian for 16 bit), identity norming.
    pub fn from_gray(frame_id: u64, width: u32, height: u32, bits16: bool, data: Vec<u8>) -> Frame {
        let pf = if bits16 {
            rx_data::pixel::PixelFormat::Mono16
        } else {
            rx_data::pixel::PixelFormat::Mono8
        };
        let info = ImageInfo {
            pixel_format: pf.code(),
            width,
            height,
            x_offset: 0,
            y_offset: 0,
        };
        let layout = crate::layout_params::layout_from_image_info(&info, data.len());
        Frame {
            frame_id,
            timestamp_ns: 0,
            status: BufferStatus::Success,
            payload_type: PayloadType::Image,
            image: Some(info),
            data: Arc::from(data),
            received: Instant::now(),
            layout: Arc::new(layout),
            norming: Arc::new([]),
        }
    }

    /// A frame assembled from a file (GenDC container): any part layout over `data`.
    pub fn from_parts(
        frame_id: u64,
        timestamp_ns: u64,
        layout: rx_data::layout::Layout,
        data: Vec<u8>,
        norming: Vec<rx_data::norming::PixelNorming>,
    ) -> Frame {
        let image = layout.parts.first().map(|p| ImageInfo {
            pixel_format: p.pixel_format.code(),
            width: p.width,
            height: p.height,
            x_offset: p.offset_x,
            y_offset: p.offset_y,
        });
        Frame {
            frame_id,
            timestamp_ns,
            status: BufferStatus::Success,
            payload_type: if layout.parts.len() > 1 {
                PayloadType::Multipart
            } else {
                PayloadType::Image
            },
            image,
            data: Arc::from(data),
            received: Instant::now(),
            layout: Arc::new(layout),
            norming: Arc::from(norming),
        }
    }

    /// Norming of part `i` (identity when unknown).
    pub fn norming(&self, i: usize) -> rx_data::norming::PixelNorming {
        self.norming.get(i).copied().unwrap_or_default()
    }

    pub fn complete(&self) -> bool {
        self.status == BufferStatus::Success
    }
}

/// Latest-frame-wins mailbox shared between the receive thread and the GUI.
#[derive(Default)]
pub struct FrameSlot {
    frame: Mutex<Option<Arc<Frame>>>,
    seq: AtomicU64,
}

impl FrameSlot {
    pub fn publish(&self, f: Frame) {
        *self.frame.lock().expect("frame slot poisoned") = Some(Arc::new(f));
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// Sequence number, incremented on every publish (cheap change detection for views).
    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.frame.lock().expect("frame slot poisoned").clone()
    }

    pub fn clear(&self) {
        *self.frame.lock().expect("frame slot poisoned") = None;
        self.seq.fetch_add(1, Ordering::Release);
    }
}

/// Live numbers for the info pane: frames, corrupt frames, rates, stream statistics.
#[derive(Debug, Clone, Default)]
pub struct AcqStats {
    pub running: bool,
    pub frames: u64,
    pub corrupt: u64,
    pub frame_rate: f64,
    /// MiB/s = rate × payload / 2^20.
    pub bandwidth_mib: f64,
    pub last_payload: usize,
    pub stream: Option<StreamStatistics>,
}

pub(crate) struct Receiver {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

/// Layout and norming expected from the node map at stream start.
pub(crate) struct Expected {
    pub layout: Arc<rx_data::layout::Layout>,
    pub norming: Arc<[rx_data::norming::PixelNorming]>,
}

impl Receiver {
    /// Spawn the receive loop over `pool`. `timeout` is the acquisition timeout after which the
    /// rates drop to zero.
    pub(crate) fn spawn(
        pool: BufferPoolHandle,
        slot: Arc<FrameSlot>,
        stats: Arc<Mutex<AcqStats>>,
        timeout: Duration,
        wake: Arc<dyn Fn() + Send + Sync>,
        expected: Expected,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let join = std::thread::Builder::new()
            .name("acquisition".into())
            .spawn(move || receive_loop(pool, slot, stats, timeout, wake, stop2, expected))
            .expect("spawn acquisition thread");
        Self {
            stop,
            join: Some(join),
        }
    }

    pub(crate) fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn receive_loop(
    pool: BufferPoolHandle,
    slot: Arc<FrameSlot>,
    stats: Arc<Mutex<AcqStats>>,
    timeout: Duration,
    wake: Arc<dyn Fn() + Send + Sync>,
    stop: Arc<AtomicBool>,
    expected: Expected,
) {
    let Expected {
        layout: node_layout,
        norming: node_norming,
    } = expected;
    let fallback_norming: Arc<[rx_data::norming::PixelNorming]> =
        node_norming.iter().take(1).copied().collect();
    let mut fallback: Option<(u32, u32, u32, usize, Arc<rx_data::layout::Layout>)> = None;
    let mut window_start = Instant::now();
    let mut window_frames = 0u64;
    let mut window_bytes = 0usize;
    let mut last_frame = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Some(buf) = pool.timeout_pop_buffer(Duration::from_millis(100)) else {
            if last_frame.elapsed() > timeout {
                let mut s = stats.lock().expect("stats poisoned");
                s.frame_rate = 0.0;
                s.bandwidth_mib = 0.0;
            }
            continue;
        };
        last_frame = Instant::now();
        // The node-map layout must fit the payload; otherwise derive one part from the leader.
        let len = buf.data().len();
        let layout = match (node_layout.validate(len), buf.image) {
            (Ok(()), _) => node_layout.clone(),
            (Err(_), Some(info)) => {
                let key = (info.width, info.height, info.pixel_format, len);
                match &fallback {
                    Some((w, h, p, l, lay)) if (*w, *h, *p, *l) == key => lay.clone(),
                    _ => {
                        let lay =
                            Arc::new(crate::layout_params::layout_from_image_info(&info, len));
                        fallback = Some((key.0, key.1, key.2, key.3, lay.clone()));
                        lay
                    }
                }
            }
            (Err(_), None) => node_layout.clone(),
        };
        let frame = Frame {
            frame_id: buf.frame_id,
            timestamp_ns: buf.timestamp_ns,
            status: buf.status,
            payload_type: buf.payload_type,
            image: buf.image,
            data: Arc::from(buf.data()),
            received: last_frame,
            norming: if Arc::ptr_eq(&layout, &node_layout) {
                node_norming.clone()
            } else {
                fallback_norming.clone()
            },
            layout,
        };
        let len = frame.data.len();
        let complete = frame.complete();
        pool.push_buffer(buf);

        window_frames += 1;
        window_bytes += len;
        {
            let mut s = stats.lock().expect("stats poisoned");
            s.frames += 1;
            if !complete {
                s.corrupt += 1;
            }
            s.last_payload = len;
            let dt = window_start.elapsed().as_secs_f64();
            if dt >= 1.0 {
                s.frame_rate = window_frames as f64 / dt;
                s.bandwidth_mib = window_bytes as f64 / dt / (1024.0 * 1024.0);
                window_start = Instant::now();
                window_frames = 0;
                window_bytes = 0;
            }
        }
        // Incomplete frames are still shown; views can check `status`.
        slot.publish(frame);
        wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_keeps_latest() {
        let slot = FrameSlot::default();
        assert!(slot.latest().is_none());
        let mk = |id| Frame {
            frame_id: id,
            timestamp_ns: 0,
            status: BufferStatus::Success,
            payload_type: PayloadType::Image,
            image: None,
            data: Arc::from(&[1u8, 2][..]),
            received: Instant::now(),
            layout: Default::default(),
            norming: Arc::new([]),
        };
        slot.publish(mk(1));
        slot.publish(mk(2));
        assert_eq!(slot.latest().unwrap().frame_id, 2);
        assert_eq!(slot.seq(), 2);
    }
}
