//! Target-safe monotonic timer: wraps `std::time::Instant` natively and returns `0.0` ms on
//! `wasm32` where `std::time::Instant::now()` panics (CAP-11 §5.4, §10.1).

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct Timer(std::time::Instant);

#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone, Copy)]
pub struct Timer;

impl Timer {
    // @spec CAP-11#5.4
    #[inline]
    pub fn now() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self(std::time::Instant::now())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self
        }
    }

    // @spec CAP-11#5.4
    #[inline]
    pub fn elapsed_ms(&self) -> f64 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.0.elapsed().as_secs_f64() * 1000.0
        }
        #[cfg(target_arch = "wasm32")]
        {
            0.0
        }
    }
}
