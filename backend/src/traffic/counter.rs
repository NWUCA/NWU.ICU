use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Sample {
    pub(super) interface: String,
    pub(super) boot: String,
    pub(super) rx: u64,
    pub(super) tx: u64,
}

impl Sample {
    pub(super) fn delta(&self, previous: &Self) -> (u64, u64) {
        if self.boot != previous.boot {
            return (self.rx, self.tx);
        }
        // A failover can switch back to an already counted device. Establish
        // a new baseline instead of charging its entire lifetime again.
        if self.interface != previous.interface {
            return (0, 0);
        }
        // A driver reset or wrap may affect only one direction.
        (
            self.rx.checked_sub(previous.rx).unwrap_or(self.rx),
            self.tx.checked_sub(previous.tx).unwrap_or(self.tx),
        )
    }

    pub(super) fn total(&self) -> u64 {
        self.rx.saturating_add(self.tx)
    }
}

fn valid_interface(name: &str) -> bool {
    !matches!(name, "" | "." | ".." | "lo" | "lo0")
        && name.len() < 16
        && !name
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'/' | b':'))
}

fn default_interface(ipv4: &str, ipv6: &str) -> Result<String> {
    const RTF_UP: u32 = 0x1;
    const RTF_REJECT: u32 = 0x200;
    const ZERO_V6: &str = "00000000000000000000000000000000";
    // /proc/net/route uses decimal metrics, /proc/net/ipv6_route hexadecimal.
    let v4 = ipv4.lines().filter_map(|line| {
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        let [name, "00000000", _, flags, _, _, metric, "00000000", ..] = fields.as_slice() else {
            return None;
        };
        Some((
            metric.parse::<u32>().ok()?,
            u32::from_str_radix(flags, 16).ok()?,
            *name,
        ))
    });
    let v6 = ipv6.lines().filter_map(|line| {
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        let [ZERO_V6, "00", ZERO_V6, "00", _, metric, _, _, flags, name] = fields.as_slice() else {
            return None;
        };
        Some((
            u32::from_str_radix(metric, 16).ok()?,
            u32::from_str_radix(flags, 16).ok()?,
            *name,
        ))
    });
    // min_by_key keeps the first equal entry, preferring IPv4 on a tie.
    v4.chain(v6)
        .filter(|&(_, flags, name)| {
            flags & (RTF_UP | RTF_REJECT) == RTF_UP && valid_interface(name)
        })
        .min_by_key(|&(metric, _, _)| metric)
        .map(|(_, _, name)| name.to_owned())
        .context("no usable default route in /proc/net/route or /proc/net/ipv6_route")
}

fn routes(path: &str) -> Result<String> {
    match fs::read_to_string(path) {
        // A kernel may lack one of the two address families.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        result => result.with_context(|| format!("reading {path}")),
    }
}

fn counters(dev: &str, interface: &str) -> Result<(u64, u64)> {
    let row = dev
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim() == interface)
        .with_context(|| format!("missing interface {interface} in /proc/net/dev"))?;
    // Linux exposes eight receive fields followed by eight transmit fields.
    let fields = row.1.split_ascii_whitespace().collect::<Vec<_>>();
    ensure!(
        fields.len() >= 16,
        "short row for {interface} in /proc/net/dev"
    );
    let rx = fields[0]
        .parse()
        .with_context(|| format!("invalid RX bytes for {interface}"))?;
    let tx = fields[8]
        .parse()
        .with_context(|| format!("invalid TX bytes for {interface}"))?;
    Ok((rx, tx))
}

pub(super) fn read(interface: &str) -> Result<Sample> {
    let interface = interface.trim();
    let interface = if interface.is_empty() || interface.eq_ignore_ascii_case("auto") {
        default_interface(
            &routes("/proc/net/route")?,
            &routes("/proc/net/ipv6_route")?,
        )?
    } else {
        ensure!(
            valid_interface(interface),
            "invalid traffic interface {interface:?}"
        );
        interface.to_owned()
    };
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .context("reading /proc/sys/kernel/random/boot_id")?;
    let boot = Uuid::parse_str(boot.trim())
        .context("invalid Linux boot ID")?
        .to_string();
    let dev = fs::read_to_string("/proc/net/dev").context("reading /proc/net/dev")?;
    let (rx, tx) = counters(&dev, &interface)?;
    Ok(Sample {
        interface,
        boot,
        rx,
        tx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_one_up_default_route_across_families() -> Result<()> {
        let v4 = "\
Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT
lo 00000000 00000000 0001 0 0 0 00000000 0 0 0
down 00000000 00000000 0000 0 0 0 00000000 0 0 0
reject 00000000 00000000 0201 0 0 0 00000000 0 0 0
eth0 00000000 00000000 0001 0 0 0 00000080 0 0 0
eth1 00000000 0100000A 0003 0 0 200 00000000 0 0 0
eth2 00000000 0100000A 0003 0 0 100 00000000 0 0 0";
        let v6 = "\
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000064 00000000 00000000 00000003 ens3";
        assert_eq!(default_interface(v4, "")?, "eth2");
        assert_eq!(default_interface("", v6)?, "ens3");
        assert_eq!(default_interface(v4, v6)?, "eth2");
        assert_eq!(
            default_interface(v4, &v6.replace("00000064", "0000003f"))?,
            "ens3"
        );
        assert!(default_interface("unreadable", &v6.replace(" 00 ", " 40 ")).is_err());
        Ok(())
    }

    #[test]
    fn reads_only_the_named_device_and_rejects_missing_or_broken_rows() -> Result<()> {
        let dev = "\
   lo: 123 0 0 0 0 0 0 0 123 0 0 0 0 0 0 0
eth10: 456 0 0 0 0 0 0 0 789 0 0 0 0 0 0 0
 eth1: 9000000000 1 2 3 4 5 6 7 8000000000 9 10 11 12 13 14 15";
        assert_eq!(counters(dev, "eth1")?, (9_000_000_000, 8_000_000_000));
        assert!(counters(dev, "eth").is_err());
        assert!(counters("eth1: 1 2", "eth1").is_err());
        assert!(counters(&dev.replace("8000000000", "bogus"), "eth1").is_err());
        assert!(valid_interface("enp0s3.100"));
        assert!(read("lo").is_err());
        assert!(read("../eth1").is_err());
        Ok(())
    }

    #[test]
    fn deltas_handle_repeated_samples_resets_failover_and_reboots() -> Result<()> {
        let previous = Sample {
            interface: "eth0".into(),
            boot: "first".into(),
            rx: 500,
            tx: 100,
        };
        let previous: Sample = serde_json::from_str(&serde_json::to_string(&previous)?)?;
        let mut current = Sample {
            rx: 800,
            tx: 150,
            ..previous.clone()
        };
        assert_eq!(current.delta(&previous), (300, 50));
        assert_eq!(current.delta(&current), (0, 0));
        current.rx = 20;
        assert_eq!(current.delta(&previous), (20, 50));
        current.rx = 800;
        current.tx = 10;
        assert_eq!(current.delta(&previous), (300, 10));
        current.interface = "eth1".into();
        assert_eq!(current.delta(&previous), (0, 0));
        assert_eq!(previous.delta(&current), (0, 0));
        current.boot = "second".into();
        assert_eq!(current.delta(&previous), (800, 10));
        current.interface = "eth0".into();
        assert_eq!(current.delta(&previous), (800, 10));
        assert_eq!(current.total(), 810);
        current.rx = u64::MAX;
        assert_eq!(current.total(), u64::MAX);
        Ok(())
    }
}
