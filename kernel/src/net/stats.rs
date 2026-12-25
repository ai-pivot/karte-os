//! RX frame census (diagnostic counters), shared across architectures.
//!
//! The counters live here rather than in an arch-specific driver module so
//! that the cross-architecture stack (`net::device` records, `net::iface`
//! reports) can use them on both riscv64 and x86_64. Every received frame is
//! classified unconditionally — this is a diagnostic counter, never sampled.

use core::sync::atomic::{AtomicU32, Ordering};

/// RX frame counters by EtherType.
pub static RX_TYPE_ARP: AtomicU32 = AtomicU32::new(0);
pub static RX_TYPE_IPV4: AtomicU32 = AtomicU32::new(0);
pub static RX_TYPE_OTHER: AtomicU32 = AtomicU32::new(0);
/// IPv4 protocol breakdown (diagnostic).
pub static RX_V4_TCP: AtomicU32 = AtomicU32::new(0);
pub static RX_V4_UDP: AtomicU32 = AtomicU32::new(0);
pub static RX_V4_ICMP: AtomicU32 = AtomicU32::new(0);

/// Snapshot of the RX census.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RxCensus {
    pub arp: u32,
    pub ipv4: u32,
    pub other: u32,
    pub v4_tcp: u32,
    pub v4_udp: u32,
    pub v4_icmp: u32,
}

/// Classify one received Ethernet frame and bump the matching counters.
pub fn record_frame(frame: &[u8]) {
    let etype = if frame.len() >= 14 {
        ((frame[12] as u32) << 8) | frame[13] as u32
    } else {
        0
    };
    match etype {
        0x0806 => {
            RX_TYPE_ARP.fetch_add(1, Ordering::Relaxed);
        }
        0x0800 => {
            RX_TYPE_IPV4.fetch_add(1, Ordering::Relaxed);
            if frame.len() >= 24 {
                match frame[23] {
                    6 => {
                        RX_V4_TCP.fetch_add(1, Ordering::Relaxed);
                    }
                    17 => {
                        RX_V4_UDP.fetch_add(1, Ordering::Relaxed);
                    }
                    1 => {
                        RX_V4_ICMP.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
        }
        _ => {
            RX_TYPE_OTHER.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Read the current counter values.
pub fn snapshot() -> RxCensus {
    RxCensus {
        arp: RX_TYPE_ARP.load(Ordering::Relaxed),
        ipv4: RX_TYPE_IPV4.load(Ordering::Relaxed),
        other: RX_TYPE_OTHER.load(Ordering::Relaxed),
        v4_tcp: RX_V4_TCP.load(Ordering::Relaxed),
        v4_udp: RX_V4_UDP.load(Ordering::Relaxed),
        v4_icmp: RX_V4_ICMP.load(Ordering::Relaxed),
    }
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    // Build a minimal Ethernet + IPv4 frame whose protocol byte sits at
    // offset 23 (14-byte Ethernet header + 9 bytes of IPv4 fields before proto).
    fn frame(etype: u16, proto: Option<u8>) -> [u8; 34] {
        let mut f = [0u8; 34];
        f[12] = (etype >> 8) as u8;
        f[13] = etype as u8;
        if let Some(p) = proto {
            f[23] = p;
        }
        f
    }

    run_test("net_stats_arp_and_ipv4_proto", || {
        let before = snapshot();
        record_frame(&frame(0x0806, None)); // ARP
        record_frame(&frame(0x0800, Some(6))); // IPv4/TCP
        record_frame(&frame(0x0800, Some(17))); // IPv4/UDP
        record_frame(&frame(0x0800, Some(1))); // IPv4/ICMP
        record_frame(&frame(0x86dd, None)); // IPv6 → other
        let after = snapshot();
        after.arp.wrapping_sub(before.arp) == 1
            && after.ipv4.wrapping_sub(before.ipv4) == 3
            && after.other.wrapping_sub(before.other) == 1
            && after.v4_tcp.wrapping_sub(before.v4_tcp) == 1
            && after.v4_udp.wrapping_sub(before.v4_udp) == 1
            && after.v4_icmp.wrapping_sub(before.v4_icmp) == 1
    });

    run_test("net_stats_short_frame_is_other", || {
        let before = snapshot();
        record_frame(&[0u8; 8]); // shorter than an Ethernet header
        let after = snapshot();
        after.other.wrapping_sub(before.other) == 1
            && after.ipv4.wrapping_sub(before.ipv4) == 0
            && after.arp.wrapping_sub(before.arp) == 0
    });
}
