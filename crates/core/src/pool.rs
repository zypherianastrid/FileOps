//! Reusable aligned buffer pool and token-bucket bandwidth limiter.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Pool of reusable byte buffers to avoid per-file heap allocations on hot paths.
pub struct BufferPool {
    buffers: Mutex<Vec<Vec<u8>>>,
    buffer_size: usize,
    max_pooled: usize,
}

impl BufferPool {
    /// Creates a new `BufferPool` with fixed-size reusable buffers.
    pub fn new(buffer_size: usize, max_pooled: usize) -> Self {
        Self {
            buffers: Mutex::new(Vec::with_capacity(max_pooled)),
            buffer_size: buffer_size.max(4096),
            max_pooled,
        }
    }

    /// Acquires a buffer from the pool, or allocates a page-aligned-friendly buffer if empty.
    pub fn acquire(&self) -> Vec<u8> {
        if let Ok(mut guard) = self.buffers.lock() {
            if let Some(buf) = guard.pop() {
                return buf;
            }
        }
        vec![0u8; self.buffer_size]
    }

    /// Returns a buffer to the pool for reuse.
    pub fn release(&self, mut buf: Vec<u8>) {
        if buf.len() != self.buffer_size {
            buf.resize(self.buffer_size, 0);
        }
        if let Ok(mut guard) = self.buffers.lock() {
            if guard.len() < self.max_pooled {
                guard.push(buf);
            }
        }
    }

    /// Configured buffer size in bytes.
    pub fn buffer_size(&self) -> usize {
        self.buffer_size
    }
}

/// Optional byte-rate limiter using a simple thread-safe token bucket.
pub struct BandwidthLimiter {
    bytes_per_sec: u64,
    state: Mutex<LimiterState>,
}

struct LimiterState {
    tokens: f64,
    last_refill: Instant,
}

impl BandwidthLimiter {
    /// Creates a new limiter capping throughput at `bytes_per_sec`.
    pub fn new(bytes_per_sec: u64) -> Self {
        let cap = bytes_per_sec.max(4096);
        Self {
            bytes_per_sec: cap,
            state: Mutex::new(LimiterState {
                tokens: cap as f64,
                last_refill: Instant::now(),
            }),
        }
    }

    /// Blocks the calling worker briefly until `bytes` tokens are available.
    pub fn consume(&self, bytes: u64) {
        let mut remaining = bytes as f64;
        while remaining > 0.0 {
            let sleep_dur = {
                let Ok(mut guard) = self.state.lock() else {
                    return;
                };
                let now = Instant::now();
                let elapsed = now.duration_since(guard.last_refill).as_secs_f64();
                guard.last_refill = now;
                let max_tokens = self.bytes_per_sec as f64;
                guard.tokens = (guard.tokens + elapsed * max_tokens).min(max_tokens);

                if guard.tokens >= remaining {
                    guard.tokens -= remaining;
                    remaining = 0.0;
                    None
                } else if guard.tokens >= 4096.0 {
                    remaining -= guard.tokens;
                    guard.tokens = 0.0;
                    Some(Duration::from_millis(2))
                } else {
                    let deficit = remaining.min(max_tokens) - guard.tokens;
                    let secs = (deficit / max_tokens).clamp(0.001, 0.1);
                    Some(Duration::from_secs_f64(secs))
                }
            };
            if let Some(dur) = sleep_dur {
                std::thread::sleep(dur);
            }
        }
    }
}
