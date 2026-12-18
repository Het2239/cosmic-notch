//! Spring animation for one value, stepped from the GTK frame clock.

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    /// Slightly under-damped (damping ratio ≈ 0.74): overshoots a little,
    /// then settles in about 350 ms.
    pub fn bouncy(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 260.0, damping: 24.0 }
    }

    /// Critically damped: no overshoot. For opacity.
    pub fn smooth(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 400.0, damping: 40.0 }
    }

    /// Faster by `factor` with the same feel (same damping ratio).
    pub fn sped_up(mut self, factor: f32) -> Self {
        self.stiffness *= factor;
        self.damping *= factor.sqrt();
        self
    }

    pub fn set_target(&mut self, t: f32) {
        self.target = t;
    }

    /// Jumps to a value with no motion.
    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }

    /// Advances by `dt` seconds in small fixed steps, so it behaves the same
    /// at any refresh rate. Long gaps (a stalled frame) are capped.
    pub fn step(&mut self, dt: f32) {
        let mut left = dt.clamp(0.0, 0.05);
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            let force = self.stiffness * (self.target - self.value) - self.damping * self.velocity;
            self.velocity += force * h;
            self.value += self.velocity * h;
            left -= h;
        }
    }

    pub fn settled(&self) -> bool {
        let scale = self.target.abs().max(1.0);
        (self.target - self.value).abs() < 0.002 * scale && self.velocity.abs() < 0.02 * scale
    }

    /// Steps, and snaps exactly onto the target once settled.
    /// Returns true while still moving.
    pub fn tick(&mut self, dt: f32) -> bool {
        if self.settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        self.step(dt);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut s: Spring, secs: f32) -> (Spring, f32) {
        let mut peak = s.value;
        let mut t = 0.0;
        while t < secs {
            s.tick(1.0 / 60.0);
            peak = peak.max(s.value);
            t += 1.0 / 60.0;
        }
        (s, peak)
    }

    #[test]
    fn bouncy_overshoots_slightly_then_settles() {
        let mut s = Spring::bouncy(200.0);
        s.set_target(640.0);
        let (s, peak) = run(s, 1.5);
        assert_eq!(s.value, 640.0);
        assert!(peak > 640.0 && peak < 640.0 + 0.08 * 440.0, "peak {peak}");
    }

    #[test]
    fn smooth_never_overshoots() {
        let mut s = Spring::smooth(0.0);
        s.set_target(1.0);
        let (s, peak) = run(s, 1.0);
        assert_eq!(s.value, 1.0);
        assert!(peak <= 1.0 + 1e-3, "peak {peak}");
    }

    #[test]
    fn same_result_at_60_and_144_hz() {
        let mut a = Spring::bouncy(0.0);
        let mut b = Spring::bouncy(0.0);
        a.set_target(100.0);
        b.set_target(100.0);
        for _ in 0..12 {
            a.step(1.0 / 60.0);
        }
        for _ in 0..(144 * 12 / 60) {
            b.step(1.0 / 144.0);
        }
        assert!((a.value - b.value).abs() < 1.5, "{} vs {}", a.value, b.value);
    }
}
