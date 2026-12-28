//! Small helpers: hashing, time stamps, paths and external commands.

use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

/// Hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    use std::io::Read as _;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Hex SHA-256 of bytes.
pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// UTC calendar time `(year, month, day, hour, minute, second)` of `time`.
fn civil(time: SystemTime) -> (i64, u32, u32, u32, u32, u32) {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (rem / 3600) as u32,
        (rem / 60 % 60) as u32,
        (rem % 60) as u32,
    )
}

/// RFC 3339 UTC time stamp, for example `2026-11-27T08:15:00Z`.
pub fn rfc3339(time: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = civil(time);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Compact UTC time stamp for directory names, for example `20261127T081500Z`.
pub fn compact(time: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = civil(time);
    format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
}

/// The workspace root: the nearest ancestor of the current directory whose
/// `Cargo.toml` declares `[workspace]`, or the current directory.
pub fn workspace_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    cwd.ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .is_ok_and(|text| text.lines().any(|l| l.trim() == "[workspace]"))
        })
        .map_or(cwd.clone(), Path::to_path_buf)
}

/// `path` relative to `root` when it lies inside it, so results carry no
/// machine-specific absolute paths.
pub fn display_path(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .map_or_else(|_| path.display().to_string(), |p| p.display().to_string())
}

/// Trimmed standard output of a command that succeeded.
pub fn output(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Parses a duration such as `90s`, `10m`, `2h` or `3d` (a bare number is seconds).
pub fn parse_duration(text: &str) -> Result<std::time::Duration, String> {
    let text = text.trim();
    let (number, unit) = text
        .find(|c: char| !c.is_ascii_digit())
        .map_or((text, "s"), |i| text.split_at(i));
    let n: u64 = number
        .parse()
        .map_err(|_| format!("bad duration {text:?}; use for example 90s, 10m, 2h or 3d"))?;
    let seconds = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return Err(format!("bad duration unit in {text:?}; use s, m, h or d")),
    };
    Ok(std::time::Duration::from_secs(seconds))
}

/// A length of time for people: `45 s`, `12 min`, `1 h 40 min`.
pub fn minutes(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s < 90 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", (s + 30) / 60)
    } else {
        let m = (s + 30) / 60;
        format!("{} h {} min", m / 60, m % 60)
    }
}

/// Trimmed contents of a file.
#[cfg(target_os = "linux")]
pub fn read_trimmed(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| {
            s.trim_matches(|c: char| c.is_whitespace() || c == '\0')
                .to_owned()
        })
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn time_stamps() {
        let t = UNIX_EPOCH + Duration::from_secs(1_795_737_600 + 3 * 3600 + 4 * 60 + 5);
        assert_eq!(rfc3339(t), "2026-11-27T03:04:05Z");
        assert_eq!(compact(t), "20261127T030405Z");
        assert_eq!(rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_duration("3d").unwrap(), Duration::from_secs(259_200));
        assert!(parse_duration("1y").is_err());
        assert!(parse_duration("m").is_err());
    }

    #[test]
    fn lengths_of_time() {
        assert_eq!(minutes(44.6), "45 s");
        assert_eq!(minutes(700.0), "12 min");
        assert_eq!(minutes(4020.0), "1 h 7 min");
    }

    #[test]
    fn hashes() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

/// Reject paths the peer control socket cannot bind, before starting a client.
#[cfg(any(target_os = "linux", test))]
pub fn check_control_socket(work: &Path) -> Result<(), String> {
    let socket = std::path::absolute(work.join("run/control.sock"))
        .map_err(|err| format!("resolve working directory: {err}"))?;
    std::os::unix::net::SocketAddr::from_pathname(&socket)
        .map(|_| ())
        .map_err(|err| {
            format!("control socket {} cannot be used: {err}; choose a shorter --out directory such as /tmp/rv", socket.display())
        })
}

#[cfg(test)]
#[test]
fn unix_socket_preflight_rejects_long_work_directories() {
    assert!(check_control_socket(Path::new("/tmp/rv")).is_ok());
    let path = Path::new("/tmp").join("x".repeat(110));
    assert!(
        check_control_socket(&path)
            .unwrap_err()
            .contains("shorter --out")
    );
}
