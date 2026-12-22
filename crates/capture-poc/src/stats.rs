//! Timing summary of a recording.

use std::fmt;

#[derive(Default)]
pub struct Stats {
    /// Screen timestamp of each captured frame, in seconds.
    pub timestamps: Vec<f64>,
    /// Refreshes where macOS reported that nothing changed.
    pub unchanged: usize,
    /// Milliseconds from the screen timestamp until the frame reached this process.
    /// Negative when the frame arrives before it is due on screen.
    pub capture: Vec<f64>,
    /// Milliseconds.
    pub encode: Vec<f64>,
    pub keyframes: usize,
    pub bytes: usize,
    pub errors: Vec<String>,
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "frames: {} captured, {} unchanged, {} encoded, {} keyframes, {} errors",
            self.timestamps.len(),
            self.unchanged,
            self.encode.len(),
            self.keyframes,
            self.errors.len()
        )?;
        if let (Some(first), Some(last)) = (self.timestamps.first(), self.timestamps.last())
            && last > first
        {
            let seconds = last - first;
            let gaps = self.timestamps.windows(2).map(|w| w[1] - w[0]);
            writeln!(
                f,
                "rate: {:.1} fps, longest gap {:.1} ms, {:.1} Mbps",
                (self.timestamps.len() - 1) as f64 / seconds,
                gaps.fold(0.0, f64::max) * 1000.0,
                self.bytes as f64 * 8.0 / seconds / 1e6
            )?;
            write!(f, "gaps over 25 ms (at second: length):")?;
            for pair in self.timestamps.windows(2) {
                let gap = pair[1] - pair[0];
                if gap > 0.025 {
                    write!(f, " {:.2}: {:.0}", pair[0] - first, gap * 1000.0)?;
                }
            }
            writeln!(f)?;
        }
        write_times(f, "capture delay", &self.capture)?;
        write_times(f, "encode time", &self.encode)?;
        if let Some(error) = self.errors.first() {
            writeln!(f, "first error: {error}")?;
        }
        Ok(())
    }
}

fn write_times(f: &mut fmt::Formatter<'_>, label: &str, times: &[f64]) -> fmt::Result {
    let (Some(median), Some(p95)) = (percentile(times, 50), percentile(times, 95)) else {
        return Ok(());
    };
    writeln!(
        f,
        "{label}: median {:.1} ms, 95% under {:.1} ms",
        median, p95
    )
}

pub fn percentile(times: &[f64], percent: usize) -> Option<f64> {
    let mut sorted = times.to_vec();
    sorted.sort_unstable_by(f64::total_cmp);
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_uses_the_nearest_rank() {
        let times: Vec<_> = (1..=20).rev().map(f64::from).collect();
        assert_eq!(percentile(&times, 50), Some(10.0));
        assert_eq!(percentile(&times, 95), Some(19.0));
        assert_eq!(percentile(&[], 50), None);
    }
}
