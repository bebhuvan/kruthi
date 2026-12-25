//! Timing statistics, Linux `/proc/self/status` `VmRSS` sampling, and RAII temp file cleanup.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Summary statistics over a non-empty slice of timing samples (in milliseconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimingStats {
    pub min: f64,
    pub median: f64,
    pub p95: f64,
    pub max: f64,
}

impl TimingStats {
    pub fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self {
                min: 0.0,
                median: 0.0,
                p95: 0.0,
                max: 0.0,
            };
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let len = sorted.len();
        let min = sorted[0];
        let max = sorted[len - 1];
        let median = if len % 2 == 1 {
            sorted[len / 2]
        } else {
            (sorted[len / 2 - 1] + sorted[len / 2]) * 0.5
        };
        let p95_idx = ((len as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(len - 1);
        let p95 = sorted[p95_idx];
        Self {
            min,
            median,
            p95,
            max,
        }
    }

    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "min": round3(self.min),
            "median": round3(self.median),
            "p95": round3(self.p95),
            "max": round3(self.max),
        })
    }
}

pub fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Parse `VmRSS:` (in kB) from Linux `/proc/self/status` text.
pub fn parse_vm_rss_kb(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let token = rest.split_whitespace().next()?;
            return token.parse::<u64>().ok();
        }
    }
    None
}

/// Read current process resident set size in megabytes on Linux.
#[cfg(target_os = "linux")]
pub fn read_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb = parse_vm_rss_kb(&status)?;
    Some(kb as f64 / 1024.0)
}

#[cfg(not(target_os = "linux"))]
pub fn read_rss_mb() -> Option<f64> {
    None
}

/// RAII guard that removes a temporary file (and optional SQLite `-wal`/`-shm` sidecars) on drop.
pub struct TempFileGuard {
    path: PathBuf,
    sqlite_sidecars: bool,
}

impl TempFileGuard {
    pub fn unique_temp(prefix: &str, ext: &str, sqlite_sidecars: bool) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let filename = format!("{prefix}-{}-{nanos}.{ext}", std::process::id());
        Self {
            path: std::env::temp_dir().join(filename),
            sqlite_sidecars,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if self.sqlite_sidecars {
            let base = self.path.to_string_lossy();
            let _ = std::fs::remove_file(format!("{base}-wal"));
            let _ = std::fs::remove_file(format!("{base}-shm"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_self_status_vm_rss_kb() {
        let sample = "\
Name:\tkruthi-cli
State:\tR (running)
VmPeak:\t   52100 kB
VmSize:\t   48200 kB
VmRSS:\t   21504 kB
Threads:\t1
";
        assert_eq!(parse_vm_rss_kb(sample), Some(21504));
        assert_eq!(parse_vm_rss_kb("Name:\tfoo\n"), None);
    }

    #[test]
    fn computes_timing_stats() {
        let stats = TimingStats::from_samples(&[5.0, 1.0, 3.0, 4.0, 2.0]);
        assert_eq!(stats.min, 1.0);
        assert_eq!(stats.median, 3.0);
        assert_eq!(stats.p95, 5.0);
        assert_eq!(stats.max, 5.0);
    }
}
