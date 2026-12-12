//! Run with `cargo bench -p moli-curl --bench host_resolve`.
use std::{hint::black_box, time::Instant};

use moli_curl::HostResolveOverrides;

fn median_ns(iterations: usize, mut run: impl FnMut(usize)) -> f64 {
    let mut samples = [0; 9];
    for sample in &mut samples {
        let start = Instant::now();
        for i in 0..iterations {
            run(i);
        }
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / iterations as f64
}

fn main() {
    println!("hosts ports   parse us    hit ns   miss ns");
    // Include both single-port lists and the domain × port shape used by WPT.
    for (count, ports) in [
        (1, 1),
        (4, 1),
        (8, 1),
        (16, 1),
        (32, 1),
        (64, 1),
        (8, 8),
        (128, 1),
        (16, 8),
        (256, 1),
        (32, 8),
        (62, 13),
    ] {
        let hosts: Vec<_> = (0..count)
            .map(|i| format!("site{i:02}.web-platform.test"))
            .collect();
        let entries: Vec<_> = hosts
            .iter()
            .flat_map(|host| {
                (8000..8000 + ports).map(move |port| format!("{host}:{port}:127.0.0.1"))
            })
            .collect();
        let parse = median_ns(20_000 / entries.len(), |_| {
            black_box(HostResolveOverrides::parse(black_box(&entries)).unwrap());
        });
        let overrides = HostResolveOverrides::parse(&entries).unwrap();
        let lookup = |host: &str, port| {
            black_box(overrides.addresses_for(black_box(host), black_box(port)));
        };
        let hit = median_ns(100_000, |i| {
            lookup(&hosts[i % count], 8000 + ((i / count) % ports) as u16);
        });
        let miss = median_ns(100_000, |i| {
            lookup("absent.web-platform.test", 8000 + (i % ports) as u16);
        });
        println!(
            "{count:5} {ports:5} {:10.2} {hit:9.1} {miss:9.1}",
            parse / 1000.0
        );
    }
}
