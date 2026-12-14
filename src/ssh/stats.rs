//! Remote host resource usage sampled over a session channel.

use anyhow::{anyhow, Result};

use super::session::SshSession;

/// One sample of a host's resource usage, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostStats {
    pub cpu: f32,
    pub mem: f32,
    pub disk: Option<f32>,
    /// Disk bytes in use and total, when `df` reported them.
    pub disk_used: Option<u64>,
    pub disk_total: Option<u64>,
}

/// Samples CPU twice (the delta is the instant load), then memory and disk.
const STATS_COMMAND: &str =
    "head -1 /proc/stat; sleep 0.3; head -1 /proc/stat; free -b; df -PB1 /";

/// Run [`STATS_COMMAND`] on the host and parse the output.
pub async fn fetch(session: &SshSession) -> Result<HostStats> {
    let output = session.exec(STATS_COMMAND).await?;
    parse(&output).ok_or_else(|| anyhow!("unexpected stats output"))
}

/// Parse the combined output of `/proc/stat`, `free -b` and `df -PB1 /`.
pub fn parse(output: &str) -> Option<HostStats> {
    let mut cpu_samples = Vec::new();
    let mut mem_total = None;
    let mut mem_available = None;
    let mut disk = None;
    let mut disk_used = None;
    let mut disk_total = None;
    for line in output.lines().map(str::trim) {
        if let Some(sample) = cpu_sample(line) {
            cpu_samples.push(sample);
        } else if let Some(rest) = line.strip_prefix("Mem:") {
            let fields: Vec<f64> = rest
                .split_whitespace()
                .map(|field| field.parse().unwrap_or(f64::NAN))
                .collect();
            mem_total = fields.first().copied();
            // `available` is the last column on modern procps; fall back to `free`.
            mem_available = fields.get(6).copied().or_else(|| fields.get(2).copied());
        } else if line.starts_with('/') {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let used: f64 = fields.get(2)?.parse().ok()?;
            let available: f64 = fields.get(3)?.parse().ok()?;
            let total = used + available;
            if total > 0.0 {
                disk = Some((used / total * 100.0) as f32);
                disk_used = Some(used as u64);
                disk_total = Some(total as u64);
            }
        }
    }
    let cpu = cpu_usage(&cpu_samples)?;
    let total = mem_total.filter(|total| *total > 0.0)?;
    let available = mem_available?;
    let mem = ((total - available) / total * 100.0) as f32;
    Some(HostStats {
        cpu,
        mem,
        disk,
        disk_used,
        disk_total,
    })
}

/// Aggregate metrics of one `/proc/stat` cpu line: (total, idle).
fn cpu_sample(line: &str) -> Option<(f64, f64)> {
    let rest = line.strip_prefix("cpu ")?;
    let fields: Vec<f64> = rest
        .split_whitespace()
        .map(|field| field.parse().ok())
        .collect::<Option<_>>()?;
    let total: f64 = fields.iter().sum();
    // idle + iowait count as idle time.
    let idle = fields.get(3).copied().unwrap_or(0.0) + fields.get(4).copied().unwrap_or(0.0);
    Some((total, idle))
}

fn cpu_usage(samples: &[(f64, f64)]) -> Option<f32> {
    let (total, idle) = match samples {
        [first, second, ..] => (second.0 - first.0, second.1 - first.1),
        [only] => *only,
        [] => return None,
    };
    if total <= 0.0 {
        return None;
    }
    Some(((total - idle) / total * 100.0).clamp(0.0, 100.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "cpu  100 0 50 800 50 0 0 0 0 0\n\
cpu  200 0 100 1600 100 0 0 0 0 0\n\
Mem:  8000 2000 6000 100 500 0 7000\n\
Filesystem 1024-blocks Used Available Capacity Mounted on\n\
/dev/sda1 100000 25000 75000 25% /\n";

    #[test]
    fn parses_cpu_memory_and_disk() {
        let stats = parse(SAMPLE).unwrap();
        // 300ms delta: 1000 busy of 1000 jiffies total -> 15%.
        assert!((stats.cpu - 15.0).abs() < 0.01, "cpu = {}", stats.cpu);
        // 1 GiB used of 8 GiB.
        assert!((stats.mem - 12.5).abs() < 0.01, "mem = {}", stats.mem);
        assert!((stats.disk.unwrap() - 25.0).abs() < 0.01);
        assert_eq!(stats.disk_used, Some(25000));
        assert_eq!(stats.disk_total, Some(100000));
    }

    #[test]
    fn falls_back_to_free_when_available_is_missing() {
        let output = "cpu  100 0 50 800 50 0 0 0 0 0\n\
cpu  200 0 100 1600 100 0 0 0 0 0\n\
Mem:  4000 1000 3000 0 0 0\n";
        let stats = parse(output).unwrap();
        // available missing -> free column (3000) used.
        assert!((stats.mem - 25.0).abs() < 0.01, "mem = {}", stats.mem);
        assert_eq!(stats.disk, None);
    }

    #[test]
    fn rejects_unexpected_output() {
        assert!(parse("").is_none());
        assert!(parse("garbage\n").is_none());
        assert!(parse("cpu  1 2 3 4 5\nMem: 100\n").is_none());
    }
}
