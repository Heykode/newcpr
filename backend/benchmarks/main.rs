//! 独立驱动只消费原生夹具采集的纳秒样本，不把启动、建库或预热计入延迟。
#![forbid(unsafe_code)]

use std::{collections::BTreeMap, path::Path, process::Command, time::Instant};

fn percentile(values: &mut [u64], p: usize) -> u64 {
    values.sort_unstable();
    values[(values.len() * p).div_ceil(100) - 1]
}

fn sample(root: &Path, name: &str, round: usize, mode: &str, n: usize) {
    let mut args = vec!["test", "--offline", "--locked", "-j1", "--test", "main"];
    let mut scenarios = Vec::new();
    match mode {
        "quick" => {
            args.push("--workspace");
            scenarios.extend(["core", "facts", "hour", "http", "sse", "ws"]);
        }
        "core" => {
            args.extend(["-p", "gateway-core"]);
            scenarios.push("core");
        }
        "database" => {
            args.extend(["-p", "gateway-store"]);
            scenarios.extend(["facts", "hour"]);
        }
        _ => {
            args.extend(["-p", "gateway-api"]);
            scenarios.extend(["http", "sse", "ws"]);
        }
    }
    if std::env::var_os("CPR_BENCH_RELEASE").is_some() {
        args.push("--release");
    }
    let output = Command::new("cargo")
        .current_dir(root)
        .env("CPR_BENCH_SAMPLES", n.to_string())
        .args(args)
        .args([
            "--",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
            "bench_native_",
        ])
        .output()
        .expect("launch cargo");
    assert!(
        output.status.success(),
        "benchmark failed; run the selected bench_native_ fixture with --ignored --nocapture to diagnose"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut samples = BTreeMap::new();
    for line in stdout.lines() {
        // libtest 可能在首个样本前输出用例名称。
        if let Some((_, row)) = line.split_once("CPR_SAMPLE ") {
            let mut fields = row.split_whitespace();
            let scenario = fields.next().unwrap();
            assert!(scenarios.contains(&scenario));
            let total = fields.next().unwrap().parse::<u64>().unwrap();
            let first = fields.next().unwrap().parse::<u64>().unwrap();
            assert!(total > 0 && first <= total && fields.next().is_none());
            assert_eq!(first > 0, matches!(scenario, "http" | "sse" | "ws"));
            let (totals, frames) = samples
                .entry(scenario)
                .or_insert_with(|| (Vec::new(), Vec::new()));
            totals.push(total);
            frames.push(first);
        } else if let Some((_, row)) = line.split_once("CPR_ALLOCS ") {
            let mut fields = row.split_whitespace().map(|s| s.parse::<u64>().unwrap());
            let (count, bytes) = (fields.next().unwrap(), fields.next().unwrap());
            println!(r#"{{"run":"{name}","round":{round},"allocations":{count},"bytes":{bytes}}}"#);
        }
    }
    for scenario in scenarios {
        let (mut totals, mut frames) = samples.remove(scenario).expect("no benchmark samples");
        assert_eq!(totals.len(), n, "incomplete sample");
        let p50 = percentile(&mut totals, 50);
        let p95 = percentile(&mut totals, 95);
        let p99 = percentile(&mut totals, 99);
        let first = percentile(&mut frames, 95);
        let first = if first == 0 {
            "null".to_owned()
        } else {
            first.to_string()
        };
        println!(
            r#"{{"run":"{name}","round":{round},"scenario":"{scenario}","samples":{n},"p50_ns":{p50},"p95_ns":{p95},"p99_ns":{p99},"first_p95_ns":{first}}}"#
        );
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "quick".into());
    assert!(matches!(
        mode.as_str(),
        "quick" | "core" | "database" | "request" | "compare" | "soak"
    ));
    let n = args.next().map_or(5, |s| s.parse().unwrap());
    assert!(n > 0);
    let head = Path::new(".");
    match mode.as_str() {
        "compare" => {
            let base = args.next().expect("baseline backend path");
            let rounds = args.next().map_or(4, |s| s.parse().unwrap());
            assert!(rounds > 0 && args.next().is_none());
            for i in 0..rounds {
                let mut runs = [(Path::new(&base), "base"), (head, "head")];
                if i % 2 != 0 {
                    runs.reverse();
                }
                for (root, name) in runs {
                    sample(root, name, i + 1, "request", n);
                }
            }
        }
        "soak" => {
            let seconds = args
                .next()
                .expect("duration in seconds")
                .parse::<u64>()
                .unwrap();
            assert!(seconds > 0 && args.next().is_none());
            let start = Instant::now();
            let mut round = 0;
            while start.elapsed().as_secs() < seconds {
                round += 1;
                sample(head, "head", round, "request", n);
            }
        }
        _ => {
            assert!(args.next().is_none());
            sample(head, "head", 1, &mode, n);
        }
    }
}
