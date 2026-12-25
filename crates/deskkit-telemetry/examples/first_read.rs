//! 診斷用：依序開啟指定的頻道，印出每個頻道第一次讀取要多久。
use deskkit_telemetry::{
    TelemetryChannel, TelemetryHub, TelemetryWorker, TelemetryWorkerConfig,
    WindowsTelemetryProvider,
};
use std::time::Instant;
fn main() {
    use TelemetryChannel as C;
    let names: Vec<String> = std::env::args().skip(1).collect();
    let mut hub = TelemetryHub::new(WindowsTelemetryProvider::new());
    let all = [
        ("cpu", C::CpuUtility),
        ("mem", C::MemorySummary),
        ("gpu", C::GpuEngine),
        ("gpud", C::GpuDetail),
        ("proc", C::ProcessTop),
        ("memd", C::MemoryDetail),
        ("net", C::NetworkThroughput),
        ("disk", C::DiskIo),
        ("cores", C::CpuCores),
        ("therm", C::ThermalZones),
        ("audio", C::AudioVolume),
        ("media", C::MediaNowPlaying),
        ("space", C::DiskSpace),
        ("bat", C::BatteryStatus),
        ("up", C::SystemUptime),
    ];
    let mut on = Vec::new();
    let t0 = Instant::now();
    for n in names {
        let Some(c) = all.iter().find(|(k, _)| *k == n) else {
            continue;
        };
        on.push(c.1);
        hub.set_channels(&on);
        let s = Instant::now();
        hub.tick_between(1_796_901_472_000);
        println!("{n} {}ms", s.elapsed().as_millis());
    }
    let p = hub.latest_performance();
    println!(
        "total {}ms gpu={:?} detail={:?} top={:?}",
        t0.elapsed().as_millis(),
        hub.latest().gpu,
        p.gpu_detail,
        p.processes.as_ref().map(|p| p.top_cpu.len())
    );
    drop(hub);
    if !on.is_empty() {
        first_values(on);
    }
}

/// 照實際的節拍讀取：每一種讀數從啟動到第一次有值要多久。
fn first_values(channels: Vec<TelemetryChannel>) {
    let t0 = Instant::now();
    let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
        channels,
        ..TelemetryWorkerConfig::default()
    });
    let (mut seen, mut done) = (0, Vec::new());
    while t0.elapsed().as_secs() < 6 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let Some((batch, _)) = worker.take_snapshot(seen) else {
            continue;
        };
        seen = batch.timestamp_ms;
        let perf = worker.latest_performance_snapshot();
        let ranked = perf
            .processes
            .as_ref()
            .is_some_and(|p| !p.top_cpu.is_empty());
        for (name, ready) in [
            ("cpu", batch.cpu.is_some()),
            ("memory", batch.memory.is_some()),
            ("gpu", batch.gpu.is_some()),
            ("network", batch.network.is_some()),
            ("disk", perf.disk_io.is_some()),
            ("processes", perf.processes.is_some()),
            ("cpu ranking", ranked),
        ] {
            if ready && !done.contains(&name) {
                done.push(name);
                println!("first {name}: {} ms", t0.elapsed().as_millis());
            }
        }
    }
}
