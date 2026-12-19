//! Reusable byte-buffer scratch arena avoiding repeated heap allocations on hot paths.

/// Simple bounded LIFO pool of reusable `Vec<u8>` scratch buffers.
#[derive(Debug, Default)]
pub struct ScratchArena {
    buffers: Vec<Vec<u8>>,
    max_retained: usize,
    max_buffer_cap: usize,
}

impl ScratchArena {
    pub fn new(max_retained: usize, max_buffer_cap: usize) -> Self {
        Self {
            buffers: Vec::with_capacity(max_retained),
            max_retained,
            max_buffer_cap,
        }
    }

    /// Borrows a cleared buffer from the arena (or allocates a fresh one if empty).
    pub fn acquire(&mut self, min_capacity: usize) -> Vec<u8> {
        let mut buf = self.buffers.pop().unwrap_or_default();
        buf.clear();
        if buf.capacity() < min_capacity {
            buf.reserve(min_capacity - buf.capacity());
        }
        buf
    }

    /// Returns a buffer to the arena for reuse if within retention bounds.
    pub fn release(&mut self, mut buf: Vec<u8>) {
        if self.buffers.len() < self.max_retained && buf.capacity() <= self.max_buffer_cap {
            buf.clear();
            self.buffers.push(buf);
        }
    }

    #[inline]
    pub fn retained_count(&self) -> usize {
        self.buffers.len()
    }
}
