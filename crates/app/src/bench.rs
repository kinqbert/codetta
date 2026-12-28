//! `--bench SECONDS`: scrolls the whole list back and forth, then reports.

use std::time::{Duration, Instant};

use crate::{covers::Covers, memory};

/// Rows per second. Covers 10,000 rows in 20 seconds.
pub const ROWS_PER_SECOND: f32 = 500.0;
const SAMPLE_EVERY: Duration = Duration::from_secs(5);

pub struct Bench {
    pub length: Duration,
    pub started: Instant,
    last_frame: Option<Instant>,
    last_sample: Option<Instant>,
    frames: Vec<f32>,
    memory: Vec<u64>,
    peak_covers: usize,
}

impl Bench {
    pub fn new(length: Duration) -> Self {
        Self {
            length,
            started: Instant::now(),
            last_frame: None,
            last_sample: None,
            frames: Vec::new(),
            memory: Vec::new(),
            peak_covers: 0,
        }
    }

    pub fn frame(&mut self, covers: &Covers) {
        let now = Instant::now();
        if let Some(last) = self.last_frame.replace(now) {
            self.frames.push((now - last).as_secs_f32() * 1000.0);
        }
        self.peak_covers = self.peak_covers.max(covers.bytes());
        if self.last_sample.is_none_or(|t| now - t >= SAMPLE_EVERY) {
            self.last_sample = Some(now);
            self.memory.extend(memory::used());
        }
    }

    pub fn finished(&self) -> bool {
        self.started.elapsed() >= self.length
    }

    /// Where the list should be, as a fraction from 0 (top) to 1 (bottom).
    pub fn position(&self, rows: usize) -> f32 {
        let trips = self.started.elapsed().as_secs_f32() * ROWS_PER_SECOND / rows.max(1) as f32;
        let phase = trips % 2.0;
        if phase > 1.0 { 2.0 - phase } else { phase }
    }

    pub fn report(&mut self) {
        self.frames.sort_by(f32::total_cmp);
        let at = |q: f32| {
            let last = self.frames.len().saturating_sub(1);
            let index = (last as f32 * q) as usize;
            self.frames.get(index).copied().unwrap_or(0.0)
        };
        println!("frames            {}", self.frames.len());
        println!(
            "between frames    p50 {:.1} ms   p95 {:.1} ms   p99 {:.1} ms   max {:.1} ms",
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0)
        );
        println!("covers, peak      {:.1} MB", mb(self.peak_covers as u64));
        let samples: Vec<_> = self
            .memory
            .iter()
            .map(|m| format!("{:.0}", mb(*m)))
            .collect();
        println!("app memory, MB    {}", samples.join(" "));
        if let Some(now) = memory::used() {
            println!("app memory, end   {:.1} MB", mb(now));
        }
    }
}

pub fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
